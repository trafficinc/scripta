//! Execution-scoped temporary paths and independently opened advisory locks.
use super::{FilesystemPolicy, failure, metadata};
use crate::paths;
use scr_runtime::{
    NativeError, NativeFunction, NativeObject, NativeResult, NativeSignature, NativeType, Runtime,
    RuntimeContext, Value,
};
use std::{
    cell::RefCell,
    fs::{self, File, OpenOptions},
    io,
    mem::size_of,
    path::Path,
    rc::{Rc, Weak},
    thread,
    time::{Duration, Instant},
};

const MAX_HANDLES: usize = 64;
const HANDLE_BYTES: usize = size_of::<Resource>() + size_of::<State>();

/// Trusted host hook for exclusively creating an owned temporary path. Called
/// only after the script's parent, capability, policy and handle quota checks.
/// The host must retain ownership until the execution's worker has stopped.
type AllocateTemporary = dyn Fn(&Path, bool) -> NativeResult<std::path::PathBuf>;
#[derive(Clone)]
pub struct TemporaryAllocator(Rc<AllocateTemporary>);
impl std::fmt::Debug for TemporaryAllocator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TemporaryAllocator")
    }
}
impl TemporaryAllocator {
    pub fn new(
        allocate: impl Fn(&Path, bool) -> NativeResult<std::path::PathBuf> + 'static,
    ) -> Self {
        Self(Rc::new(allocate))
    }
}

/// Supervisor-owned temporary path with identity-checked, idempotent cleanup.
/// It grants no script capabilities and does not follow a replaced final link.
#[derive(Debug)]
pub struct OwnedTemporary {
    path: std::path::PathBuf,
    identity: Option<same_file::Handle>,
    directory: bool,
}
impl OwnedTemporary {
    /// Create in an existing real parent. Trusted hosts enforce their own policy
    /// before calling; `directory` selects a directory rather than a file.
    pub fn create(parent: &Path, directory: bool) -> NativeResult<Self> {
        metadata(parent, true)?;
        let resolved_parent = fs::canonicalize(parent)
            .map_err(|e| failure("resolve supervised temporary parent", parent, e))?;
        let parent = resolved_parent.as_path();
        let mut builder = tempfile::Builder::new();
        builder.prefix("scripta-").rand_bytes(16);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(if directory {
                0o700
            } else {
                0o600
            }));
        }
        let (path, identity) = if directory {
            let temporary = builder
                .tempdir_in(parent)
                .map_err(|e| failure("create supervised temporary directory", parent, e))?;
            let identity = same_file::Handle::from_path(temporary.path()).map_err(|e| {
                failure(
                    "identify supervised temporary directory",
                    temporary.path(),
                    e,
                )
            })?;
            (temporary.keep(), identity)
        } else {
            let temporary = builder
                .tempfile_in(parent)
                .map_err(|e| failure("create supervised temporary file", parent, e))?;
            let identity =
                same_file::Handle::from_file(temporary.as_file().try_clone().map_err(|e| {
                    failure("retain supervised temporary file", temporary.path(), e)
                })?)
                .map_err(|e| failure("identify supervised temporary file", temporary.path(), e))?;
            let (_file, path) = temporary.into_parts();
            let path = path
                .keep()
                .map_err(|e| failure("retain supervised temporary file", parent, e.error))?;
            (path, identity)
        };
        Ok(Self {
            path,
            identity: Some(identity),
            directory,
        })
    }
    pub fn path(&self) -> &Path {
        &self.path
    }
    /// A failure retains ownership for an explicit retry. A missing path closes
    /// the guard; renaming the owned path can leave debris for operator cleanup.
    pub fn close(&mut self) -> NativeResult<()> {
        if let Some(identity) = &self.identity {
            remove_temporary(&self.path, identity, self.directory)?;
            self.identity.take();
        }
        Ok(())
    }
}
impl Drop for OwnedTemporary {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

fn remove_temporary(
    path: &Path,
    identity: &same_file::Handle,
    directory: bool,
) -> NativeResult<()> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(failure("inspect temporary cleanup root", path, e)),
        Ok(info) => {
            if info.file_type().is_symlink()
                || (directory && !info.is_dir())
                || (!directory && !info.is_file())
            {
                return Err(temp_error("temporary path was replaced; refusing cleanup"));
            }
        }
    }
    let current = same_file::Handle::from_path(path)
        .map_err(|e| failure("identify temporary cleanup root", path, e))?;
    if *identity != current {
        return Err(temp_error(
            "temporary path identity changed; refusing cleanup",
        ));
    }
    drop(current);
    if directory {
        fs::remove_dir_all(path).map_err(|e| failure("remove temporary directory", path, e))?;
    } else {
        fs::remove_file(path).map_err(|e| failure("remove temporary file", path, e))?;
    }
    Ok(())
}
fn resource_error(message: &str) -> NativeError {
    NativeError::new("ResourceLimitError", message)
}
fn temp_error(message: &str) -> NativeError {
    NativeError::new("TempError", message)
}
fn payload(context: &RuntimeContext<'_>, bytes: usize) -> NativeResult<()> {
    if context.max_value_bytes.is_some_and(|limit| {
        size_of::<Value>()
            .checked_add(bytes)
            .is_none_or(|n| n > limit)
    }) {
        return Err(resource_error(
            "filesystem resource exceeds execution value byte limit",
        ));
    }
    Ok(())
}
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    File,
    Directory,
    Lock,
}
#[derive(Debug)]
enum State {
    Temporary(same_file::Handle),
    Lock(File),
}
#[derive(Debug)]
struct Resource {
    path: String,
    kind: Kind,
    mode: &'static str,
    owner: Rc<()>,
    policy: Rc<FilesystemPolicy>,
    state: RefCell<Option<State>>,
}
impl NativeObject for Resource {
    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }
    fn type_name(&self) -> &str {
        match self.kind {
            Kind::File => "TempFile",
            Kind::Directory => "TempDirectory",
            Kind::Lock => "FileLock",
        }
    }
    fn payload_bytes(&self) -> usize {
        HANDLE_BYTES + self.path.len()
    }
    fn get_property(&self, name: &str) -> Result<Value, String> {
        match name {
            "path" => Ok(Value::String(self.path.clone())),
            "closed" => Ok(Value::Bool(self.state.borrow().is_none())),
            "mode" if self.kind == Kind::Lock => Ok(Value::String(self.mode.into())),
            _ => Err(format!("unknown {} property {name}", self.type_name())),
        }
    }
}
impl Resource {
    fn close(&self) -> NativeResult<()> {
        let mut state = self.state.borrow_mut();
        let Some(active) = state.as_ref() else {
            return Ok(());
        };
        match active {
            State::Lock(file) => {
                fs2::FileExt::unlock(file)
                    .map_err(|e| failure("unlock file", Path::new(&self.path), e))?;
            }
            State::Temporary(identity) => {
                let path = Path::new(&self.path);
                // Cleanup does not require ambient capabilities, but never follows a
                // replaced final link or escapes the registration's root policy.
                self.policy.check_path(path, true)?;
                remove_temporary(path, identity, self.kind == Kind::Directory)?;
            }
        }
        state.take();
        Ok(())
    }
}
impl Drop for Resource {
    fn drop(&mut self) {
        let _ = self.close();
    }
}
struct Registration {
    owner: Rc<()>,
    runtime: Weak<()>,
    policy: Rc<FilesystemPolicy>,
    handles: RefCell<Vec<Rc<Resource>>>,
    allocator: Option<TemporaryAllocator>,
}
impl Registration {
    fn check_runtime(&self, context: &RuntimeContext<'_>) -> NativeResult<()> {
        if !context
            .runtime_identity
            .as_ref()
            .is_some_and(|identity| self.runtime.ptr_eq(&Rc::downgrade(identity)))
        {
            return Err(NativeError::type_error(
                "filesystem resource registration belongs to another runtime",
            ));
        }
        Ok(())
    }
    fn reserve(&self) -> NativeResult<()> {
        let mut handles = self.handles.borrow_mut();
        handles.retain(|h| h.state.borrow().is_some());
        if handles.len() >= MAX_HANDLES {
            return Err(resource_error(
                "open temporary/lock resource limit exceeded (64)",
            ));
        }
        handles
            .try_reserve(1)
            .map_err(|_| resource_error("filesystem resource registry allocation failed"))?;
        Ok(())
    }
    fn publish(&self, path: String, kind: Kind, mode: &'static str, state: State) -> Value {
        let handle = Rc::new(Resource {
            path,
            kind,
            mode,
            owner: self.owner.clone(),
            policy: self.policy.clone(),
            state: RefCell::new(Some(state)),
        });
        self.handles.borrow_mut().push(handle.clone());
        Value::NativeObject(handle)
    }
    fn handle<'a>(&self, value: &'a Value, lock: bool) -> NativeResult<&'a Resource> {
        let Value::NativeObject(object) = value else {
            return Err(NativeError::type_error("expected filesystem resource"));
        };
        let handle = object
            .as_any()
            .and_then(|o| o.downcast_ref::<Resource>())
            .ok_or_else(|| {
                NativeError::type_error("expected a real temporary resource or FileLock")
            })?;
        if !Rc::ptr_eq(&handle.owner, &self.owner) || (handle.kind == Kind::Lock) != lock {
            return Err(NativeError::type_error(
                "filesystem resource has a foreign registration or wrong kind",
            ));
        }
        Ok(handle)
    }
    fn cleanup(&self) -> NativeResult<()> {
        let mut handles = self.handles.borrow_mut();
        let mut first = None;
        // Unlock first, then remove children before parents. Retain failed resources
        // so explicit close or a later execution can retry cleanup.
        for locks in [true, false] {
            for handle in handles.iter().rev() {
                if (handle.kind == Kind::Lock) == locks
                    && let Err(error) = handle.close()
                    && first.is_none()
                {
                    first = Some(error);
                }
            }
        }
        handles.retain(|handle| handle.state.borrow().is_some());
        first.map_or(Ok(()), Err)
    }
    fn temporary(
        &self,
        context: &RuntimeContext<'_>,
        parent: &str,
        directory: bool,
    ) -> NativeResult<Value> {
        let parent = paths::resolve(context, parent)?;
        self.policy.check(context, &parent, true)?;
        metadata(&parent, true)?;
        let parent = fs::canonicalize(&parent)
            .map_err(|e| failure("resolve temporary parent", &parent, e))?;
        self.policy.check(context, &parent, true)?;
        self.reserve()?;
        payload(context, HANDLE_BYTES)?;
        if let Some(allocator) = &self.allocator {
            let path = (allocator.0)(&parent, directory)?;
            if path.parent() != Some(parent.as_path()) {
                return Err(temp_error(
                    "temporary allocator returned a different parent",
                ));
            }
            self.policy.check(context, &path, true)?;
            metadata(&path, directory)?;
            let text = paths::text(path.as_os_str())?;
            payload(context, HANDLE_BYTES + text.len())?;
            let identity = same_file::Handle::from_path(&path)
                .map_err(|e| failure("identify supervised temporary path", &path, e))?;
            context.check_cancelled()?;
            return Ok(self.publish(
                text,
                if directory {
                    Kind::Directory
                } else {
                    Kind::File
                },
                "",
                State::Temporary(identity),
            ));
        }
        let mut builder = tempfile::Builder::new();
        builder.prefix("scripta-").rand_bytes(16);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            builder.permissions(fs::Permissions::from_mode(if directory {
                0o700
            } else {
                0o600
            }));
        }
        if directory {
            let temporary = builder
                .tempdir_in(&parent)
                .map_err(|e| failure("create temporary directory", &parent, e))?;
            let text = paths::text(temporary.path().as_os_str())?;
            payload(context, HANDLE_BYTES + text.len())?;
            let identity = same_file::Handle::from_path(temporary.path())
                .map_err(|e| failure("identify temporary directory", temporary.path(), e))?;
            context.check_cancelled()?;
            let _ = temporary.keep();
            Ok(self.publish(text, Kind::Directory, "", State::Temporary(identity)))
        } else {
            let temporary = builder
                .tempfile_in(&parent)
                .map_err(|e| failure("create temporary file", &parent, e))?;
            let text = paths::text(temporary.path().as_os_str())?;
            payload(context, HANDLE_BYTES + text.len())?;
            let identity = same_file::Handle::from_file(
                temporary
                    .as_file()
                    .try_clone()
                    .map_err(|e| failure("retain temporary file", temporary.path(), e))?,
            )
            .map_err(|e| failure("identify temporary file", temporary.path(), e))?;
            context.check_cancelled()?;
            let (_file, path) = temporary.into_parts();
            path.keep()
                .map_err(|e| failure("retain temporary path", &parent, e.error))?;
            Ok(self.publish(text, Kind::File, "", State::Temporary(identity)))
        }
    }
    fn lock(
        &self,
        context: &RuntimeContext<'_>,
        path: &str,
        mode: &str,
        timeout: i64,
    ) -> NativeResult<Value> {
        let mode = match mode {
            "shared" => "shared",
            "exclusive" => "exclusive",
            _ => {
                return Err(NativeError::type_error(
                    "lock mode must be 'shared' or 'exclusive'",
                ));
            }
        };
        if !(0..=30_000).contains(&timeout) {
            return Err(NativeError::new(
                "RangeError",
                "lock timeoutMs must be between 0 and 30000",
            ));
        }
        let path = paths::resolve(context, path)?;
        self.policy.check(context, &path, false)?;
        if mode == "exclusive" {
            self.policy.check(context, &path, true)?;
        }
        metadata(&path, false)?;
        let text = paths::text(path.as_os_str())?;
        payload(context, HANDLE_BYTES + text.len())?;
        self.reserve()?;
        let file = OpenOptions::new()
            .read(true)
            .write(mode == "exclusive")
            .open(&path)
            .map_err(|e| failure("open lock file", &path, e))?;
        if !file
            .metadata()
            .map_err(|e| failure("inspect lock file", &path, e))?
            .is_file()
        {
            return Err(NativeError::new(
                "FilesystemError",
                "lock requires a regular file",
            ));
        }
        if !acquire_lock(
            &file,
            &path,
            mode,
            Duration::from_millis(timeout as u64),
            || context.check_cancelled(),
        )? {
            return Ok(Value::Null);
        }
        context.check_cancelled()?;
        Ok(self.publish(text, Kind::Lock, mode, State::Lock(file)))
    }
}
// The owned caller drops its descriptor on any failure, including cancellation
// immediately after a successful OS acquisition.
fn acquire_lock(
    file: &File,
    path: &Path,
    mode: &str,
    timeout: Duration,
    mut checkpoint: impl FnMut() -> NativeResult<()>,
) -> NativeResult<bool> {
    let deadline = Instant::now() + timeout;
    let mut attempted = false;
    let timed_out = || NativeError::new("TimeoutError", "file lock acquisition timed out");
    loop {
        checkpoint()?;
        // A late scheduler wakeup must not acquire a newly free lock after the
        // deadline. The initial nonblocking attempt is always allowed.
        if attempted && Instant::now() >= deadline {
            return Err(timed_out());
        }
        attempted = true;
        let result = if mode == "shared" {
            fs2::FileExt::try_lock_shared(file)
        } else {
            fs2::FileExt::try_lock_exclusive(file)
        };
        match result {
            Ok(()) => return Ok(true),
            Err(error) if error.raw_os_error() == fs2::lock_contended_error().raw_os_error() => {
                if timeout.is_zero() {
                    return Ok(false);
                }
                let now = Instant::now();
                if now >= deadline {
                    return Err(timed_out());
                }
                thread::sleep((deadline - now).min(Duration::from_millis(10)));
            }
            Err(error) => return Err(failure("acquire file lock", path, error)),
        }
    }
}
impl Drop for Registration {
    fn drop(&mut self) {
        let _ = self.cleanup();
    }
}

