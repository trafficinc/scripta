//! Multipart parsing and supervisor-owned temporary disk accounting.
use http_body_util::BodyExt;
use hyper::{body::Incoming, header::HeaderMap};
use serde::{Deserialize, Serialize};
use std::{
    io,
    path::{Path, PathBuf},
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    task::{Context, Poll},
};
use tokio::io::{AsyncRead, AsyncWriteExt, ReadBuf};

const MAX_JOB_TEMPORARIES: usize = 64;
const MAX_SUPERVISED_TEMPORARIES: usize = 4096;

#[derive(Clone, Debug)]
pub struct UploadConfig {
    pub directory: PathBuf,
    pub max_file_bytes: usize,
    pub max_files: usize,
    pub max_fields: usize,
    pub max_field_bytes: usize,
    pub max_fields_bytes: usize,
    pub max_header_bytes: usize,
    pub max_disk_bytes: usize,
}
impl Default for UploadConfig {
    fn default() -> Self {
        Self {
            directory: PathBuf::new(),
            max_file_bytes: 8 * 1024 * 1024,
            max_files: 16,
            max_fields: 128,
            max_field_bytes: 65536,
            max_fields_bytes: 65536,
            max_header_bytes: 8192,
            max_disk_bytes: 256 * 1024 * 1024,
        }
    }
}
impl UploadConfig {
    pub(crate) fn validate(&self) -> io::Result<()> {
        if self.max_file_bytes > super::worker::BODY_CEILING
            || self.max_files > 128
            || self.max_fields > 1024
            || self.max_field_bytes > 262144
            || self.max_fields_bytes > 262144
            || !(1..=32768).contains(&self.max_header_bytes)
            || !(1..=1024 * 1024 * 1024).contains(&self.max_disk_bytes)
        {
            return Err(io::Error::other("invalid upload limits"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub(crate) struct StorageDescriptor {
    pub registry: PathBuf,
    pub generation: String,
}

fn storage_operation<T>(mut operation: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    storage_retry(&mut operation, false)
}
fn storage_retry<T>(
    mut operation: impl FnMut() -> io::Result<T>,
    initializing: bool,
) -> io::Result<T> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match operation() {
            Err(error)
                if (error.kind() == io::ErrorKind::WouldBlock
                    || (initializing
                        && matches!(
                            error.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::InvalidData
                        )))
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            result => return result,
        }
    }
}

/// Independent worker authority for a managed upload container. Joining never
/// grants ordinary script filesystem access to the recovery domain.
#[derive(Debug)]
pub struct WorkerStorage {
    _lease: scr_stdlib::filesystem::temporary_recovery::WorkerLease,
    filesystem: scr_stdlib::FilesystemPolicy,
}
impl WorkerStorage {
    pub fn join(registry: &Path, generation: &str, upload_root: &Path) -> io::Result<Self> {
        use scr_stdlib::filesystem::temporary_recovery::Registry;
        let registry_handle = storage_operation(|| Registry::open_for_current_user(registry))?;
        let lease = storage_operation(|| registry_handle.join_worker(generation))?
            .ok_or_else(|| io::Error::other("upload storage is unavailable"))?;
        if std::fs::canonicalize(upload_root)? != lease.path() {
            return Err(io::Error::other(
                "upload storage does not match worker lease",
            ));
        }
        let mut denied_roots = vec![std::fs::canonicalize(registry)?];
        // Descriptor aliases can otherwise reopen a retained lease or IPC pipe.
        // Process filesystems also expose descriptor and process-memory access.
        for root in [Path::new("/dev/fd"), Path::new("/proc")] {
            if root.is_dir() {
                denied_roots.push(root.to_owned());
            }
        }
        Ok(Self {
            _lease: lease,
            filesystem: scr_stdlib::FilesystemPolicy {
                denied_roots,
                ..Default::default()
            }
            .prepare()
            .map_err(io::Error::other)?,
        })
    }
    pub(crate) fn filesystem(&self) -> scr_stdlib::FilesystemPolicy {
        self.filesystem.clone()
    }
    pub(crate) fn check_root(&self, root: &Path) -> io::Result<()> {
        if std::fs::canonicalize(root)? != self._lease.path() {
            return Err(io::Error::other(
                "worker upload root does not match its lease",
            ));
        }
        Ok(())
    }
}

/// One generation per host lifetime, shared by all request directories and watch
/// generations. There are no per-request ownership-record or sync writes.
pub(crate) struct ManagedUploads {
    registry: scr_stdlib::filesystem::temporary_recovery::Registry,
    owner: Option<scr_stdlib::filesystem::temporary_recovery::Owner>,
    pub descriptor: StorageDescriptor,
    pub path: PathBuf,
}
impl ManagedUploads {
    pub fn create(parent: &Path, observer: &crate::observe::Observer) -> io::Result<Self> {
        Self::create_with(parent, observer, |_| Ok(()))
    }
    fn create_with(
        parent: &Path,
        observer: &crate::observe::Observer,
        mut checkpoint: impl FnMut(&str) -> io::Result<()>,
    ) -> io::Result<Self> {
        use scr_stdlib::filesystem::temporary_recovery::{Registry, State};
        // Another creator can publish the private directory before its lock/header.
        // Wait for completion, never initialize or repair an existing domain.
        let registry = storage_retry(
            || Registry::open_or_create_for_current_user(parent, "web-uploads"),
            true,
        )
        .map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("open upload recovery registry: {error}"),
            )
        })?;
        let mut recovered = 0;
        let mut retained = 0;
        for generation in storage_operation(|| registry.generations()).map_err(|error| {
            io::Error::new(
                error.kind(),
                format!("list upload recovery records: {error}"),
            )
        })? {
            if observer.stopping() {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "server stopping",
                ));
            }
            if recovered == 16 {
                break;
            }
            let outcome = match registry.try_claim(&generation) {
                Ok(None) => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
                Err(_) => false,
                Ok(Some(mut claim)) => {
                    let eligible = matches!(
                        claim.state(),
                        State::Ready | State::CleanupEligible | State::Cleaning
                    );
                    eligible
                        && (|| {
                            claim.begin_managed_recovery()?;
                            checkpoint("cleaning")?;
                            claim.cleanup_managed_directory()?;
                            checkpoint("cleaned")?;
                            claim.retire()
                        })()
                        .is_ok()
                }
            };
            if outcome {
                recovered += 1;
            } else {
                retained += 1;
                if retained <= 8 {
                    observer.event(
                        "upload_storage_retained",
                        None,
                        serde_json::json!({"generation":generation}),
                        "upload storage retained for diagnosis",
                    );
                }
            }
        }
        observer.event(
            "upload_storage_recovery",
            None,
            serde_json::json!({"recovered":recovered,"retained":retained}),
            "upload storage recovery checked",
        );
        let mut owner = storage_operation(|| registry.reserve()).map_err(|error| {
            io::Error::new(error.kind(), format!("reserve upload storage: {error}"))
        })?;
        let path = owner.create_managed_directory()?;
        let descriptor = StorageDescriptor {
            registry: path
                .parent()
                .and_then(Path::parent)
                .ok_or_else(|| io::Error::other("invalid upload storage location"))?
                .to_owned(),
            generation: owner.generation().to_owned(),
        };
        Ok(Self {
            registry,
            owner: Some(owner),
            descriptor,
            path,
        })
    }
    pub fn close(mut self) -> io::Result<()> {
        if let Some(owner) = &mut self.owner {
            storage_operation(|| owner.confirm_shutdown())?;
        }
        self.owner.take();
        storage_operation(|| {
            if let Some(mut claim) = self.registry.try_claim(&self.descriptor.generation)? {
                claim.begin_managed_recovery()?;
                claim.cleanup_managed_directory()?;
                claim.retire()
            } else if !self
                .registry
                .generations()?
                .contains(&self.descriptor.generation)
            {
                Ok(())
            } else {
                Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "upload storage is still leased",
                ))
            }
        })
    }
}
pub(crate) struct Budget {
    observer: Option<Arc<crate::observe::Observer>>,
    used: AtomicUsize,
    limit: usize,
    temporary_count: AtomicUsize,
    failed_temporaries: std::sync::Mutex<Vec<scr_stdlib::filesystem::OwnedTemporary>>,
}
impl Budget {
    pub fn new(limit: usize, observer: Option<Arc<crate::observe::Observer>>) -> Arc<Self> {
        Arc::new(Self {
            observer,
            used: AtomicUsize::new(0),
            limit,
            temporary_count: AtomicUsize::new(0),
            failed_temporaries: std::sync::Mutex::new(Vec::new()),
        })
    }
}