pub(super) fn register(
    runtime: &mut Runtime,
    policy: Rc<FilesystemPolicy>,
    allocator: Option<TemporaryAllocator>,
) -> NativeResult<()> {
    use NativeType::{Int, Null, Object, OneOf, String as Text};
    let registration = Rc::new(Registration {
        owner: Rc::new(()),
        runtime: Rc::downgrade(&runtime.native_identity()),
        policy,
        handles: RefCell::new(Vec::new()),
        allocator,
    });
    let cleanup = registration.clone();
    runtime.add_execution_cleanup(move || cleanup.cleanup());
    for directory in [false, true] {
        let registration = registration.clone();
        runtime.register(
            if directory {
                "Temp::directory"
            } else {
                "Temp::file"
            },
            NativeFunction::new(
                NativeSignature::new(
                    vec![Text],
                    Object(if directory {
                        "TempDirectory"
                    } else {
                        "TempFile"
                    }),
                ),
                move |context, args| {
                    context.check_cancelled()?;
                    registration.check_runtime(context)?;
                    registration.temporary(context, paths::string(&args[0])?, directory)
                },
            ),
        )?;
    }
    let locks = registration.clone();
    runtime.register(
        "File::lock",
        NativeFunction::new(
            NativeSignature::new(vec![Text, Text], OneOf(vec![Object("FileLock"), Null]))
                .with_optional(vec![Int]),
            move |context, args| {
                context.check_cancelled()?;
                locks.check_runtime(context)?;
                let timeout = match args.get(2) {
                    Some(Value::Int(n)) => *n,
                    None => 0,
                    _ => unreachable!(),
                };
                locks.lock(
                    context,
                    paths::string(&args[0])?,
                    paths::string(&args[1])?,
                    timeout,
                )
            },
        ),
    )?;
    for lock in [false, true] {
        let registration = registration.clone();
        runtime.register(
            if lock { "File::unlock" } else { "Temp::close" },
            NativeFunction::new(
                NativeSignature::new(
                    vec![if lock {
                        Object("FileLock")
                    } else {
                        OneOf(vec![Object("TempFile"), Object("TempDirectory")])
                    }],
                    Null,
                ),
                move |context, args| {
                    context.check_cancelled()?;
                    registration.check_runtime(context)?;
                    payload(context, 0)?;
                    registration.handle(&args[0], lock)?.close()?;
                    Ok(Value::Null)
                },
            ),
        )?;
    }
    Ok(())
}

/// Host ownership records and explicit managed-directory recovery. Ordinary Temp
/// allocation stays local; the Unix CLI Git host opts into this registry. Managed
/// cleanup verifies persisted identity and independent worker leases. The host
/// remains responsible for confirming shutdown of untracked external work.
pub mod recovery {
    use serde::{Deserialize, Serialize};
    use std::{
        fs::{self, File, OpenOptions},
        io::{self, Read, Write},
        path::{Path, PathBuf},
        sync::Arc,
    };

    const MAGIC: &[u8] = b"SCRIPTA-TEMPORARY-REGISTRY-1\n";
    pub const MAX_RECORD_BYTES: usize = 4096;
    pub const MAX_IDENTITY_BYTES: usize = 1024;
    pub const MAX_GENERATIONS: usize = 4096;