/// Paths created by the supervisor, retained until the owning job has stopped.
/// Failed cleanup retains its guard and handle reservation for later retry.
pub(crate) struct Temporaries {
    paths: Vec<scr_stdlib::filesystem::OwnedTemporary>,
    budget: Arc<Budget>,
    trace: Arc<crate::observe::Trace>,
}
impl Temporaries {
    pub fn new(budget: Arc<Budget>, trace: Arc<crate::observe::Trace>) -> Self {
        Self {
            paths: Vec::new(),
            budget,
            trace,
        }
    }
    pub fn allocate(
        &mut self,
        parent: &Path,
        directory: bool,
    ) -> scr_runtime::NativeResult<PathBuf> {
        // Closed script handles disappear from the filesystem. Keep existing or
        // replaced paths owned; never remove an active resource to free a slot.
        self.paths.retain_mut(|path| {
            if matches!(std::fs::symlink_metadata(path.path()), Err(e) if e.kind() == io::ErrorKind::NotFound) {
                self.budget.temporary_count.fetch_sub(1, Ordering::AcqRel);
                false
            } else { true }
        });
        let mut failed = self
            .budget
            .failed_temporaries
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        failed.retain_mut(|path| {
            if path.close().is_ok() {
                self.budget.temporary_count.fetch_sub(1, Ordering::AcqRel);
                false
            } else {
                true
            }
        });
        drop(failed);
        if self.paths.len() >= MAX_JOB_TEMPORARIES {
            return Err(scr_runtime::NativeError::new(
                "ResourceLimitError",
                "supervised temporary handle limit exceeded",
            ));
        }
        self.paths.try_reserve(1).map_err(|_| {
            scr_runtime::NativeError::new(
                "ResourceLimitError",
                "supervised temporary registry allocation failed",
            )
        })?;
        let mut count = self.budget.temporary_count.load(Ordering::Acquire);
        loop {
            if count >= MAX_SUPERVISED_TEMPORARIES {
                return Err(scr_runtime::NativeError::new(
                    "ResourceLimitError",
                    "supervisor temporary handle limit exceeded",
                ));
            }
            match self.budget.temporary_count.compare_exchange_weak(
                count,
                count + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(actual) => count = actual,
            }
        }
        match scr_stdlib::filesystem::OwnedTemporary::create(parent, directory) {
            Ok(path) => {
                let result = path.path().to_path_buf();
                self.paths.push(path);
                Ok(result)
            }
            Err(error) => {
                self.budget.temporary_count.fetch_sub(1, Ordering::AcqRel);
                Err(error)
            }
        }
    }
}
impl Drop for Temporaries {
    fn drop(&mut self) {
        while let Some(mut path) = self.paths.pop() {
            if path.close().is_ok() {
                self.budget.temporary_count.fetch_sub(1, Ordering::AcqRel);
            } else {
                self.trace.event(
                    "temporary_cleanup_failed",
                    serde_json::json!({}),
                    "temporary cleanup failed; retaining ownership for retry",
                );
                self.budget
                    .failed_temporaries
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .push(path);
            }
        }
    }
}
pub(crate) struct Spool {
    pub directory: tempfile::TempDir,
    budget: Arc<Budget>,
    charged: usize,
    stages: Vec<tempfile::TempPath>,
}
impl Drop for Spool {
    fn drop(&mut self) {
        let mut cleaned = true;
        for path in self.stages.drain(..) {
            if let Err(error) = path.close()
                && error.kind() != io::ErrorKind::NotFound
            {
                cleaned = false;
            }
        }
        if let Err(error) = std::fs::remove_dir_all(self.directory.path())
            && error.kind() != io::ErrorKind::NotFound
        {
            cleaned = false;
        }
        if cleaned {
            self.budget.used.fetch_sub(self.charged, Ordering::AcqRel);
        } else {
            if let Some(observer) = &self.budget.observer {
                observer.event("storage_cleanup_failed",None,serde_json::json!({}),"upload storage cleanup failed; retaining disk reservation until server restart");
            }
        }
    }
}
#[derive(Serialize, Deserialize, Debug)]
pub(crate) struct MultipartMeta {
    pub parsed: bool,
    pub spool: String,
    pub raw_size: u64,
    pub fields: Vec<(String, String)>,
    pub uploads: Vec<UploadMeta>,
}
#[derive(Serialize, Deserialize, Debug)]
pub(crate) struct UploadMeta {
    pub field_name: String,
    pub filename: String,
    pub media_type: Option<String>,
    pub size: u64,
    pub file: String,
}
impl Spool {
    fn charge(&mut self, n: usize) -> Result<(), u16> {
        let mut used = self.budget.used.load(Ordering::Acquire);
        loop {
            let next = used
                .checked_add(n)
                .filter(|total| *total <= self.budget.limit)
                .ok_or(503u16)?;
            match self.budget.used.compare_exchange_weak(
                used,
                next,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(actual) => used = actual,
            }
        }
        self.charged += n;
        Ok(())
    }
    pub fn stage(
        &mut self,
        index: usize,
        metadata: &MultipartMeta,
        parent: &Path,
    ) -> io::Result<PathBuf> {
        let size = metadata
            .uploads
            .get(index)
            .ok_or_else(|| io::Error::other("invalid upload index"))?
            .size as usize;
        self.charge(size)
            .map_err(|_| io::Error::other("upload temporary disk limit exceeded"))?;
        match tempfile::Builder::new()
            .prefix(".scripta-upload-")
            .tempfile_in(parent)
        {
            Ok(file) => {
                let path = file.into_temp_path();
                let result = path.to_path_buf();
                self.stages.push(path);
                Ok(result)
            }
            Err(e) => {
                self.charged -= size;
                self.budget.used.fetch_sub(size, Ordering::AcqRel);
                Err(e)
            }
        }
    }
}
/// Strict RFC 2046 boundary syntax, including quoted boundaries handled by MIME.
pub(crate) fn boundary(headers: &HeaderMap) -> Result<Option<String>, u16> {
    let values: Vec<_> = headers.get_all("content-type").iter().collect();
    if values.len() > 1 {
        return Err(400);
    }
    let Some(value) = values.first() else {
        return Ok(None);
    };
    let raw = value.to_str().map_err(|_| 400u16)?;
    let media: mime::Mime = raw.parse().map_err(|_| 400u16)?;
    if media.type_() != mime::MULTIPART {
        return Ok(None);
    }
    if media.subtype() != mime::FORM_DATA {
        return Err(415);
    }
    let boundary = media.get_param("boundary").ok_or(400u16)?.as_str();
    if boundary.is_empty()
        || boundary.len() > 70
        || boundary.ends_with(' ')
        || !boundary
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"'()+_,-./:=? ".contains(&b))
        || media
            .params()
            .filter(|(n, _)| n.as_str() == "boundary")
            .count()
            != 1
    {
        return Err(400);
    }
    Ok(Some(boundary.into()))
}
// Multer bounds body sizes, but not raw header bytes. Limit how much its reader
// may consume while seeking the next header, allowing one buffered chunk.
struct Reader {
    file: tokio::fs::File,
    allowance: Arc<AtomicUsize>,
    exceeded: Arc<AtomicBool>,
    pause: bool,
}
impl AsyncRead for Reader {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if self.pause {
            self.pause = false;
            cx.waker().wake_by_ref();
            return Poll::Pending;
        }
        let count = self
            .allowance
            .load(Ordering::Relaxed)
            .min(8192)
            .min(buf.remaining());
        if count == 0 {
            self.exceeded.store(true, Ordering::Relaxed);
            return Poll::Ready(Err(io::Error::other("multipart header intake limit")));
        }
        let mut limited = ReadBuf::new(buf.initialize_unfilled_to(count));
        match Pin::new(&mut self.file).poll_read(cx, &mut limited) {
            Poll::Ready(Ok(())) => {
                let n = limited.filled().len();
                self.allowance.fetch_sub(n, Ordering::Relaxed);
                self.pause = n != 0;
                buf.advance(n);
                Poll::Ready(Ok(()))
            }
            other => other,
        }
    }
}
fn parser_error(error: multer::Error, exceeded: &AtomicBool) -> u16 {
    if exceeded.load(Ordering::Relaxed)
        || matches!(
            error,
            multer::Error::FieldSizeExceeded { .. } | multer::Error::StreamSizeExceeded { .. }
        )
    {
        413
    } else {
        400
    }
}
pub(crate) async fn receive_raw(
    incoming: &mut Incoming,
    root: &Path,
    budget: Arc<Budget>,
    max_body: usize,
) -> Result<(Spool, MultipartMeta), u16> {
    let directory = tempfile::Builder::new()
        .prefix("request-")
        .tempdir_in(root)
        .map_err(|_| 500u16)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(directory.path(), std::fs::Permissions::from_mode(0o700))
            .map_err(|_| 500u16)?;
    }
    let mut spool = Spool {
        directory,
        budget,
        charged: 0,
        stages: vec![],
    };
    let raw = spool.directory.path().join("body");
    let mut output = tokio::fs::File::create(&raw).await.map_err(|_| 500u16)?;
    let mut size = 0usize;
    while let Some(frame) = incoming.frame().await {
        let data = frame.map_err(|_| 400u16)?.into_data().map_err(|_| 400u16)?;
        if data.len() > max_body.saturating_sub(size) {
            return Err(413);
        }
        spool.charge(data.len())?;
        size += data.len();
        output.write_all(&data).await.map_err(|_| 500u16)?;
    }
    output.flush().await.map_err(|_| 500u16)?;
    drop(output);
    let meta = MultipartMeta {
        parsed: false,
        spool: spool
            .directory
            .path()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap()
            .into(),
        raw_size: size as u64,
        fields: vec![],
        uploads: vec![],
    };
    Ok((spool, meta))
}
pub(crate) async fn receive(
    incoming: &mut Incoming,
    root: &Path,
    budget: Arc<Budget>,
    config: &UploadConfig,
    max_body: usize,
    boundary: String,
) -> Result<(Spool, MultipartMeta), u16> {
    let (mut spool, mut meta) = receive_raw(incoming, root, budget, max_body).await?;
    meta.parsed = true;
    let raw = spool.directory.path().join("body");
    let allowance = Arc::new(AtomicUsize::new(0));
    let exceeded = Arc::new(AtomicBool::new(false));
    let reader = Reader {
        file: tokio::fs::File::open(&raw).await.map_err(|_| 500u16)?,
        allowance: allowance.clone(),
        exceeded: exceeded.clone(),
        pause: false,
    };
    let constraints = multer::Constraints::new().size_limit(
        multer::SizeLimit::new()
            .whole_stream(max_body as u64)
            .per_field(config.max_file_bytes.max(config.max_field_bytes) as u64),
    );
    let mut parser =
        multer::Multipart::with_reader_with_constraints(reader, boundary.clone(), constraints);
    let mut files = 0;
    let mut fields = 0;
    let mut field_bytes = 0usize;
    loop {
        allowance.store(
            config.max_header_bytes + 16384 + 4 * boundary.len(),
            Ordering::Relaxed,
        );
        let Some(mut field) = parser
            .next_field()
            .await
            .map_err(|e| parser_error(e, &exceeded))?
        else {
            break;
        };
        let headers = field.headers();
        let header_size: usize = headers
            .iter()
            .map(|(k, v)| k.as_str().len() + v.as_bytes().len() + 4)
            .sum();
        if header_size > config.max_header_bytes || headers.len() > 32 {
            return Err(413);
        }
        if headers.get_all("content-disposition").iter().count() != 1
            || headers.get_all("content-type").iter().count() > 1
        {
            return Err(400);
        }
        if headers.contains_key("content-transfer-encoding") {
            return Err(415);
        }
        for (_, v) in headers {
            std::str::from_utf8(v.as_bytes()).map_err(|_| 400u16)?;
        }
        let disposition = headers.get("content-disposition").ok_or(400u16)?;
        if !disposition
            .as_bytes()
            .split(|b| *b == b';')
            .next()
            .unwrap_or_default()
            .eq_ignore_ascii_case(b"form-data")
        {
            return Err(400);
        }
        let name = field.name().ok_or(400u16)?.to_owned();
        if name.len() > 256 || name.contains(['\0', '\r', '\n']) {
            return Err(400);
        }
        let filename = field.file_name().map(str::to_owned);
        let media = headers
            .get("content-type")
            .map(|v| std::str::from_utf8(v.as_bytes()).unwrap().to_owned());
        if filename
            .as_ref()
            .is_some_and(|s| s.len() > 1024 || s.contains(['\0', '\r', '\n']))
            || media.as_ref().is_some_and(|s| s.len() > 256)
        {
            return Err(413);
        }
        allowance.store(usize::MAX / 2, Ordering::Relaxed);
        if let Some(filename) = filename {
            files += 1;
            if files > config.max_files {
                return Err(413);
            }
            let file = format!("file-{}", files - 1);
            let mut output = tokio::fs::File::create(spool.directory.path().join(&file))
                .await
                .map_err(|_| 500u16)?;
            let mut size = 0usize;
            while let Some(chunk) = field
                .chunk()
                .await
                .map_err(|e| parser_error(e, &exceeded))?
            {
                if chunk.len() > config.max_file_bytes.saturating_sub(size) {
                    return Err(413);
                }
                spool.charge(chunk.len())?;
                size += chunk.len();
                output.write_all(&chunk).await.map_err(|_| 500u16)?;
            }
            output.flush().await.map_err(|_| 500u16)?;
            drop(output);
            if filename.is_empty() {
                if size != 0 {
                    return Err(400);
                };
                std::fs::remove_file(spool.directory.path().join(&file)).map_err(|_| 500u16)?;
                continue;
            }
            meta.uploads.push(UploadMeta {
                field_name: name,
                filename,
                media_type: media,
                size: size as u64,
                file,
            });
        } else {
            fields += 1;
            if fields > config.max_fields {
                return Err(413);
            }
            if let Some(media) = &media {
                let media: mime::Mime = media.parse().map_err(|_| 400u16)?;
                if media.type_() == mime::MULTIPART
                    || media
                        .get_param("charset")
                        .is_some_and(|s| !s.as_str().eq_ignore_ascii_case("utf-8"))
                {
                    return Err(415);
                }
            }
            field_bytes = field_bytes.checked_add(name.len()).ok_or(413u16)?;
            if field_bytes > config.max_fields_bytes {
                return Err(413);
            }
            let mut value = vec![];
            while let Some(chunk) = field
                .chunk()
                .await
                .map_err(|e| parser_error(e, &exceeded))?
            {
                if chunk.len() > config.max_field_bytes.saturating_sub(value.len())
                    || chunk.len() > config.max_fields_bytes.saturating_sub(field_bytes)
                {
                    return Err(413);
                }
                field_bytes += chunk.len();
                value.extend_from_slice(&chunk);
            }
            meta.fields
                .push((name, String::from_utf8(value).map_err(|_| 400u16)?));
        }
    }
    Ok((spool, meta))
}