    fn invalid(message: &'static str) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, message)
    }
    fn valid_generation(name: &str) -> bool {
        name.len() == 32
            && name
                .bytes()
                .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
    }
    fn retired(name: &str) -> bool {
        name.strip_prefix(".retired-").is_some_and(valid_generation)
    }
    fn private_metadata(path: &Path, directory: bool) -> io::Result<fs::Metadata> {
        private_metadata_links(path, directory, 1)
    }
    fn private_metadata_links(
        path: &Path,
        directory: bool,
        links: u64,
    ) -> io::Result<fs::Metadata> {
        let info = fs::symlink_metadata(path)?;
        if info.file_type().is_symlink()
            || (directory && !info.is_dir())
            || (!directory && !info.is_file())
            || info.permissions().readonly()
        {
            return Err(invalid(
                "temporary registry entry has an invalid type or permissions",
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::{MetadataExt, PermissionsExt};
            if info.permissions().mode() & 0o077 != 0 || (!directory && info.nlink() != links) {
                return Err(invalid(
                    "temporary registry entries must be private and unlinked elsewhere",
                ));
            }
        }
        #[cfg(not(unix))]
        let _ = links;
        Ok(info)
    }
    fn private_directory(path: &Path) -> io::Result<()> {
        let builder = fs::DirBuilder::new();
        #[cfg(unix)]
        let builder = {
            use std::os::unix::fs::DirBuilderExt;
            let mut builder = builder;
            builder.mode(0o700);
            builder
        };
        builder.create(path)
    }
    fn new_file(path: &Path) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options.open(path)
    }
    fn checked_file(path: &Path) -> io::Result<File> {
        checked_file_links(path, 1)
    }
    fn checked_file_links(path: &Path, links: u64) -> io::Result<File> {
        private_metadata_links(path, false, links)?;
        let expected = same_file::Handle::from_path(path)?;
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        private_metadata_links(path, false, links)?;
        if expected != same_file::Handle::from_file(file.try_clone()?)? {
            return Err(invalid("temporary registry file was replaced"));
        }
        Ok(file)
    }
    fn check_identity(path: &Path, expected: &same_file::Handle) -> io::Result<()> {
        private_metadata(path, true)?;
        if *expected != same_file::Handle::from_path(path)? {
            return Err(invalid("temporary registry directory was replaced"));
        }
        Ok(())
    }
    const USERS_MAGIC: &[u8] = b"SCRIPTA-TEMPORARY-USERS-1\n";
    fn checked_users(path: &Path, generation: &str) -> io::Result<File> {
        let mut file = checked_file(path)?;
        let mut expected = USERS_MAGIC.to_vec();
        expected.extend_from_slice(generation.as_bytes());
        let mut body = Vec::with_capacity(expected.len() + 1);
        Read::by_ref(&mut file)
            .take((expected.len() + 1) as u64)
            .read_to_end(&mut body)?;
        if body != expected {
            return Err(invalid("unrecognized temporary worker lease"));
        }
        Ok(file)
    }
    fn sync_directory(path: &Path) -> io::Result<()> {
        #[cfg(unix)]
        File::open(path)?.sync_all()?;
        #[cfg(not(unix))]
        let _ = path;
        Ok(())
    }

    #[derive(Debug)]
    struct Lease(File);
    impl Lease {
        fn acquire(file: File) -> io::Result<Option<Self>> {
            Self::acquire_mode(file, false)
        }
        fn acquire_mode(file: File, shared: bool) -> io::Result<Option<Self>> {
            match if shared {
                file.try_lock_shared()
            } else {
                file.try_lock()
            } {
                Ok(()) => Ok(Some(Self(file))),
                Err(std::fs::TryLockError::WouldBlock) => Ok(None),
                Err(std::fs::TryLockError::Error(error)) => Err(error),
            }
        }
    }
    impl Drop for Lease {
        fn drop(&mut self) {
            // End this authority even if its descriptor was duplicated. Future
            // worker leases must use independent opens, not cloned descriptors.
            let _ = self.0.unlock();
        }
    }

    #[derive(Debug)]
    struct Domain {
        path: PathBuf,
        identity: same_file::Handle,
        lock_identity: same_file::Handle,
    }
    /// A dedicated, trusted host control directory, separate from script paths.
    /// Create exclusively, or reopen a known domain. No default location is chosen.
    /// Host admission must ensure the directory belongs to the intended account;
    /// Unix privacy checks do not authenticate the owner. Windows ACL admission
    /// must be supplied by the host. Same-user adversarial path races are not solved.
    #[derive(Clone, Debug)]
    pub struct Registry(Arc<Domain>);
    #[cfg(unix)]
    fn effective_user() -> u32 {
        rustix::process::geteuid().as_raw()
    }
    impl Registry {
        /// Authenticate a private existing domain against the current effective
        /// Unix user, using kernel process information rather than environment.
        pub fn open_for_current_user(path: &Path) -> io::Result<Self> {
            #[cfg(unix)]
            {
                Self::open_owned(path, effective_user())
            }
            #[cfg(not(unix))]
            {
                let _ = path;
                Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "automatic temporary domain admission is not supported on this platform",
                ))
            }
        }
        #[cfg(unix)]
        fn open_owned(path: &Path, uid: u32) -> io::Result<Self> {
            use std::os::unix::fs::MetadataExt;
            if private_metadata(path, true)?.uid() != uid {
                return Err(invalid("temporary domain belongs to another user"));
            }
            let registry = Self::open(path)?;
            if registry.0.identity.as_file().metadata()?.uid() != uid {
                return Err(invalid("temporary domain owner changed"));
            }
            Ok(registry)
        }
        /// Create/reopen a per-user host namespace in a trusted real parent.
        /// Unknown/incomplete pre-existing domains are retained, never adopted.
        pub fn open_or_create_for_current_user(parent: &Path, namespace: &str) -> io::Result<Self> {
            #[cfg(unix)]
            {
                if namespace.is_empty()
                    || namespace.len() > 32
                    || !namespace.bytes().all(|byte| {
                        byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'
                    })
                {
                    return Err(invalid("invalid temporary domain namespace"));
                }
                let info = fs::symlink_metadata(parent)?;
                if !info.is_dir() || info.file_type().is_symlink() {
                    return Err(invalid("temporary domain parent must be a real directory"));
                }
                let uid = effective_user();
                let path = fs::canonicalize(parent)?.join(format!(".scripta-{namespace}-{uid}"));
                match Self::create(&path) {
                    Ok(registry) => {
                        use std::os::unix::fs::MetadataExt;
                        if registry.0.identity.as_file().metadata()?.uid() != uid {
                            return Err(invalid("temporary domain owner changed"));
                        }
                        Ok(registry)
                    }
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        Self::open_owned(&path, uid)
                    }
                    Err(error) => Err(error),
                }
            }
            #[cfg(not(unix))]
            {
                let _ = (parent, namespace);
                Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "automatic temporary domain admission is not supported on this platform",
                ))
            }
        }
        pub fn create(path: &Path) -> io::Result<Self> {
            private_directory(path)?;
            let mut file = new_file(&path.join("registry.lock"))?;
            // A reader can discover the new inode before initialization. Only
            // its creator may finish initialization; briefly retry its lease.
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
            let lease = loop {
                if let Some(lease) = Lease::acquire(file.try_clone()?)? {
                    break lease;
                }
                if std::time::Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "new temporary registry lock is busy",
                    ));
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            };
            file.write_all(MAGIC)?;
            file.sync_all()?;
            sync_directory(path)?;
            drop(lease);
            Self::open(path)
        }
        pub fn open(path: &Path) -> io::Result<Self> {
            private_metadata(path, true)?;
            let path = fs::canonicalize(path)?;
            let identity = same_file::Handle::from_path(&path)?;
            let file = checked_file(&path.join("registry.lock"))?;
            let lock_identity = same_file::Handle::from_file(file)?;
            let registry = Self(Arc::new(Domain {
                path,
                identity,
                lock_identity,
            }));
            let _lease = registry.lock()?;
            registry.names()?;
            Ok(registry)
        }
        fn lock(&self) -> io::Result<Lease> {
            check_identity(&self.0.path, &self.0.identity)?;
            let mut file = checked_file(&self.0.path.join("registry.lock"))?;
            if self.0.lock_identity != same_file::Handle::from_file(file.try_clone()?)? {
                return Err(invalid("temporary registry lock was replaced"));
            }
            let lease = Lease::acquire(file.try_clone()?)?.ok_or_else(|| {
                io::Error::new(io::ErrorKind::WouldBlock, "temporary registry is busy")
            })?;
            let mut magic = Vec::with_capacity(MAGIC.len() + 1);
            Read::by_ref(&mut file)
                .take((MAGIC.len() + 1) as u64)
                .read_to_end(&mut magic)?;
            if magic != MAGIC {
                return Err(invalid("unsupported or incomplete temporary registry"));
            }
            Ok(lease)
        }
        fn names(&self) -> io::Result<Vec<String>> {
            let mut names = Vec::new();
            for entry in fs::read_dir(&self.0.path)? {
                let entry = entry?;
                if entry.file_name() == "registry.lock" {
                    continue;
                }
                if names.len() == MAX_GENERATIONS {
                    return Err(invalid("temporary registry generation limit exceeded"));
                }
                let name = entry
                    .file_name()
                    .into_string()
                    .map_err(|_| invalid("invalid temporary registry generation"))?;
                if !valid_generation(&name) && !retired(&name) {
                    return Err(invalid("unrecognized temporary registry entry"));
                }
                private_metadata(&entry.path(), true)?;
                names
                    .try_reserve(1)
                    .map_err(|_| io::Error::other("temporary registry allocation failed"))?;
                names.push(name);
            }
            names.sort_unstable();
            Ok(names)
        }
        /// Bounded snapshot; a name can disappear before `try_claim`. No payloads
        /// or arbitrary temporary parents are scanned.
        pub fn generations(&self) -> io::Result<Vec<String>> {
            let _domain = self.lock()?;
            Ok(self
                .names()?
                .into_iter()
                .filter(|name| !retired(name))
                .collect())
        }
        /// Finish interrupted retirement of control directories. Only the two
        /// fixed control files may be removed; payloads and unknown entries stop
        /// cleanup. This never promotes a live generation into retirement.
        pub fn reap_retired(&self) -> io::Result<usize> {
            let _domain = self.lock()?;
            self.reap_retired_with(|| Ok(()))
        }
        fn reap_retired_with(
            &self,
            checkpoint: impl FnMut() -> io::Result<()>,
        ) -> io::Result<usize> {
            self.reap_retired_names(self.names()?, checkpoint)
        }
        fn reap_retired_names(
            &self,
            names: Vec<String>,
            mut checkpoint: impl FnMut() -> io::Result<()>,
        ) -> io::Result<usize> {
            let mut count = 0;
            for name in names.into_iter().filter(|name| retired(name)) {
                let path = self.0.path.join(&name);
                let identity = same_file::Handle::from_path(&path)?;
                for entry in fs::read_dir(&path)? {
                    let entry = entry?;
                    if entry.file_name() != "record"
                        && entry.file_name() != "lease"
                        && entry.file_name() != "users"
                    {
                        return Err(invalid(
                            "retired temporary generation contains unknown entries",
                        ));
                    }
                    private_metadata(&entry.path(), false)?;
                    if entry.file_name() == "users" {
                        checked_users(&entry.path(), name.strip_prefix(".retired-").unwrap())?;
                    }
                }
                for file in ["record", "lease", "users"] {
                    check_identity(&path, &identity)?;
                    match fs::remove_file(path.join(file)) {
                        Ok(()) => (),
                        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                        Err(error) => return Err(error),
                    }
                    checkpoint()?;
                }
                check_identity(&path, &identity)?;
                fs::remove_dir(&path)?;
                checkpoint()?;
                count += 1;
            }
            // A no-op pass changes no directory entries. Actual removals still
            // synchronize before reporting success.
            if count != 0 {
                sync_directory(&self.0.path)?;
            }
            Ok(count)
        }
        /// Reserve ownership before the host creates or exposes any payload.
        /// Dropping the owner releases its lease but deliberately retains evidence.
        pub fn reserve(&self) -> io::Result<Owner> {
            let _domain = self.lock()?;
            let names = self.names()?;
            let occupied = names.len();
            let removed = self.reap_retired_names(names, || Ok(()))?;
            // The domain lease excludes other reservations and retirements.
            if occupied - removed == MAX_GENERATIONS {
                return Err(invalid("temporary registry generation limit reached"));
            }
            let mut random = [0; 16];
            getrandom::fill(&mut random)
                .map_err(|_| io::Error::other("temporary generation randomness failed"))?;
            let name = random
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect::<String>();
            let path = self.0.path.join(&name);
            private_directory(&path)?;
            let lease = Lease::acquire(new_file(&path.join("lease"))?)?
                .ok_or_else(|| invalid("new temporary generation lease is busy"))?;
            let generation = Generation {
                registry: self.clone(),
                identity: same_file::Handle::from_path(&path)?,
                path,
                _lease: lease,
                users_identity: None,
                users: None,
                failed: false,
                record: Record {
                    version: 1,
                    generation: name,
                    state: State::Prepared,
                    identity: None,
                },
            };
            generation.write(&generation.record)?;
            sync_directory(&self.0.path)?;
            Ok(Owner(generation))
        }
        /// Nonblocking exclusion of a live owner or another recoverer. A claim
        /// does not establish payload identity or authorize recursive deletion.
        pub fn try_claim(&self, name: &str) -> io::Result<Option<Claim>> {
            if !valid_generation(name) {
                return Err(invalid("invalid temporary registry generation"));
            }
            let _domain = self.lock()?;
            let path = self.0.path.join(name);
            match fs::symlink_metadata(&path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
                Err(error) => return Err(error),
                Ok(_) => (),
            }
            private_metadata(&path, true)?;
            let identity = same_file::Handle::from_path(&path)?;
            let Some(lease) = Lease::acquire(checked_file(&path.join("lease"))?)? else {
                return Ok(None);
            };
            let record = read_record(&path, name)?;
            if let Some(spec) = record.managed()? {
                spec.owner.check(&lease.0)?;
            }
            let (users_identity, users) = match checked_users(&path.join("users"), name) {
                Ok(file) => {
                    if let Some(spec) = record.managed()? {
                        spec.check_users(&file)?;
                    }
                    let identity = same_file::Handle::from_file(file.try_clone()?)?;
                    let Some(users) = Lease::acquire(file)? else {
                        return Ok(None);
                    };
                    (Some(identity), Some(users))
                }
                Err(error)
                    if error.kind() == io::ErrorKind::NotFound && record.managed()?.is_none() =>
                {
                    (None, None)
                }
                Err(error) => return Err(error),
            };
            Ok(Some(Claim(Generation {
                registry: self.clone(),
                path,
                identity,
                _lease: lease,
                users_identity,
                users,
                record,
                failed: false,
            })))
        }
        /// Acquire an independently opened shared lease before a worker reports
        /// Ready or accesses managed storage. Only exposed/ready managed records
        /// admit workers; an exclusive recovery claim prevents late joining.
        pub fn join_worker(&self, name: &str) -> io::Result<Option<WorkerLease>> {
            if !valid_generation(name) {
                return Err(invalid("invalid temporary registry generation"));
            }
            let _domain = self.lock()?;
            let path = self.0.path.join(name);
            private_metadata(&path, true)?;
            let record = read_record(&path, name)?;
            if !matches!(record.state, State::Ready | State::WriterExposed) {
                return Err(invalid("temporary generation does not admit workers"));
            }
            let spec = record
                .managed()?
                .ok_or_else(|| invalid("worker leases require managed payload identity"))?;
            spec.owner.check(&checked_file(&path.join("lease"))?)?;
            let file = checked_users(&path.join("users"), name)?;
            spec.check_users(&file)?;
            let Some(lease) = Lease::acquire_mode(file, true)? else {
                return Ok(None);
            };
            let root = path.join("payload");
            let identity = spec.verify_payload(&path, &root)?;
            Ok(Some(WorkerLease {
                path: root,
                _identity: identity,
                _lease: lease,
                _registry: self.clone(),
            }))
        }
    }
    fn read_record(path: &Path, name: &str) -> io::Result<Record> {
        let mut file = checked_file(&path.join("record"))?;
        if file.metadata()?.len() > MAX_RECORD_BYTES as u64 {
            return Err(invalid("temporary ownership record exceeds its limit"));
        }
        let mut bytes = Vec::new();
        Read::by_ref(&mut file)
            .take(MAX_RECORD_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_RECORD_BYTES {
            return Err(invalid("temporary ownership record exceeds its limit"));
        }
        let record: Record = serde_json::from_slice(&bytes)
            .map_err(|_| invalid("invalid temporary ownership record"))?;
        record.validate(name)?;
        Ok(record)
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
    pub enum State {
        Prepared,
        Ready,
        WriterExposed,
        CleanupEligible,
        Cleaning,
    }
    const PAYLOAD_MARKER: &str = ".scripta-owner";
    const WITNESS: &str = "payload-owner";
    const OWNER_MAGIC: &[u8] = b"SCRIPTA-TEMPORARY-OWNER-1\n";
    #[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct NodeIdentity {
        device: u64,
        inode: u64,
    }
    impl NodeIdentity {
        fn of(file: &File) -> io::Result<Self> {
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                let info = file.metadata()?;
                Ok(Self {
                    device: info.dev(),
                    inode: info.ino(),
                })
            }
            #[cfg(not(unix))]
            {
                let _ = file;
                Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "managed temporary identity is not supported on this platform",
                ))
            }
        }
        fn check(&self, file: &File) -> io::Result<()> {
            if *self != Self::of(file)? {
                return Err(invalid("managed temporary filesystem identity changed"));
            }
            Ok(())
        }
    }
    #[derive(Debug, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct ManagedIdentity {
        generation: String,
        directory: NodeIdentity,
        witness: NodeIdentity,
        owner: NodeIdentity,
        users: NodeIdentity,
    }
    impl ManagedIdentity {
        fn check_users(&self, file: &File) -> io::Result<()> {
            self.users.check(file)
        }
        fn witness_file(&self, parent: &Path, links: u64) -> io::Result<File> {
            let mut file = checked_file_links(&parent.join(WITNESS), links)?;
            self.witness.check(&file)?;
            let mut expected = OWNER_MAGIC.to_vec();
            expected.extend_from_slice(self.generation.as_bytes());
            let mut body = Vec::with_capacity(expected.len() + 1);
            Read::by_ref(&mut file)
                .take((expected.len() + 1) as u64)
                .read_to_end(&mut body)?;
            if body != expected {
                return Err(invalid("managed temporary ownership marker changed"));
            }
            Ok(file)
        }
        fn verify_payload(&self, parent: &Path, root: &Path) -> io::Result<same_file::Handle> {
            private_metadata(root, true)?;
            let identity = same_file::Handle::from_path(root)?;
            self.directory.check(identity.as_file())?;
            let witness = self.witness_file(parent, 2)?;
            let marker = checked_file_links(&root.join(PAYLOAD_MARKER), 2)?;
            if same_file::Handle::from_file(witness)? != same_file::Handle::from_file(marker)? {
                return Err(invalid("managed temporary ownership marker was replaced"));
            }
            Ok(identity)
        }
    }
    /// A worker's independently opened shared lease. Keep it alive until all
    /// work using this directory stops; this does not supervise external children.
    #[derive(Debug)]
    pub struct WorkerLease {
        path: PathBuf,
        _identity: same_file::Handle,
        _lease: Lease,
        _registry: Registry,
    }
    impl WorkerLease {
        pub fn path(&self) -> &Path {
            &self.path
        }
    }
    #[derive(Clone, Debug, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Record {
        version: u32,
        generation: String,
        state: State,
        identity: Option<String>,
    }
    impl Record {
        fn managed(&self) -> io::Result<Option<ManagedIdentity>> {
            let Some(identity) = self.identity.as_deref() else {
                return Ok(None);
            };
            // Ordinary opaque host identities remain supported. The reserved
            // prefix unambiguously opts into the stricter managed protocol.
            let Some(json) = identity.strip_prefix("scripta-managed-1:") else {
                return Ok(None);
            };
            let spec: ManagedIdentity = serde_json::from_str(json)
                .map_err(|_| invalid("invalid managed temporary identity"))?;
            if spec.generation != self.generation {
                return Err(invalid("managed temporary generation mismatch"));
            }
            Ok(Some(spec))
        }
        fn validate(&self, name: &str) -> io::Result<()> {
            if self.version != 1
                || self.generation != name
                || match (&self.state, &self.identity) {
                    (State::Prepared, None) => false,
                    (State::Prepared, Some(_)) | (_, None) => true,
                    (_, Some(identity)) => {
                        identity.is_empty() || identity.len() > MAX_IDENTITY_BYTES
                    }
                }
            {
                return Err(invalid(
                    "unsupported or inconsistent temporary ownership record",
                ));
            }
            Ok(())
        }
    }
    #[derive(Debug)]
    struct Generation {
        registry: Registry,
        path: PathBuf,
        identity: same_file::Handle,
        _lease: Lease,
        users_identity: Option<same_file::Handle>,
        users: Option<Lease>,
        record: Record,
        failed: bool,
    }
    impl Generation {
        fn check(&self) -> io::Result<()> {
            if self.failed {
                return Err(invalid(
                    "temporary ownership guard requires reopening after failure",
                ));
            }
            check_identity(&self.registry.0.path, &self.registry.0.identity)?;
            check_identity(&self.path, &self.identity)?;
            if same_file::Handle::from_file(self._lease.0.try_clone()?)?
                != same_file::Handle::from_file(checked_file(&self.path.join("lease"))?)?
            {
                return Err(invalid("temporary generation lease was replaced"));
            }
            if let Some(identity) = &self.users_identity
                && *identity
                    != same_file::Handle::from_file(checked_users(
                        &self.path.join("users"),
                        &self.record.generation,
                    )?)?
            {
                return Err(invalid("temporary worker lease was replaced"));
            }
            Ok(())
        }
        fn write(&self, record: &Record) -> io::Result<()> {
            self.write_with(record, || Ok(()))
        }
        fn write_with(
            &self,
            record: &Record,
            mut checkpoint: impl FnMut() -> io::Result<()>,
        ) -> io::Result<()> {
            self.check()?;
            record.validate(&self.record.generation)?;
            check_identity(&self.registry.0.path, &self.registry.0.identity)?;
            check_identity(&self.path, &self.identity)?;
            let bytes = serde_json::to_vec(record)
                .map_err(|_| invalid("invalid temporary ownership record"))?;
            if bytes.len() > MAX_RECORD_BYTES {
                return Err(invalid("temporary ownership record exceeds its limit"));
            }
            let mut staged = tempfile::Builder::new()
                .prefix(".record-")
                .tempfile_in(&self.path)?;
            checkpoint()?;
            staged.write_all(&bytes)?;
            checkpoint()?;
            staged.as_file().sync_all()?;
            checkpoint()?;
            staged
                .persist(self.path.join("record"))
                .map_err(|error| error.error)?;
            checkpoint()?;
            sync_directory(&self.path)?;
            checkpoint()
        }
        fn transition(&mut self, state: State, identity: Option<String>) -> io::Result<()> {
            let next = Record {
                state,
                identity,
                ..self.record.clone()
            };
            // If publication succeeded but directory sync failed, do not allow
            // this guard to continue from a possibly stale in-memory state.
            if let Err(error) = self.write(&next) {
                self.failed = true;
                return Err(error);
            }
            self.record = next;
            Ok(())
        }
        fn retire(self) -> io::Result<()> {
            let _domain = self.registry.lock()?;
            self.check()?;
            if !matches!(self.record.state, State::Prepared | State::Cleaning) {
                return Err(invalid("temporary generation is not ready for retirement"));
            }
            // No payload deletion, prefix-based adoption, or recursive cleanup.
            // Unknown/staged files and any surviving payload retain the record.
            for entry in fs::read_dir(&self.path)? {
                let entry = entry?;
                if entry.file_name() != "record"
                    && entry.file_name() != "lease"
                    && entry.file_name() != "users"
                {
                    return Err(invalid(
                        "temporary generation still contains payload or unknown entries",
                    ));
                }
                private_metadata(&entry.path(), false)?;
                if entry.file_name() == "users" {
                    checked_users(&entry.path(), &self.record.generation)?;
                }
            }
            let detached = self
                .registry
                .0
                .path
                .join(format!(".retired-{}", self.record.generation));
            if detached.try_exists()? {
                return Err(invalid("temporary retirement destination exists"));
            }
            let registry = self.registry.clone();
            let path = self.path.clone();
            // Windows requires the child handles to close before renaming the
            // directory. The domain lease still excludes claims and workers.
            drop(self);
            fs::rename(&path, &detached)?;
            sync_directory(&registry.0.path)?;
            registry.reap_retired_with(|| Ok(())).map(|_| ())
        }
    }
    /// The original host's exclusive ownership. This is not a worker lease.
    #[derive(Debug)]
    pub struct Owner(Generation);
    impl Owner {
        pub fn generation(&self) -> &str {
            &self.0.record.generation
        }
        /// Reserved payload location. The caller must create it exclusively and
        /// retain its actual identity; the registry never infers that identity.
        pub fn payload_path(&self) -> PathBuf {
            self.0.path.join("payload")
        }
        /// Exclusively create a private managed directory and publish Ready with
        /// persisted directory/lease identity and a linked ownership witness.
        /// Currently supported on Unix; other platforms fail before payload creation.
        /// Partial preparation is retained, never adopted or recursively discarded.
        pub fn create_managed_directory(&mut self) -> io::Result<PathBuf> {
            self.create_managed_with(|| Ok(()))
        }
        fn create_managed_with(
            &mut self,
            mut checkpoint: impl FnMut() -> io::Result<()>,
        ) -> io::Result<PathBuf> {
            if self.0.record.state != State::Prepared {
                return Err(invalid("managed directory requires an unused preparation"));
            }
            self.0.check()?;
            NodeIdentity::of(self.0.identity.as_file())?;
            let result = (|| {
                let mut users = new_file(&self.0.path.join("users"))?;
                users.write_all(USERS_MAGIC)?;
                users.write_all(self.generation().as_bytes())?;
                users.sync_all()?;
                self.0.users_identity = Some(same_file::Handle::from_file(users.try_clone()?)?);
                let root = self.payload_path();
                let mut witness = new_file(&self.0.path.join(WITNESS))?;
                witness.write_all(OWNER_MAGIC)?;
                witness.write_all(self.generation().as_bytes())?;
                witness.sync_all()?;
                checkpoint()?;
                private_directory(&root)?;
                checkpoint()?;
                fs::hard_link(self.0.path.join(WITNESS), root.join(PAYLOAD_MARKER))?;
                checkpoint()?;
                let identity = same_file::Handle::from_path(&root)?;
                let spec = ManagedIdentity {
                    generation: self.generation().to_owned(),
                    directory: NodeIdentity::of(identity.as_file())?,
                    witness: NodeIdentity::of(&witness)?,
                    owner: NodeIdentity::of(&self.0._lease.0)?,
                    users: NodeIdentity::of(&users)?,
                };
                sync_directory(&root)?;
                checkpoint()?;
                let json = serde_json::to_string(&spec)
                    .map_err(|_| invalid("cannot encode managed temporary identity"))?;
                self.publish_ready(&format!("scripta-managed-1:{json}"))?;
                checkpoint()?;
                Ok(root)
            })();
            if result.is_err() {
                self.0.failed = true;
            }
            result
        }
        pub fn publish_ready(&mut self, identity: &str) -> io::Result<()> {
            self.publish(identity, State::Ready)
        }
        /// Atomically publish identity and writer exposure before an immediate
        /// handoff. A crash before actual handoff conservatively retains storage.
        /// This combines `publish_ready` and `expose_writers` in one record write.
        pub fn publish_ready_for_writers(&mut self, identity: &str) -> io::Result<()> {
            self.publish(identity, State::WriterExposed)
        }
        fn publish(&mut self, identity: &str, state: State) -> io::Result<()> {
            if self.0.record.state != State::Prepared
                || identity.is_empty()
                || identity.len() > MAX_IDENTITY_BYTES
            {
                return Err(invalid("invalid temporary ready transition or identity"));
            }
            self.0.transition(state, Some(identity.to_owned()))
        }
        /// Publish before permitting work that can outlive registered worker
        /// leases, including external processes. Opaque identities have no worker
        /// admission protocol, so their users require this publication as before.
        pub fn expose_writers(&mut self) -> io::Result<()> {
            if self.0.record.state != State::Ready {
                return Err(invalid("invalid temporary writer transition"));
            }
            self.0
                .transition(State::WriterExposed, self.0.record.identity.clone())
        }
        /// The trusted host must independently establish that all writers have
        /// stopped. Recovery claimants cannot make this transition.
        pub fn confirm_shutdown(&mut self) -> io::Result<()> {
            if !matches!(self.0.record.state, State::Ready | State::WriterExposed) {
                return Err(invalid("invalid temporary shutdown transition"));
            }
            let registry = self.0.registry.clone();
            let _domain = registry.lock()?;
            self.0.check()?;
            if self.0.users.is_none() && self.0.users_identity.is_some() {
                self.0.users = Some(
                    Lease::acquire(checked_users(
                        &self.0.path.join("users"),
                        self.generation(),
                    )?)?
                    .ok_or_else(|| {
                        io::Error::new(
                            io::ErrorKind::WouldBlock,
                            "temporary workers are still active",
                        )
                    })?,
                );
            }
            self.0
                .transition(State::CleanupEligible, self.0.record.identity.clone())
        }
    }
    /// Exclusive access to abandoned evidence, including ambiguous records.
    /// WriterExposed/Ready cannot be promoted to cleanup eligibility here.
    #[derive(Debug)]
    pub struct Claim(Generation);
    impl Claim {
        pub fn state(&self) -> State {
            self.0.record.state
        }
        pub fn identity(&self) -> Option<&str> {
            self.0.record.identity.as_deref()
        }
        pub fn payload_path(&self) -> PathBuf {
            self.0.path.join("payload")
        }
        /// Verify persisted identity without granting cleanup permission. A
        /// missing payload is idempotent success; replacements retain evidence.
        pub fn verify_managed_directory(&self) -> io::Result<bool> {
            self.0.check()?;
            let spec = self
                .0
                .record
                .managed()?
                .ok_or_else(|| invalid("temporary payload has no managed identity"))?;
            let users = self
                .0
                .users
                .as_ref()
                .ok_or_else(|| invalid("managed temporary worker lease is missing"))?;
            spec.check_users(&users.0)?;
            let root = self.payload_path();
            match fs::symlink_metadata(&root) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
                Err(error) => Err(error),
                Ok(_) => {
                    spec.verify_payload(&self.0.path, &root)?;
                    Ok(true)
                }
            }
        }
        /// Recover a managed Ready generation only after exclusive owner and
        /// worker leases establish abandonment. Ready authorizes only tracked
        /// users: publish writer exposure before permitting untracked work.
        /// Unconfirmed WriterExposed generations remain ineligible.
        pub fn begin_managed_recovery(&mut self) -> io::Result<()> {
            self.verify_managed_directory()?;
            if self.state() == State::Ready {
                return self
                    .0
                    .transition(State::Cleaning, self.0.record.identity.clone());
            }
            self.begin_cleanup()
        }
        /// Explicit host cleanup, only after confirmed shutdown and begin_cleanup.
        /// Keep the marker until all ordinary contents are removed. Loss of the
        /// marker on an existing root is ambiguous and requires diagnosis.
        pub fn cleanup_managed_directory(&mut self) -> io::Result<()> {
            self.cleanup_managed_with(|| Ok(()))
        }
        fn cleanup_managed_with(
            &mut self,
            mut checkpoint: impl FnMut() -> io::Result<()>,
        ) -> io::Result<()> {
            if self.state() != State::Cleaning {
                return Err(invalid("managed temporary cleanup has not begun"));
            }
            self.0.check()?;
            let spec = self
                .0
                .record
                .managed()?
                .ok_or_else(|| invalid("temporary payload has no managed identity"))?;
            let users = self
                .0
                .users
                .as_ref()
                .ok_or_else(|| invalid("managed temporary worker lease is missing"))?;
            spec.check_users(&users.0)?;
            let root = self.payload_path();
            match fs::symlink_metadata(&root) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => (),
                Err(error) => return Err(error),
                Ok(_) => {
                    let identity = spec.verify_payload(&self.0.path, &root)?;
                    for entry in fs::read_dir(&root)? {
                        let entry = entry?;
                        if entry.file_name() == PAYLOAD_MARKER {
                            continue;
                        }
                        check_identity(&root, &identity)?;
                        let info = fs::symlink_metadata(entry.path())?;
                        if info.is_dir() && !info.file_type().is_symlink() {
                            fs::remove_dir_all(entry.path())?;
                        } else {
                            fs::remove_file(entry.path())?;
                        }
                        checkpoint()?;
                    }
                    spec.verify_payload(&self.0.path, &root)?;
                    fs::remove_file(root.join(PAYLOAD_MARKER))?;
                    checkpoint()?;
                    check_identity(&root, &identity)?;
                    fs::remove_dir(&root)?;
                    checkpoint()?;
                    sync_directory(&self.0.path)?;
                }
            }
            match fs::symlink_metadata(self.0.path.join(WITNESS)) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(error) => return Err(error),
                Ok(_) => {
                    spec.witness_file(&self.0.path, 1)?;
                }
            }
            fs::remove_file(self.0.path.join(WITNESS))?;
            checkpoint()?;
            sync_directory(&self.0.path)
        }
        /// Only records whose original owner confirmed shutdown are eligible.
        /// The host must still verify payload identity before removing anything.
        pub fn begin_cleanup(&mut self) -> io::Result<()> {
            if self.0.record.state == State::Cleaning {
                return self.0.check();
            }
            if !matches!(
                self.0.record.state,
                State::CleanupEligible | State::Cleaning
            ) {
                return Err(invalid(
                    "temporary generation has unconfirmed ownership or writers",
                ));
            }
            self.0
                .transition(State::Cleaning, self.0.record.identity.clone())
        }
        /// Remove only empty control storage after host cleanup, or an unused
        /// preparation. Any payload/replacement/unknown entry prevents retirement.
        pub fn retire(self) -> io::Result<()> {
            self.0.retire()
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::{
            process::{Child, Command, Stdio},
            time::{Duration, Instant},
        };

        fn setup() -> (tempfile::TempDir, Registry) {
            let directory = tempfile::tempdir().unwrap();
            let registry = Registry::create(&directory.path().join("registry")).unwrap();
            (directory, registry)
        }
        fn record_path(registry: &Registry, name: &str) -> PathBuf {
            registry.0.path.join(name).join("record")
        }
        #[cfg(unix)]
        #[test]
        fn current_user_domains_authenticate_and_preserve_unknown_or_linked_storage() {
            let parent = tempfile::tempdir().unwrap();
            let registry =
                Registry::open_or_create_for_current_user(parent.path(), "test-recovery").unwrap();
            assert!(Registry::open_or_create_for_current_user(parent.path(), "../bad").is_err());
            assert!(Registry::open_for_current_user(&registry.0.path).is_ok());
            assert!(
                Registry::open_owned(&registry.0.path, effective_user().wrapping_add(1)).is_err()
            );
            let path = registry.0.path.clone();
            drop(registry);
            fs::remove_file(path.join("registry.lock")).unwrap();
            fs::write(path.join("unrelated"), b"preserve\r\n").unwrap();
            assert!(
                Registry::open_or_create_for_current_user(parent.path(), "test-recovery").is_err()
            );
            assert_eq!(fs::read(path.join("unrelated")).unwrap(), b"preserve\r\n");
            assert!(!path.join("registry.lock").exists());
            let moved = parent.path().join("moved");
            fs::rename(&path, &moved).unwrap();
            std::os::unix::fs::symlink(&moved, &path).unwrap();
            assert!(
                Registry::open_or_create_for_current_user(parent.path(), "test-recovery").is_err()
            );
            assert_eq!(fs::read(moved.join("unrelated")).unwrap(), b"preserve\r\n");
        }
        #[cfg(unix)]
        #[test]
        fn ready_recovery_requires_managed_identity_and_excludes_late_workers() {
            let (_directory, registry) = setup();
            let mut owner = registry.reserve().unwrap();
            owner.create_managed_directory().unwrap();
            let name = owner.generation().to_owned();
            let worker = registry.join_worker(&name).unwrap().unwrap();
            drop(owner);
            assert!(registry.try_claim(&name).unwrap().is_none());
            drop(worker);
            let mut claim = registry.try_claim(&name).unwrap().unwrap();
            assert!(registry.join_worker(&name).unwrap().is_none());
            claim.begin_managed_recovery().unwrap();
            assert!(registry.join_worker(&name).is_err());
            claim.cleanup_managed_directory().unwrap();
            claim.retire().unwrap();
            let mut owner = registry.reserve().unwrap();
            owner.publish_ready("opaque").unwrap();
            let name = owner.generation().to_owned();
            drop(owner);
            let mut claim = registry.try_claim(&name).unwrap().unwrap();
            assert!(claim.begin_managed_recovery().is_err());
        }
        #[cfg(unix)]
        #[test]
        fn independent_worker_leases_block_shutdown_and_recovery_until_the_last_worker_stops() {
            let (_directory, registry) = setup();
            let mut owner = registry.reserve().unwrap();
            let root = owner.create_managed_directory().unwrap();
            let name = owner.generation().to_owned();
            let first = registry.join_worker(&name).unwrap().unwrap();
            let second = Registry::open(&registry.0.path)
                .unwrap()
                .join_worker(&name)
                .unwrap()
                .unwrap();
            assert_eq!(first.path(), root);
            let before = fs::read(record_path(&registry, &name)).unwrap();
            assert_eq!(
                owner.confirm_shutdown().unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
            assert_eq!(before, fs::read(record_path(&registry, &name)).unwrap());
            let duplicate = first._lease.0.try_clone().unwrap();
            drop(first);
            assert_eq!(
                owner.confirm_shutdown().unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
            drop(second);
            owner.confirm_shutdown().unwrap();
            assert!(registry.join_worker(&name).is_err());
            drop(owner);
            let mut claim = registry.try_claim(&name).unwrap().unwrap();
            assert!(registry.try_claim(&name).unwrap().is_none());
            assert!(claim.verify_managed_directory().unwrap());
            assert!(claim.cleanup_managed_directory().is_err());
            claim.begin_cleanup().unwrap();
            let outside = tempfile::tempdir().unwrap();
            fs::write(outside.path().join("sentinel"), b"keep\r\n").unwrap();
            fs::create_dir(root.join("work")).unwrap();
            fs::write(root.join("work/data"), b"owned").unwrap();
            std::os::unix::fs::symlink(outside.path(), root.join("link")).unwrap();
            claim.cleanup_managed_directory().unwrap();
            assert_eq!(
                fs::read(outside.path().join("sentinel")).unwrap(),
                b"keep\r\n"
            );
            assert!(!claim.verify_managed_directory().unwrap());
            claim.cleanup_managed_directory().unwrap();
            claim.retire().unwrap();
            drop(duplicate);
            assert!(registry.generations().unwrap().is_empty());
        }
        #[cfg(unix)]
        #[test]
        fn managed_identity_rejects_root_marker_and_worker_lock_replacement() {
            for replacement in ["root", "marker", "users", "owner", "witness"] {
                let (directory, registry) = setup();
                let mut owner = registry.reserve().unwrap();
                let root = owner.create_managed_directory().unwrap();
                let name = owner.generation().to_owned();
                let mut worker = Some(registry.join_worker(&name).unwrap().unwrap());
                match replacement {
                    "root" => {
                        fs::rename(&root, directory.path().join("moved-root")).unwrap();
                        private_directory(&root).unwrap();
                        fs::copy(
                            registry.0.path.join(&name).join(WITNESS),
                            root.join(PAYLOAD_MARKER),
                        )
                        .unwrap();
                    }
                    "marker" => {
                        fs::remove_file(root.join(PAYLOAD_MARKER)).unwrap();
                        fs::copy(
                            registry.0.path.join(&name).join(WITNESS),
                            root.join(PAYLOAD_MARKER),
                        )
                        .unwrap();
                    }
                    "users" => {
                        let path = registry.0.path.join(&name).join("users");
                        fs::rename(&path, directory.path().join("moved-users")).unwrap();
                        drop(new_file(&path).unwrap());
                    }
                    "owner" => {
                        // No worker remains: recovery must reject the substituted
                        // owner inode even though its new lock can be acquired.
                        worker.take();
                        let path = registry.0.path.join(&name).join("lease");
                        fs::rename(&path, directory.path().join("moved-owner")).unwrap();
                        drop(new_file(&path).unwrap());
                        assert!(registry.try_claim(&name).is_err());
                    }
                    "witness" => {
                        let path = registry.0.path.join(&name).join(WITNESS);
                        fs::rename(&path, directory.path().join("moved-witness")).unwrap();
                        let mut copy = new_file(&path).unwrap();
                        copy.write_all(b"replacement").unwrap();
                    }
                    _ => unreachable!(),
                }
                fs::write(root.join("sentinel"), b"unchanged\r\n").unwrap();
                assert!(registry.join_worker(&name).is_err());
                drop(owner);
                if matches!(replacement, "users" | "owner") {
                    assert!(registry.try_claim(&name).is_err());
                } else {
                    assert!(registry.try_claim(&name).unwrap().is_none());
                }
                drop(worker);
                if !matches!(replacement, "users" | "owner") {
                    let claim = registry.try_claim(&name).unwrap().unwrap();
                    assert!(claim.verify_managed_directory().is_err());
                }
                assert_eq!(fs::read(root.join("sentinel")).unwrap(), b"unchanged\r\n");
            }
        }
        #[test]
        fn legacy_records_without_worker_files_remain_claimable_but_cannot_admit_workers() {
            let (_directory, registry) = setup();
            let owner = registry.reserve().unwrap();
            let name = owner.generation().to_owned();
            drop(owner);
            assert!(!registry.0.path.join(&name).join("users").exists());
            registry
                .try_claim(&name)
                .unwrap()
                .unwrap()
                .retire()
                .unwrap();
            let mut owner = registry.reserve().unwrap();
            owner.publish_ready("ordinary opaque identity").unwrap();
            assert!(registry.join_worker(owner.generation()).is_err());
            let name = owner.generation().to_owned();
            drop(owner);
            let path = registry.0.path.join(&name);
            let mut unrelated = new_file(&path.join("users")).unwrap();
            unrelated.write_all(b"foreign control bytes").unwrap();
            drop(unrelated);
            assert!(registry.try_claim(&name).is_err());
            fs::rename(&path, registry.0.path.join(format!(".retired-{name}"))).unwrap();
            assert!(registry.reap_retired().is_err());
            assert_eq!(
                fs::read(registry.0.path.join(format!(".retired-{name}/users"))).unwrap(),
                b"foreign control bytes"
            );
        }
        #[cfg(not(unix))]
        #[test]
        fn unsupported_managed_identity_does_not_create_payloads() {
            let (_directory, registry) = setup();
            let mut owner = registry.reserve().unwrap();
            assert_eq!(
                owner.create_managed_directory().unwrap_err().kind(),
                io::ErrorKind::Unsupported
            );
            assert!(!owner.payload_path().exists());
            assert!(!owner.0.path.join(WITNESS).exists());
            owner
                .publish_ready("ordinary identity remains available")
                .unwrap();
        }
        #[test]
        fn live_owners_and_competing_recoverers_cannot_be_claimed() {
            let (_directory, registry) = setup();
            let owner = registry.reserve().unwrap();
            let name = owner.generation().to_owned();
            let duplicate = owner.0._lease.0.try_clone().unwrap();
            let other = Registry::open(&registry.0.path).unwrap();
            assert!(other.try_claim(&name).unwrap().is_none());
            drop(owner);
            let claim = other.try_claim(&name).unwrap().unwrap();
            assert!(registry.try_claim(&name).unwrap().is_none());
            let duplicate_claim = claim.0._lease.0.try_clone().unwrap();
            drop(claim);
            let claim = registry.try_claim(&name).unwrap().unwrap();
            // Reacquisition must work with duplicate handles still open.
            // Close them before retirement renames the directory on Windows.
            drop((duplicate, duplicate_claim));
            claim.retire().unwrap();
            assert!(other.generations().unwrap().is_empty());
            assert!(other.try_claim(&name).unwrap().is_none());
        }
        #[test]
        fn cleanup_retries_keep_the_published_record_and_recheck_ownership() {
            let (directory, registry) = setup();
            let mut owner = registry.reserve().unwrap();
            let name = owner.generation().to_owned();
            owner.publish_ready("verified-empty-payload").unwrap();
            owner.confirm_shutdown().unwrap();
            drop(owner);
            let mut claim = registry.try_claim(&name).unwrap().unwrap();
            claim.begin_cleanup().unwrap();
            let path = record_path(&registry, &name);
            let identity = same_file::Handle::from_path(&path).unwrap();
            let bytes = fs::read(&path).unwrap();
            claim.begin_cleanup().unwrap();
            assert_eq!(identity, same_file::Handle::from_path(&path).unwrap());
            assert_eq!(bytes, fs::read(&path).unwrap());
            drop(identity);
            // Idempotence must not bypass a poisoned guard or replacement checks.
            claim.0.failed = true;
            assert!(claim.begin_cleanup().is_err());
            drop(claim);
            let mut claim = registry.try_claim(&name).unwrap().unwrap();
            let root = registry.0.path.join(&name);
            let moved = directory.path().join("moved");
            #[cfg(windows)]
            {
                // Keep the original directory identity while closing the child
                // handles so Windows permits the simulated replacement.
                let outside = new_file(&directory.path().join("outside-lease")).unwrap();
                claim.0._lease = Lease::acquire(outside).unwrap().unwrap();
                drop(claim.0.users.take());
                drop(claim.0.users_identity.take());
            }
            fs::rename(&root, &moved).unwrap();
            private_directory(&root).unwrap();
            assert!(claim.begin_cleanup().is_err());
            assert_eq!(bytes, fs::read(moved.join("record")).unwrap());
        }
        #[test]
        fn combined_handoff_validates_before_publication_and_requires_confirmed_shutdown() {
            for confirmed in [false, true] {
                let (_directory, registry) = setup();
                let mut owner = registry.reserve().unwrap();
                let name = owner.generation().to_owned();
                let path = record_path(&registry, &name);
                let before = fs::read(&path).unwrap();
                for invalid in [String::new(), "i".repeat(MAX_IDENTITY_BYTES + 1)] {
                    assert!(owner.publish_ready_for_writers(&invalid).is_err());
                    assert_eq!(before, fs::read(&path).unwrap());
                }
                fs::write(owner.payload_path(), b"preserve original\r\n").unwrap();
                owner
                    .publish_ready_for_writers(&"i".repeat(MAX_IDENTITY_BYTES))
                    .unwrap();
                assert!(owner.publish_ready("again").is_err());
                assert!(owner.expose_writers().is_err());
                assert!(registry.try_claim(&name).unwrap().is_none());
                if confirmed {
                    owner.confirm_shutdown().unwrap();
                }
                drop(owner);
                let mut claim = registry.try_claim(&name).unwrap().unwrap();
                assert_eq!(claim.identity().unwrap().len(), MAX_IDENTITY_BYTES);
                assert_eq!(claim.begin_cleanup().is_ok(), confirmed);
                let payload = claim.payload_path();
                assert!(claim.retire().is_err());
                assert_eq!(fs::read(payload).unwrap(), b"preserve original\r\n");
            }
        }
        #[test]
        fn cleanup_needs_original_owner_confirmation_and_never_deletes_payloads() {
            for state in [
                State::Prepared,
                State::Ready,
                State::WriterExposed,
                State::CleanupEligible,
                State::Cleaning,
            ] {
                let (_directory, registry) = setup();
                let mut owner = registry.reserve().unwrap();
                let name = owner.generation().to_owned();
                let payload = owner.payload_path();
                fs::write(&payload, b"preserve me\r\n").unwrap();
                if state != State::Prepared {
                    owner.publish_ready("host-verified-identity").unwrap();
                }
                if state == State::WriterExposed {
                    owner.expose_writers().unwrap();
                }
                if matches!(state, State::CleanupEligible | State::Cleaning) {
                    owner.confirm_shutdown().unwrap();
                }
                drop(owner);
                let mut claim = registry.try_claim(&name).unwrap().unwrap();
                if state == State::Cleaning {
                    claim.begin_cleanup().unwrap();
                }
                assert_eq!(claim.state(), state);
                assert_eq!(
                    claim.begin_cleanup().is_ok(),
                    matches!(state, State::CleanupEligible | State::Cleaning)
                );
                assert!(claim.retire().is_err());
                assert_eq!(fs::read(&payload).unwrap(), b"preserve me\r\n");
                let claim = registry.try_claim(&name).unwrap().unwrap();
                fs::remove_file(payload).unwrap();
                if matches!(
                    state,
                    State::Prepared | State::CleanupEligible | State::Cleaning
                ) {
                    claim.retire().unwrap();
                    assert!(registry.generations().unwrap().is_empty());
                } else {
                    assert!(claim.retire().is_err());
                }
            }
        }
        #[test]
        fn record_and_identity_limits_are_exact_and_failed_assignments_preserve_state() {
            let (_directory, registry) = setup();
            let mut owner = registry.reserve().unwrap();
            let name = owner.generation().to_owned();
            let path = record_path(&registry, &name);
            let before = fs::read(&path).unwrap();
            assert!(
                owner
                    .publish_ready(&"i".repeat(MAX_IDENTITY_BYTES + 1))
                    .is_err()
            );
            assert!(owner.expose_writers().is_err());
            assert_eq!(fs::read(&path).unwrap(), before);
            owner
                .publish_ready(&"i".repeat(MAX_IDENTITY_BYTES))
                .unwrap();
            assert!(owner.publish_ready("again").is_err());
            drop(owner);
            let mut bytes = fs::read(&path).unwrap();
            bytes.resize(MAX_RECORD_BYTES, b' ');
            fs::write(&path, &bytes).unwrap();
            assert!(registry.try_claim(&name).unwrap().is_some());
            bytes.push(b' ');
            fs::write(&path, &bytes).unwrap();
            assert!(registry.try_claim(&name).is_err());
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
        #[test]
        fn invalid_records_and_unrelated_entries_are_retained() {
            let (_directory, registry) = setup();
            let owner = registry.reserve().unwrap();
            let name = owner.generation().to_owned();
            drop(owner);
            let path = record_path(&registry, &name);
            let good = fs::read(&path).unwrap();
            let parsed: serde_json::Value = serde_json::from_slice(&good).unwrap();
            let mut invalid_records = vec![vec![], b"{".to_vec()];
            for (key, value) in [
                ("version", serde_json::json!(2)),
                ("generation", serde_json::json!("../outside")),
                ("extra", serde_json::json!(true)),
                ("identity", serde_json::json!("unexpected")),
                ("state", serde_json::json!("Cleaning")),
            ] {
                let mut bad = parsed.clone();
                bad[key] = value;
                invalid_records.push(serde_json::to_vec(&bad).unwrap());
            }
            for bytes in invalid_records {
                fs::write(&path, &bytes).unwrap();
                assert!(registry.try_claim(&name).is_err());
                assert_eq!(fs::read(&path).unwrap(), bytes);
            }
            fs::write(&path, &good).unwrap();
            let unknown = registry.0.path.join(&name).join("unrelated");
            fs::write(&unknown, b"leave alone").unwrap();
            assert!(
                registry
                    .try_claim(&name)
                    .unwrap()
                    .unwrap()
                    .retire()
                    .is_err()
            );
            assert_eq!(fs::read(&unknown).unwrap(), b"leave alone");
            assert!(registry.try_claim("../outside").is_err());
            fs::write(registry.0.path.join("unrelated"), b"keep").unwrap();
            assert!(registry.generations().is_err());
        }
        #[test]
        fn incomplete_creation_and_registry_headers_fail_closed() {
            let (directory, registry) = setup();
            let path = registry.0.path.clone();
            for bytes in [
                b"".as_slice(),
                b"SCRIPTA-TEMPORARY-REGISTRY-2\n",
                b"SCRIPTA-TEMPORARY-REGISTRY-1\nextra",
            ] {
                fs::write(path.join("registry.lock"), bytes).unwrap();
                assert!(Registry::open(&path).is_err());
                assert_eq!(fs::read(path.join("registry.lock")).unwrap(), bytes);
            }
            fs::write(path.join("registry.lock"), MAGIC).unwrap();
            let name = "0".repeat(32);
            let partial = path.join(&name);
            private_directory(&partial).unwrap();
            assert!(registry.try_claim(&name).is_err());
            drop(new_file(&partial.join("lease")).unwrap());
            assert!(registry.try_claim(&name).is_err());
            fs::write(partial.join("payload"), b"unrecorded").unwrap();
            assert!(registry.try_claim(&name).is_err());
            assert_eq!(fs::read(partial.join("payload")).unwrap(), b"unrecorded");
            assert!(Registry::create(&path).is_err());
            let unknown = directory.path().join("unknown");
            private_directory(&unknown).unwrap();
            assert!(Registry::open(&unknown).is_err());
        }
        #[test]
        fn generation_limit_counts_retired_entries_and_rejects_plus_one() {
            let (_directory, registry) = setup();
            for n in 0..MAX_GENERATIONS {
                private_directory(&registry.0.path.join(format!("{n:032x}"))).unwrap();
            }
            assert_eq!(registry.generations().unwrap().len(), MAX_GENERATIONS);
            assert!(registry.reserve().is_err());
            let name = format!("{:032x}", 0);
            fs::rename(
                registry.0.path.join(&name),
                registry.0.path.join(format!(".retired-{name}")),
            )
            .unwrap();
            assert_eq!(registry.names().unwrap().len(), MAX_GENERATIONS);
            assert_eq!(registry.generations().unwrap().len(), MAX_GENERATIONS - 1);
            drop(registry.reserve().unwrap());
            assert_eq!(registry.generations().unwrap().len(), MAX_GENERATIONS);
            private_directory(&registry.0.path.join(format!("{:032x}", MAX_GENERATIONS))).unwrap();
            assert!(registry.generations().is_err());
        }
        #[cfg(unix)]
        #[test]
        fn replacements_symlinks_hardlinks_and_permissions_are_not_adopted() {
            use std::os::unix::fs::{PermissionsExt, symlink};
            let (directory, registry) = setup();
            let mut owner = registry.reserve().unwrap();
            let name = owner.generation().to_owned();
            let path = registry.0.path.join(&name);
            fs::rename(&path, directory.path().join("moved")).unwrap();
            private_directory(&path).unwrap();
            assert!(owner.publish_ready("identity").is_err());
            // A failed I/O publication poisons the original guard.
            fs::remove_dir(&path).unwrap();
            fs::rename(directory.path().join("moved"), &path).unwrap();
            assert!(owner.publish_ready("identity").is_err());
            drop(owner);
            let record = path.join("record");
            let bytes = fs::read(&record).unwrap();
            fs::rename(&record, directory.path().join("original-record")).unwrap();
            symlink(directory.path().join("original-record"), &record).unwrap();
            assert!(registry.try_claim(&name).is_err());
            fs::remove_file(&record).unwrap();
            fs::hard_link(directory.path().join("original-record"), &record).unwrap();
            assert!(registry.try_claim(&name).is_err());
            fs::remove_file(&record).unwrap();
            let mut file = new_file(&record).unwrap();
            file.write_all(&bytes).unwrap();
            fs::set_permissions(&record, fs::Permissions::from_mode(0o644)).unwrap();
            assert!(registry.try_claim(&name).is_err());
            fs::set_permissions(&record, fs::Permissions::from_mode(0o600)).unwrap();
            assert!(registry.try_claim(&name).unwrap().is_some());
            let original = directory.path().join("original-lock");
            fs::rename(registry.0.path.join("registry.lock"), &original).unwrap();
            let mut replacement = new_file(&registry.0.path.join("registry.lock")).unwrap();
            replacement.write_all(MAGIC).unwrap();
            assert!(registry.generations().is_err());
            assert_eq!(fs::read(original).unwrap(), MAGIC);
        }

        // Child-specific environment only. EOF on the test's private stdin ends
        // the helper if the parent exits; no unbounded detached fixture survives.
        #[test]
        fn subprocess_helper() {
            let Some(path) = std::env::var_os("SCRIPTA_REGISTRY_TEST_ROOT") else {
                return;
            };
            let registry = Registry::open(Path::new(&path)).unwrap();
            let step: usize = std::env::var("SCRIPTA_REGISTRY_TEST_STEP")
                .unwrap()
                .parse()
                .unwrap();
            let fused = std::env::var("SCRIPTA_REGISTRY_TEST_FUSED").as_deref() == Ok("1");
            let signal = || {
                fs::write(
                    registry.0.path.parent().unwrap().join("checkpoint"),
                    b"ready",
                )
                .unwrap();
                let _ = io::stdin().read_exact(&mut [0]);
                panic!("fixture input closed before forced kill");
            };
            if step < 5 {
                let mut owner = registry.reserve().unwrap();
                if step > 0 {
                    owner.publish_ready("fixture identity").unwrap();
                }
                if step == 2 {
                    owner.expose_writers().unwrap();
                }
                if step >= 3 {
                    owner.confirm_shutdown().unwrap();
                }
                fs::write(
                    registry.0.path.parent().unwrap().join("generation"),
                    owner.generation(),
                )
                .unwrap();
                if step == 4 {
                    let name = owner.generation().to_owned();
                    drop(owner);
                    let mut claim = registry.try_claim(&name).unwrap().unwrap();
                    claim.begin_cleanup().unwrap();
                    signal();
                } else {
                    signal();
                }
            } else if step < 9 {
                let _domain = registry.lock().unwrap();
                let mut checkpoint = 4;
                registry
                    .reap_retired_with(|| {
                        checkpoint += 1;
                        if checkpoint == step {
                            signal();
                        }
                        Ok(())
                    })
                    .unwrap();
                panic!("retirement checkpoint not reached");
            } else {
                let mut owner = registry.reserve().unwrap();
                if !fused {
                    owner.publish_ready("fixture identity").unwrap();
                }
                fs::write(owner.payload_path(), b"retain interrupted publication").unwrap();
                fs::write(
                    registry.0.path.parent().unwrap().join("generation"),
                    owner.generation(),
                )
                .unwrap();
                let next = Record {
                    state: State::WriterExposed,
                    identity: Some("fixture identity".to_owned()),
                    ..owner.0.record.clone()
                };
                let mut checkpoint = 8;
                owner
                    .0
                    .write_with(&next, || {
                        checkpoint += 1;
                        if checkpoint == step {
                            signal();
                        }
                        Ok(())
                    })
                    .unwrap();
                panic!("publication checkpoint not reached");
            }
        }
        struct TestChild(Child);
        impl Drop for TestChild {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        fn kill_fixture(child: &mut TestChild) {
            child.0.kill().unwrap();
            let status = child.0.wait().unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::process::ExitStatusExt;
                assert_eq!(
                    status.signal(),
                    Some(9),
                    "fixture did not reach forced termination: {status}"
                );
            }
            #[cfg(not(unix))]
            assert!(!status.success());
        }
        #[cfg(unix)]
        #[test]
        fn ownership_subprocess_helper() {
            let Some(root) = std::env::var_os("SCRIPTA_OWNERSHIP_ROOT") else {
                return;
            };
            let registry = Registry::open(Path::new(&root)).unwrap();
            let action = std::env::var("SCRIPTA_OWNERSHIP_ACTION").unwrap();
            let target: usize = std::env::var("SCRIPTA_OWNERSHIP_STEP")
                .unwrap()
                .parse()
                .unwrap();
            let parent = registry.0.path.parent().unwrap();
            let mut count = 0;
            let mut checkpoint = || {
                count += 1;
                if count == target {
                    fs::write(
                        parent.join(format!("checkpoint-{action}-{target}")),
                        b"ready",
                    )
                    .unwrap();
                    let _ = io::stdin().read_exact(&mut [0]);
                    std::process::exit(0);
                }
                Ok(())
            };
            match action.as_str() {
                "prepare" => {
                    let mut owner = registry.reserve().unwrap();
                    fs::write(parent.join("generation"), owner.generation()).unwrap();
                    owner.create_managed_with(&mut checkpoint).unwrap();
                }
                "cleanup" => {
                    let name = fs::read_to_string(parent.join("generation")).unwrap();
                    let mut claim = registry.try_claim(&name).unwrap().unwrap();
                    claim.begin_cleanup().unwrap();
                    claim.cleanup_managed_with(&mut checkpoint).unwrap();
                }
                "worker" => {
                    let name = fs::read_to_string(parent.join("generation")).unwrap();
                    let _worker = registry.join_worker(&name).unwrap().unwrap();
                    checkpoint().unwrap();
                }
                "owner" => {
                    let mut owner = registry.reserve().unwrap();
                    owner.create_managed_directory().unwrap();
                    owner.expose_writers().unwrap();
                    fs::write(parent.join("generation"), owner.generation()).unwrap();
                    checkpoint().unwrap();
                }
                _ => unreachable!(),
            }
            panic!("ownership checkpoint was not reached");
        }
        #[cfg(unix)]
        fn ownership_child(registry: &Registry, action: &str, step: usize) -> TestChild {
            let mut child = TestChild(
                Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "filesystem::temporary::recovery::tests::ownership_subprocess_helper",
                        "--nocapture",
                    ])
                    .env("SCRIPTA_OWNERSHIP_ROOT", &registry.0.path)
                    .env("SCRIPTA_OWNERSHIP_ACTION", action)
                    .env("SCRIPTA_OWNERSHIP_STEP", step.to_string())
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::inherit())
                    .spawn()
                    .unwrap(),
            );
            let deadline = Instant::now() + Duration::from_secs(15);
            while !registry
                .0
                .path
                .parent()
                .unwrap()
                .join(format!("checkpoint-{action}-{step}"))
                .exists()
            {
                assert!(
                    child.0.try_wait().unwrap().is_none(),
                    "ownership child exited"
                );
                assert!(Instant::now() < deadline, "ownership child timed out");
                std::thread::sleep(Duration::from_millis(5));
            }
            child
        }
        #[cfg(unix)]
        #[test]
        fn worker_death_unblocks_shutdown_but_owner_loss_does_not_confirm_it() {
            let _guard = crate::DESCRIPTOR_LIFECYCLE_TEST
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for keep_owner in [false, true] {
                let (_directory, registry) = setup();
                let mut owner = registry.reserve().unwrap();
                owner.create_managed_directory().unwrap();
                owner.expose_writers().unwrap();
                let name = owner.generation().to_owned();
                fs::write(registry.0.path.parent().unwrap().join("generation"), &name).unwrap();
                let mut child = ownership_child(&registry, "worker", 1);
                assert_eq!(
                    owner.confirm_shutdown().unwrap_err().kind(),
                    io::ErrorKind::WouldBlock
                );
                if keep_owner {
                    kill_fixture(&mut child);
                    owner.confirm_shutdown().unwrap();
                    drop(owner);
                    let mut claim = registry.try_claim(&name).unwrap().unwrap();
                    claim.begin_cleanup().unwrap();
                    claim.cleanup_managed_directory().unwrap();
                    claim.retire().unwrap();
                } else {
                    drop(owner);
                    assert!(registry.try_claim(&name).unwrap().is_none());
                    kill_fixture(&mut child);
                    let mut claim = registry.try_claim(&name).unwrap().unwrap();
                    assert!(registry.join_worker(&name).unwrap().is_none());
                    assert!(claim.verify_managed_directory().unwrap());
                    assert!(claim.begin_cleanup().is_err());
                    assert!(claim.cleanup_managed_directory().is_err());
                }
            }
        }
        #[cfg(unix)]
        #[test]
        fn supervisor_sigkill_cannot_release_a_surviving_workers_lease() {
            let _guard = crate::DESCRIPTOR_LIFECYCLE_TEST
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let (_directory, registry) = setup();
            let mut owner = ownership_child(&registry, "owner", 1);
            let name =
                fs::read_to_string(registry.0.path.parent().unwrap().join("generation")).unwrap();
            let mut worker = ownership_child(&registry, "worker", 1);
            kill_fixture(&mut owner);
            assert!(worker.0.try_wait().unwrap().is_none());
            assert!(registry.try_claim(&name).unwrap().is_none());
            kill_fixture(&mut worker);
            let mut claim = registry.try_claim(&name).unwrap().unwrap();
            assert!(claim.verify_managed_directory().unwrap());
            assert!(registry.join_worker(&name).unwrap().is_none());
            assert!(claim.begin_cleanup().is_err());
            assert!(claim.begin_managed_recovery().is_err());
            assert!(claim.cleanup_managed_directory().is_err());
        }
        #[cfg(unix)]
        #[test]
        fn interrupted_managed_preparation_is_retained_and_cleanup_replays_without_losing_identity()
        {
            let _guard = crate::DESCRIPTOR_LIFECYCLE_TEST
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for step in 1..=5 {
                let (_directory, registry) = setup();
                let mut child = ownership_child(&registry, "prepare", step);
                kill_fixture(&mut child);
                let name = fs::read_to_string(registry.0.path.parent().unwrap().join("generation"))
                    .unwrap();
                let mut claim = registry.try_claim(&name).unwrap().unwrap();
                if step == 5 {
                    assert!(claim.verify_managed_directory().unwrap());
                    claim.begin_managed_recovery().unwrap();
                    claim.cleanup_managed_directory().unwrap();
                    claim.retire().unwrap();
                    assert!(registry.generations().unwrap().is_empty());
                } else {
                    assert!(claim.verify_managed_directory().is_err());
                    assert!(claim.begin_cleanup().is_err());
                    assert!(claim.begin_managed_recovery().is_err());
                    assert!(claim.retire().is_err());
                }
            }
            for step in 1..=4 {
                let (_directory, registry) = setup();
                let mut owner = registry.reserve().unwrap();
                let payload = owner.create_managed_directory().unwrap();
                fs::create_dir(payload.join("work")).unwrap();
                fs::write(payload.join("work/data"), b"owned\r\n").unwrap();
                owner.confirm_shutdown().unwrap();
                let name = owner.generation().to_owned();
                drop(owner);
                fs::write(registry.0.path.parent().unwrap().join("generation"), &name).unwrap();
                let mut child = ownership_child(&registry, "cleanup", step);
                kill_fixture(&mut child);
                let mut claim = registry.try_claim(&name).unwrap().unwrap();
                assert_eq!(claim.state(), State::Cleaning);
                if step == 2 {
                    // Marker unlink and rmdir cannot be one portable operation.
                    // Never infer ownership of the surviving empty directory.
                    assert!(claim.cleanup_managed_directory().is_err());
                    assert!(payload.is_dir());
                    assert_eq!(fs::read_dir(&payload).unwrap().count(), 0);
                    assert!(claim.retire().is_err());
                } else {
                    claim.cleanup_managed_directory().unwrap();
                    claim.cleanup_managed_directory().unwrap();
                    claim.retire().unwrap();
                    assert!(registry.generations().unwrap().is_empty());
                }
            }
        }
        #[test]
        fn forced_kill_releases_ownership_and_interrupted_retirement_replays() {
            let _guard = crate::DESCRIPTOR_LIFECYCLE_TEST
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for (step, fused) in (0..14)
                .map(|step| (step, false))
                .chain((9..14).map(|step| (step, true)))
            {
                let (directory, registry) = setup();
                if (5..9).contains(&step) {
                    let owner = registry.reserve().unwrap();
                    let name = owner.generation().to_owned();
                    drop(owner);
                    fs::rename(
                        registry.0.path.join(&name),
                        registry.0.path.join(format!(".retired-{name}")),
                    )
                    .unwrap();
                }
                let mut child = TestChild(
                    Command::new(std::env::current_exe().unwrap())
                        .args([
                            "--exact",
                            "filesystem::temporary::recovery::tests::subprocess_helper",
                            "--nocapture",
                        ])
                        .env("SCRIPTA_REGISTRY_TEST_ROOT", &registry.0.path)
                        .env("SCRIPTA_REGISTRY_TEST_STEP", step.to_string())
                        .env("SCRIPTA_REGISTRY_TEST_FUSED", if fused { "1" } else { "0" })
                        .stdin(Stdio::piped())
                        .stdout(Stdio::null())
                        .stderr(Stdio::inherit())
                        .spawn()
                        .unwrap(),
                );
                let deadline = Instant::now() + Duration::from_secs(15);
                while !directory.path().join("checkpoint").exists() {
                    assert!(
                        child.0.try_wait().unwrap().is_none(),
                        "fixture exited at step {step}"
                    );
                    assert!(
                        Instant::now() < deadline,
                        "fixture timed out at step {step}"
                    );
                    std::thread::sleep(Duration::from_millis(5));
                }
                if !(5..9).contains(&step) {
                    let name = fs::read_to_string(directory.path().join("generation")).unwrap();
                    assert!(registry.try_claim(&name).unwrap().is_none());
                }
                kill_fixture(&mut child);
                let reopened = Registry::open(&registry.0.path).unwrap();
                if step < 5 {
                    let name = fs::read_to_string(directory.path().join("generation")).unwrap();
                    let mut claim = reopened.try_claim(&name).unwrap().unwrap();
                    assert_eq!(
                        claim.state(),
                        [
                            State::Prepared,
                            State::Ready,
                            State::WriterExposed,
                            State::CleanupEligible,
                            State::Cleaning
                        ][step]
                    );
                    assert_eq!(claim.begin_cleanup().is_ok(), step >= 3);
                    if step == 0 || step >= 3 {
                        claim.retire().unwrap();
                    } else {
                        assert!(claim.retire().is_err());
                    }
                } else if step < 9 {
                    reopened.reap_retired().unwrap();
                    assert!(reopened.generations().unwrap().is_empty());
                    assert_eq!(fs::read_dir(&reopened.0.path).unwrap().count(), 1);
                    assert_eq!(reopened.reap_retired().unwrap(), 0);
                } else {
                    let name = fs::read_to_string(directory.path().join("generation")).unwrap();
                    let mut claim = reopened.try_claim(&name).unwrap().unwrap();
                    assert_eq!(
                        claim.state(),
                        if step < 12 {
                            if fused { State::Prepared } else { State::Ready }
                        } else {
                            State::WriterExposed
                        }
                    );
                    assert!(claim.begin_cleanup().is_err());
                    let payload = claim.payload_path();
                    assert!(claim.retire().is_err());
                    assert_eq!(
                        fs::read(payload).unwrap(),
                        b"retain interrupted publication"
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use scr_runtime::ContextOptions;

    fn with_context(test: impl FnOnce(&mut RuntimeContext<'_>)) {
        let mut settings = ContextOptions::default();
        let mut input = std::io::empty();
        let mut output = Vec::new();
        let mut error = Vec::new();
        test(&mut RuntimeContext {
            working_directory: &mut settings.working_directory,
            script_path: None,
            cli_arguments: &[],
            environment: &mut settings.environment,
            input: &mut input,
            output: &mut output,
            error: &mut error,
            runtime_identity: Some(Rc::new(())),
            cancellation: None,
            permissions: &settings.permissions,
            call_span: Default::default(),
            max_value_bytes: None,
        });
    }
    fn registration(context: &RuntimeContext<'_>) -> Registration {
        Registration {
            owner: Rc::new(()),
            runtime: Rc::downgrade(context.runtime_identity.as_ref().unwrap()),
            policy: Rc::new(FilesystemPolicy::default()),
            handles: RefCell::new(Vec::new()),
            allocator: None,
        }
    }
    #[test]
    fn exact_temp_handle_budgets_cleanup_failed_creation_and_include_path_payload() {
        with_context(|context| {
            let directory = tempfile::tempdir().unwrap();
            let parent = fs::canonicalize(directory.path()).unwrap();
            let parent = parent.to_str().unwrap();
            // All generated names contain the eight-byte prefix and 16 random characters.
            let expected = size_of::<Value>() + HANDLE_BYTES + parent.len() + 1 + 8 + 16;
            for is_directory in [false, true] {
                for (limit, success) in [(expected, true), (expected - 1, false)] {
                    let registration = registration(context);
                    context.max_value_bytes = Some(limit);
                    let result = registration.temporary(context, parent, is_directory);
                    if success {
                        let value = result.unwrap();
                        let handle = registration.handle(&value, false).unwrap();
                        assert_eq!(handle.payload_bytes() + size_of::<Value>(), expected);
                        registration.cleanup().unwrap();
                        assert!(handle.state.borrow().is_none());
                    } else {
                        assert_eq!(result.unwrap_err().kind, "ResourceLimitError");
                        assert!(registration.handles.borrow().is_empty());
                    }
                    assert_eq!(fs::read_dir(parent).unwrap().count(), 0);
                }
            }
        });
    }
    #[test]
    fn a_lock_released_after_the_wait_deadline_is_not_acquired() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("lock");
        fs::write(&path, "safe").unwrap();
        let holder = File::options().read(true).write(true).open(&path).unwrap();
        let waiter = File::options().read(true).write(true).open(&path).unwrap();
        fs2::FileExt::lock_exclusive(&holder).unwrap();
        let mut checks = 0;
        let result = acquire_lock(
            &waiter,
            &path,
            "exclusive",
            Duration::from_millis(100),
            || {
                checks += 1;
                if checks == 2 {
                    thread::sleep(Duration::from_millis(110));
                    fs2::FileExt::unlock(&holder).unwrap();
                }
                Ok(())
            },
        );
        assert_eq!(result.unwrap_err().kind, "TimeoutError");
        assert_eq!(checks, 2);
        assert!(acquire_lock(&waiter, &path, "exclusive", Duration::ZERO, || Ok(())).unwrap());
    }
    #[test]
    fn resource_registration_rejects_foreign_runtime_and_survives_teardown_aliases() {
        with_context(|context| {
            let directory = tempfile::tempdir().unwrap();
            let registration = registration(context);
            registration.check_runtime(context).unwrap();
            let value = registration
                .temporary(context, directory.path().to_str().unwrap(), true)
                .unwrap();
            let path = registration.handle(&value, false).unwrap().path.clone();
            context.runtime_identity = Some(Rc::new(()));
            assert_eq!(
                registration.check_runtime(context).unwrap_err().kind,
                "TypeError"
            );
            context.runtime_identity = None;
            assert_eq!(
                registration.check_runtime(context).unwrap_err().kind,
                "TypeError"
            );
            drop(registration);
            assert!(!Path::new(&path).exists());
            let Value::NativeObject(handle) = value else {
                unreachable!()
            };
            assert_eq!(handle.get_property("closed").unwrap(), Value::Bool(true));
        });
    }
}