/// Native paths in internal IPC, without requiring UTF-8 directory names.
#[derive(Serialize, Deserialize)]
pub(crate) struct WirePath(Vec<u32>);
impl WirePath {
    pub fn new(path: &Path) -> Self {
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            Self(
                path.as_os_str()
                    .as_bytes()
                    .iter()
                    .map(|b| u32::from(*b))
                    .collect(),
            )
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStrExt;
            Self(path.as_os_str().encode_wide().map(u32::from).collect())
        }
    }
    pub fn path(self) -> io::Result<PathBuf> {
        if self.0.len() > 32768 || self.0.contains(&0) {
            return Err(io::Error::other("invalid upload staging path"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let bytes = self
                .0
                .into_iter()
                .map(u8::try_from)
                .collect::<Result<Vec<_>, _>>()
                .map_err(io::Error::other)?;
            Ok(std::ffi::OsString::from_vec(bytes).into())
        }
        #[cfg(windows)]
        {
            use std::os::windows::ffi::OsStringExt;
            let units = self
                .0
                .into_iter()
                .map(u16::try_from)
                .collect::<Result<Vec<_>, _>>()
                .map_err(io::Error::other)?;
            Ok(std::ffi::OsString::from_wide(&units).into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    fn recovery_observer() -> Arc<crate::observe::Observer> {
        crate::observe::Observer::new(crate::LogFormat::Json, 1, Arc::new(AtomicBool::new(false)))
    }

    #[cfg(unix)]
    #[test]
    fn managed_storage_excludes_each_worker_and_refuses_wrong_roots() {
        let parent = tempfile::tempdir().unwrap();
        let storage = ManagedUploads::create(parent.path(), &recovery_observer()).unwrap();
        let descriptor = storage.descriptor.clone();
        assert!(
            storage
                .registry
                .try_claim(&descriptor.generation)
                .unwrap()
                .is_none()
        );
        assert!(
            WorkerStorage::join(&descriptor.registry, &descriptor.generation, parent.path())
                .is_err()
        );
        let first =
            WorkerStorage::join(&descriptor.registry, &descriptor.generation, &storage.path)
                .unwrap();
        let second =
            WorkerStorage::join(&descriptor.registry, &descriptor.generation, &storage.path)
                .unwrap();
        let registry = storage.registry.clone();
        drop(storage);
        assert!(
            registry
                .try_claim(&descriptor.generation)
                .unwrap()
                .is_none()
        );
        drop(first);
        assert!(
            registry
                .try_claim(&descriptor.generation)
                .unwrap()
                .is_none()
        );
        drop(second);
        assert!(
            registry
                .try_claim(&descriptor.generation)
                .unwrap()
                .is_some()
        );
        let next = ManagedUploads::create(parent.path(), &recovery_observer()).unwrap();
        assert!(!descriptor.registry.join(&descriptor.generation).exists());
        next.close().unwrap();
        assert!(registry.generations().unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn concurrent_domain_initialization_waits_without_repairing_unknown_domains() {
        use std::io::Write;
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        let probe = tempfile::tempdir().unwrap();
        let reference = ManagedUploads::create(probe.path(), &recovery_observer()).unwrap();
        let name = reference
            .descriptor
            .registry
            .file_name()
            .unwrap()
            .to_owned();
        reference.close().unwrap();
        let parent = tempfile::tempdir().unwrap();
        let domain = parent.path().join(&name);
        std::fs::create_dir(&domain).unwrap();
        std::fs::set_permissions(&domain, std::fs::Permissions::from_mode(0o700)).unwrap();
        let lock = domain.join("registry.lock");
        let published = lock.clone();
        let publisher = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(30));
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(published)
                .unwrap();
            std::thread::sleep(std::time::Duration::from_millis(30));
            file.lock().unwrap();
            file.write_all(b"SCRIPTA-TEMPORARY-REGISTRY-1\n").unwrap();
            file.sync_all().unwrap();
        });
        let result = ManagedUploads::create(parent.path(), &recovery_observer());
        publisher.join().unwrap();
        result.unwrap().close().unwrap();
        assert_eq!(
            std::fs::read(&lock).unwrap(),
            b"SCRIPTA-TEMPORARY-REGISTRY-1\n"
        );
        std::fs::write(&lock, b"unknown version").unwrap();
        assert!(ManagedUploads::create(parent.path(), &recovery_observer()).is_err());
        assert_eq!(std::fs::read(&lock).unwrap(), b"unknown version");
        assert_eq!(std::fs::read_dir(domain).unwrap().count(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn managed_recovery_retains_replacements_and_unconfirmed_writers() {
        let parent = tempfile::tempdir().unwrap();
        let observer = recovery_observer();
        let mut exposed = ManagedUploads::create(parent.path(), &observer).unwrap();
        exposed.owner.as_mut().unwrap().expose_writers().unwrap();
        let exposed_path = exposed.path.clone();
        std::fs::write(exposed_path.join("keep"), b"writer").unwrap();
        drop(exposed);
        let changed = ManagedUploads::create(parent.path(), &observer).unwrap();
        let changed_path = changed.path.clone();
        std::fs::rename(&changed_path, parent.path().join("original")).unwrap();
        std::fs::create_dir(&changed_path).unwrap();
        std::fs::write(changed_path.join("keep"), b"replacement").unwrap();
        drop(changed);
        let malformed = ManagedUploads::create(parent.path(), &observer).unwrap();
        let record = malformed
            .descriptor
            .registry
            .join(&malformed.descriptor.generation)
            .join("record");
        drop(malformed);
        std::fs::write(&record, b"{").unwrap();
        let next = ManagedUploads::create(parent.path(), &observer).unwrap();
        assert_eq!(std::fs::read(exposed_path.join("keep")).unwrap(), b"writer");
        assert_eq!(
            std::fs::read(changed_path.join("keep")).unwrap(),
            b"replacement"
        );
        assert!(parent.path().join("original/.scripta-owner").exists());
        assert_eq!(std::fs::read(record).unwrap(), b"{");
        next.close().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn managed_startup_recovers_at_most_sixteen_generations() {
        use scr_stdlib::filesystem::temporary_recovery::Registry;
        let parent = tempfile::tempdir().unwrap();
        let registry =
            Registry::open_or_create_for_current_user(parent.path(), "web-uploads").unwrap();
        for _ in 0..17 {
            let mut owner = registry.reserve().unwrap();
            owner.create_managed_directory().unwrap();
        }
        let current = ManagedUploads::create(parent.path(), &recovery_observer()).unwrap();
        assert_eq!(registry.generations().unwrap().len(), 2);
        current.close().unwrap();
        assert_eq!(registry.generations().unwrap().len(), 1);
        ManagedUploads::create(parent.path(), &recovery_observer())
            .unwrap()
            .close()
            .unwrap();
        assert!(registry.generations().unwrap().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn managed_recovery_child() {
        let Some(parent) = std::env::var_os("SCRIPTA_WEB_RECOVERY_TEST_PARENT") else {
            return;
        };
        let step = std::env::var("SCRIPTA_WEB_RECOVERY_TEST_STEP").unwrap();
        let parent = PathBuf::from(parent);
        let _ = ManagedUploads::create_with(&parent, &recovery_observer(), |at| {
            if at == step {
                std::fs::write(parent.join("checkpoint"), at).unwrap();
                let mut input = std::io::stdin();
                std::io::Read::read_exact(&mut input, &mut [0]).unwrap();
                panic!("forced-kill fixture resumed");
            }
            Ok(())
        })
        .unwrap();
        panic!("recovery checkpoint missed");
    }

    #[cfg(unix)]
    #[test]
    fn killed_recovery_replays_cleaning_and_completed_payload_deletion() {
        use std::os::unix::process::ExitStatusExt;
        for step in ["cleaning", "cleaned"] {
            let parent = tempfile::tempdir().unwrap();
            let storage = ManagedUploads::create(parent.path(), &recovery_observer()).unwrap();
            let generation_path = storage
                .descriptor
                .registry
                .join(&storage.descriptor.generation);
            std::fs::create_dir(storage.path.join("request-fixture")).unwrap();
            std::fs::write(storage.path.join("request-fixture/body"), b"owned").unwrap();
            std::fs::write(parent.path().join("unrelated"), b"keep").unwrap();
            drop(storage);
            let mut child = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "uploads::tests::managed_recovery_child",
                    "--nocapture",
                ])
                .env("SCRIPTA_WEB_RECOVERY_TEST_PARENT", parent.path())
                .env("SCRIPTA_WEB_RECOVERY_TEST_STEP", step)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !parent.path().join("checkpoint").exists() {
                assert!(
                    child.try_wait().unwrap().is_none(),
                    "recovery fixture exited early"
                );
                if std::time::Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("recovery checkpoint timed out");
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            child.kill().unwrap();
            assert_eq!(child.wait().unwrap().signal(), Some(9));
            assert_eq!(generation_path.join("payload").exists(), step == "cleaning");
            let next = ManagedUploads::create(parent.path(), &recovery_observer()).unwrap();
            assert!(!generation_path.exists());
            assert_eq!(
                std::fs::read(parent.path().join("unrelated")).unwrap(),
                b"keep"
            );
            next.close().unwrap();
        }
    }
    fn temporaries(budget: Arc<Budget>) -> Temporaries {
        let observer = crate::observe::Observer::new(
            crate::observe::LogFormat::Text,
            1,
            Arc::new(AtomicBool::new(false)),
        );
        Temporaries::new(budget, observer.request().unwrap())
    }
    #[test]
    fn temporary_identity_failures_retain_reservations_and_retry_without_deleting_replacements() {
        let root = tempfile::tempdir().unwrap();
        let budget = Budget::new(1024, None);
        let mut request = temporaries(budget.clone());
        let path = request.allocate(root.path(), false).unwrap();
        let moved = path.with_extension("moved");
        std::fs::rename(&path, &moved).unwrap();
        std::fs::write(&path, "replacement").unwrap();
        drop(request);
        assert_eq!(budget.temporary_count.load(Ordering::Acquire), 1);
        assert_eq!(budget.failed_temporaries.lock().unwrap().len(), 1);
        let mut next = temporaries(budget.clone());
        let other = next.allocate(root.path(), false).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "replacement");
        assert_eq!(budget.temporary_count.load(Ordering::Acquire), 2);
        std::fs::remove_file(&path).unwrap();
        std::fs::rename(moved, &path).unwrap();
        next.allocate(root.path(), true).unwrap();
        assert!(!path.exists());
        assert_eq!(budget.failed_temporaries.lock().unwrap().len(), 0);
        drop(next);
        assert!(!other.exists());
        assert_eq!(budget.temporary_count.load(Ordering::Acquire), 0);
    }

    #[test]
    fn temporary_handle_limits_are_exact_and_closed_slots_can_be_reused() {
        let root = tempfile::tempdir().unwrap();
        let budget = Budget::new(1024, None);
        let mut request = temporaries(budget.clone());
        assert!(
            request
                .allocate(&root.path().join("missing"), false)
                .is_err()
        );
        assert_eq!(budget.temporary_count.load(Ordering::Acquire), 0);
        for _ in 0..MAX_JOB_TEMPORARIES {
            request.allocate(root.path(), false).unwrap();
        }
        assert!(request.allocate(root.path(), false).is_err());
        assert_eq!(
            std::fs::read_dir(root.path()).unwrap().count(),
            MAX_JOB_TEMPORARIES
        );
        let path = request.paths[0].path().to_path_buf();
        std::fs::remove_file(path).unwrap();
        request.allocate(root.path(), false).unwrap();
        drop(request);
        assert_eq!(budget.temporary_count.load(Ordering::Acquire), 0);
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
        // Model reservations held by other requests to exercise the global
        // exact/plus-one boundary without creating thousands of disk entries.
        budget
            .temporary_count
            .store(MAX_SUPERVISED_TEMPORARIES - 1, Ordering::Release);
        let mut request = temporaries(budget.clone());
        request.allocate(root.path(), false).unwrap();
        assert!(request.allocate(root.path(), false).is_err());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
        drop(request);
        assert_eq!(
            budget.temporary_count.load(Ordering::Acquire),
            MAX_SUPERVISED_TEMPORARIES - 1
        );
    }
    #[cfg(unix)]
    #[test]
    fn temporary_permission_failure_can_be_retried_after_access_is_restored() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let budget = Budget::new(1024, None);
        let mut request = temporaries(budget.clone());
        let path = request.allocate(root.path(), true).unwrap();
        let locked = path.join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::write(locked.join("data"), "data").unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o0)).unwrap();
        let denied = std::fs::read_dir(&locked).is_err();
        drop(request);
        if denied {
            assert_eq!(budget.temporary_count.load(Ordering::Acquire), 1);
            assert_eq!(budget.failed_temporaries.lock().unwrap().len(), 1);
            std::fs::set_permissions(locked, std::fs::Permissions::from_mode(0o700)).unwrap();
            let mut next = temporaries(budget.clone());
            next.allocate(root.path(), false).unwrap();
            assert!(!path.exists());
            drop(next);
        }
        assert_eq!(budget.temporary_count.load(Ordering::Acquire), 0);
        assert!(std::fs::read_dir(root.path()).unwrap().next().is_none());
    }

    #[test]
    fn supervisor_owned_stages_and_spools_drop_together_and_release_disk_budget() {
        let root = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        let budget = Budget::new(10, None);
        let mut spool = Spool {
            directory: tempfile::Builder::new()
                .prefix("request-")
                .tempdir_in(root.path())
                .unwrap(),
            budget: budget.clone(),
            charged: 0,
            stages: vec![],
        };
        spool.charge(5).unwrap();
        assert_eq!(spool.charge(6), Err(503));
        let metadata = MultipartMeta {
            parsed: true,
            spool: String::new(),
            raw_size: 5,
            fields: vec![],
            uploads: vec![UploadMeta {
                field_name: "f".into(),
                filename: "x".into(),
                media_type: None,
                size: 5,
                file: "file-0".into(),
            }],
        };
        let stage = spool.stage(0, &metadata, destination.path()).unwrap();
        std::fs::write(&stage, b"partial").unwrap();
        assert_eq!(budget.used.load(Ordering::Acquire), 10);
        assert!(spool.stage(0, &metadata, destination.path()).is_err());
        drop(spool);
        assert!(!stage.exists());
        assert!(std::fs::read_dir(root.path()).unwrap().next().is_none());
        assert_eq!(budget.used.load(Ordering::Acquire), 0);
    }
    #[test]
    fn boundaries_and_native_path_transport_have_explicit_bounds() {
        for (boundary, valid) in [
            ("a".repeat(70), true),
            ("a".repeat(71), false),
            ("".into(), false),
            ("a ".into(), false),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(
                "content-type",
                format!("multipart/form-data; boundary=\"{boundary}\"")
                    .parse()
                    .unwrap(),
            );
            assert_eq!(super::boundary(&headers).is_ok(), valid);
        }
        assert!(WirePath(vec![0]).path().is_err());
        assert!(WirePath(vec![1; 32769]).path().is_err());
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStringExt;
            let path = PathBuf::from(std::ffi::OsString::from_vec(b"/tmp/\xff".to_vec()));
            assert_eq!(WirePath::new(&path).path().unwrap(), path);
        }
    }
}
