//! Host-owned file sessions, shared across workers with stable locks and atomic records.
use super::{Response, cookies};
use fs2::FileExt;
use scr_runtime::{
    MapKey, NativeError, NativeFunction, NativeResult, NativeSignature, NativeType, Runtime,
    RuntimeContext, Value,
};
use serde::{Deserialize, Serialize};
use std::{
    cell::{Cell, RefCell},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

#[derive(Debug, Clone)]
pub struct Config {
    pub directory: PathBuf,
    pub ttl: Duration,
    pub max_sessions: usize,
    pub max_bytes: usize,
    pub secure: bool,
}
impl Config {
    pub fn new(directory: PathBuf) -> Self {
        Self {
            directory,
            ttl: Duration::from_secs(1800),
            max_sessions: 10_000,
            max_bytes: 64 * 1024,
            secure: true,
        }
    }
    /// Validate host limits without preparing storage.
    pub fn validate(&self) -> NativeResult<()> {
        if !(1..=100_000).contains(&self.max_sessions)
            || !(1..=1024 * 1024).contains(&self.max_bytes)
            || self.ttl.as_secs() == 0
            || self.ttl > Duration::from_secs(2_592_000)
        {
            return Err(error("invalid session host limits"));
        }
        Ok(())
    }
    /// The session directory is a dedicated host resource, independent of script file roots.
    /// Existing Unix directories must be private; permissions are never broadened.
    pub fn prepare(&mut self) -> NativeResult<()> {
        self.validate()?;
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&self.directory).map_err(storage)?;
        let metadata = fs::symlink_metadata(&self.directory).map_err(storage)?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            return Err(error("session directory must be a real directory"));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if metadata.permissions().mode() & 0o077 != 0 {
                return Err(error(
                    "session directory must have private Unix permissions (0700)",
                ));
            }
        }
        self.directory = fs::canonicalize(&self.directory).map_err(storage)?;
        Ok(())
    }
}
fn error(message: &str) -> NativeError {
    NativeError::new("SessionError", message)
}
fn storage(_: io::Error) -> NativeError {
    error("session storage operation failed")
}
fn now() -> NativeResult<u64> {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| error("system clock precedes Unix epoch"))?;
    u64::try_from(elapsed.as_millis()).map_err(|_| error("session timestamp exceeds storage range"))
}

fn valid_id(id: &str) -> bool {
    id.len() == 64
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}
fn new_id() -> NativeResult<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| error("session random ID generation failed"))?;
    const HEX: &[u8] = b"0123456789abcdef";
    let mut id = String::with_capacity(64);
    for byte in bytes {
        id.push(HEX[(byte >> 4) as usize] as char);
        id.push(HEX[(byte & 15) as usize] as char);
    }
    Ok(id)
}
fn exists(path: &Path) -> NativeResult<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(storage(e)),
    }
}
fn check_file(path: &Path) -> NativeResult<()> {
    let metadata = fs::symlink_metadata(path).map_err(storage)?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(error("session storage entries must be regular files"));
    }
    if metadata.permissions().readonly() {
        return Err(error("session storage files must be writable"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if metadata.nlink() != 1 || metadata.permissions().mode() & 0o077 != 0 {
            return Err(error(
                "session storage files must be private and unlinked elsewhere",
            ));
        }
    }
    Ok(())
}
fn open(path: &Path, create: bool) -> NativeResult<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    if create {
        match options.create_new(true).open(path) {
            Ok(file) => return Ok(file),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(storage(e)),
        }
    }
    check_file(path)?;
    OpenOptions::new()
        .read(true)
        .write(true)
        .open(path)
        .map_err(storage)
}
fn contended(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::WouldBlock
        || error.raw_os_error() == fs2::lock_contended_error().raw_os_error()
}
fn lock(file: &File, check: &impl Fn() -> NativeResult<()>) -> NativeResult<()> {
    let started = Instant::now();
    loop {
        check()?;
        match file.try_lock_exclusive() {
            Ok(()) => return Ok(()),
            Err(e) if contended(&e) => {
                if started.elapsed() > Duration::from_secs(30) {
                    return Err(error("session lock wait exceeded 30 seconds"));
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(e) => return Err(storage(e)),
        }
    }
}
fn store_lock(config: &Config, check: &impl Fn() -> NativeResult<()>) -> NativeResult<File> {
    let started = Instant::now();
    loop {
        let file = open(&config.directory.join(".store.lock"), true)?;
        lock(&file, check)?;
        if recover_rotation(config, check)? {
            return Ok(file);
        }
        // Never wait for a record lease while holding the store lock: its live
        // owner may need this same lock to finish. No lease is granted meanwhile.
        drop(file);
        check()?;
        if started.elapsed() > Duration::from_secs(30) {
            return Err(error("session rotation recovery wait exceeded 30 seconds"));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}
fn paths(config: &Config, id: &str) -> (PathBuf, PathBuf) {
    (
        config.directory.join(format!("{id}.lock")),
        config.directory.join(format!("{id}.data")),
    )
}
fn expiry(path: &Path) -> NativeResult<u64> {
    check_file(path)?;
    let mut bytes = [0; 8];
    File::open(path)
        .map_err(storage)?
        .read_exact(&mut bytes)
        .map_err(storage)?;
    Ok(u64::from_be_bytes(bytes))
}
fn atomic_record(
    config: &Config,
    id: &str,
    expires: u64,
    bytes: &[u8],
    check: &impl Fn() -> NativeResult<()>,
) -> NativeResult<()> {
    if bytes.len() > config.max_bytes {
        return Err(error("session value byte limit exceeded"));
    }
    replace_record(
        config,
        id,
        check,
        |file| {
            file.write_all(&expires.to_be_bytes()).map_err(storage)?;
            check()?;
            for chunk in bytes.chunks(64 * 1024) {
                file.write_all(chunk).map_err(storage)?;
                check()?;
            }
            Ok(())
        },
        |file, path| file.persist(path).map(|_| ()).map_err(|e| storage(e.error)),
    )
}
// Caller holds the stable store/record locks. I/O seams exercise failures against
// the real staging lifetime without requiring disk exhaustion in tests.
fn replace_record(
    config: &Config,
    id: &str,
    check: &impl Fn() -> NativeResult<()>,
    stage: impl FnOnce(&mut File) -> NativeResult<()>,
    publish: impl FnOnce(tempfile::NamedTempFile, &Path) -> NativeResult<()>,
) -> NativeResult<()> {
    check()?;
    let (_, path) = paths(config, id);
    if exists(&path)? {
        check_file(&path)?;
    }
    let mut temporary = tempfile::Builder::new()
        .prefix(".session-tmp-")
        .tempfile_in(&config.directory)
        .map_err(storage)?;
    stage(temporary.as_file_mut())?;
    temporary.as_file().sync_all().map_err(storage)?;
    check()?;
    if exists(&path)? {
        check_file(&path)?;
    }
    // Publication is the commit point: no cancellation/fallible work follows it.
    publish(temporary, &path)
}
const ROTATION_FILE: &str = ".session-rotation";
const ROTATION_MAGIC: &[u8; 8] = b"SCRROT1\n";
const ROTATION_HEADER: usize = 152;
struct Rotation<'a> {
    old: &'a str,
    new: &'a str,
    expires: u64,
    bytes: &'a [u8],
}

#[cfg(test)]
type RotationFault = Box<dyn Fn(&str) -> NativeResult<()>>;
#[cfg(test)]
thread_local! {
    static ROTATION_FAULT: RefCell<Option<RotationFault>> = RefCell::new(None);
}
#[cfg(test)]
fn rotation_checkpoint(step: &str) -> NativeResult<()> {
    ROTATION_FAULT.with(|fault| fault.borrow().as_ref().map_or(Ok(()), |fault| fault(step)))
}

// Directory synchronization is available through safe std APIs on Unix. Windows
// retains process-crash recovery; no directory-entry power-loss claim is made.
fn sync_store(config: &Config) -> NativeResult<()> {
    #[cfg(unix)]
    File::open(&config.directory)
        .map_err(storage)?
        .sync_all()
        .map_err(storage)?;
    #[cfg(not(unix))]
    let _ = config;
    Ok(())
}
fn read_payload(
    file: &mut File,
    len: usize,
    check: &impl Fn() -> NativeResult<()>,
) -> NativeResult<Vec<u8>> {
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(len)
        .map_err(|_| error("session recovery allocation failed"))?;
    bytes.resize(len, 0);
    for chunk in bytes.chunks_mut(64 * 1024) {
        check()?;
        file.read_exact(chunk).map_err(storage)?;
    }
    let mut trailing = [0];
    if file.read(&mut trailing).map_err(storage)? != 0 {
        return Err(error("invalid session recovery framing"));
    }
    check()?;
    Ok(bytes)
}
fn validate_payload(
    config: &Config,
    bytes: &[u8],
    check: &impl Fn() -> NativeResult<()>,
) -> NativeResult<()> {
    let data = value(
        serde_json::from_slice::<Stored>(bytes)
            .map_err(|_| error("invalid session recovery payload"))?,
    );
    if !matches!(data, Value::Map(_)) {
        return Err(error("session recovery payload must contain a map"));
    }
    measure(&data, 0, &mut 0, config.max_bytes, check)?;
    fn unique_keys(value: &Value, check: &impl Fn() -> NativeResult<()>) -> NativeResult<()> {
        check()?;
        match value {
            Value::List(items) => {
                for value in items {
                    unique_keys(value, check)?;
                }
            }
            Value::Map(items) => {
                let mut keys = std::collections::HashSet::new();
                keys.try_reserve(items.len())
                    .map_err(|_| error("session recovery allocation failed"))?;
                for (key, value) in items {
                    check()?;
                    if !keys.insert(key) {
                        return Err(error("duplicate session recovery map key"));
                    }
                    unique_keys(value, check)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
    unique_keys(&data, check)?;
    Ok(())
}
fn validate_published(
    config: &Config,
    path: &Path,
    check: &impl Fn() -> NativeResult<()>,
) -> NativeResult<()> {
    check_file(path)?;
    let mut file = File::open(path).map_err(storage)?;
    let len = file.metadata().map_err(storage)?.len();
    if len < 8 || len > config.max_bytes as u64 + 8 {
        return Err(error("session recovery record exceeds storage bounds"));
    }
    let mut expiry = [0; 8];
    file.read_exact(&mut expiry).map_err(storage)?;
    let bytes = read_payload(&mut file, len as usize - 8, check)?;
    validate_payload(config, &bytes, check)
}
fn publish_rotation(
    config: &Config,
    rotation: &Rotation<'_>,
    accepted: &Cell<bool>,
    check: &impl Fn() -> NativeResult<()>,
) -> NativeResult<()> {
    check()?;
    if !valid_id(rotation.old)
        || !valid_id(rotation.new)
        || rotation.old == rotation.new
        || rotation.bytes.len() > config.max_bytes
    {
        return Err(error("invalid session rotation intent"));
    }
    let old = paths(config, rotation.old);
    let new = paths(config, rotation.new);
    if exists(&old.1)? {
        check_file(&old.1)?;
    }
    if exists(&new.1)? {
        return Err(error("session rotation reservation was already published"));
    }
    // Locks predate the intent and must survive with it. Do not replace their
    // inodes, since the request holds leases on these same stable files.
    for path in [&old.0, &new.0] {
        open(path, false)?.sync_all().map_err(storage)?;
    }
    let mut header = [0; ROTATION_HEADER];
    header[..8].copy_from_slice(ROTATION_MAGIC);
    header[8..72].copy_from_slice(rotation.old.as_bytes());
    header[72..136].copy_from_slice(rotation.new.as_bytes());
    header[136..144].copy_from_slice(&rotation.expires.to_be_bytes());
    header[144..].copy_from_slice(&(rotation.bytes.len() as u64).to_be_bytes());
    let mut file = tempfile::Builder::new()
        .prefix(".session-tmp-")
        .tempfile_in(&config.directory)
        .map_err(storage)?;
    file.write_all(&header).map_err(storage)?;
    check()?;
    #[cfg(test)]
    rotation_checkpoint("intent-header")?;
    for chunk in rotation.bytes.chunks(64 * 1024) {
        file.write_all(chunk).map_err(storage)?;
        check()?;
        #[cfg(test)]
        rotation_checkpoint("intent-payload")?;
    }
    file.as_file().sync_all().map_err(storage)?;
    check()?;
    #[cfg(test)]
    rotation_checkpoint("before-intent")?;
    file.persist_noclobber(config.directory.join(ROTATION_FILE))
        .map_err(|error| storage(error.error))?;
    // Publication is the decision. Even if synchronization or roll-forward
    // fails, this request must release its leases and forbid further mutation.
    accepted.set(true);
    #[cfg(test)]
    rotation_checkpoint("intent-published")?;
    sync_store(config)?;
    #[cfg(test)]
    rotation_checkpoint("intent-synced")?;
    Ok(())
}
fn apply_rotation(
    config: &Config,
    rotation: &Rotation<'_>,
    old_locked: bool,
    check: &impl Fn() -> NativeResult<()>,
) -> NativeResult<()> {
    let new = paths(config, rotation.new).1;
    if exists(&new)? {
        // A reservation never has data. Preserve an already published record,
        // including later updates/revocation if an old journal reappears.
        validate_published(config, &new, check)?;
    } else {
        atomic_record(
            config,
            rotation.new,
            rotation.expires,
            rotation.bytes,
            check,
        )?;
    }
    #[cfg(test)]
    rotation_checkpoint("new-published")?;
    if old_locked {
        atomic_record(config, rotation.old, 0, br#"{"Map":[]}"#, check)?;
    }
    #[cfg(test)]
    rotation_checkpoint("old-revoked")?;
    sync_store(config)?;
    #[cfg(test)]
    rotation_checkpoint("records-synced")?;
    check()?;
    let intent = config.directory.join(ROTATION_FILE);
    check_file(&intent)?;
    fs::remove_file(intent).map_err(storage)?;
    #[cfg(test)]
    rotation_checkpoint("intent-removed")?;
    sync_store(config)?;
    #[cfg(test)]
    rotation_checkpoint("removal-synced")?;
    Ok(())
}
// Returns false only for a live record owner. The caller releases the store lock
// before waiting, so recovery never blocks a request that must finish first.
fn recover_rotation(config: &Config, check: &impl Fn() -> NativeResult<()>) -> NativeResult<bool> {
    let path = config.directory.join(ROTATION_FILE);
    if !exists(&path)? {
        return Ok(true);
    }
    check()?;
    check_file(&path)?;
    let mut file = File::open(path).map_err(storage)?;
    let mut header = [0; ROTATION_HEADER];
    file.read_exact(&mut header).map_err(storage)?;
    if &header[..8] != ROTATION_MAGIC {
        return Err(error("unsupported session rotation intent"));
    }
    let old =
        std::str::from_utf8(&header[8..72]).map_err(|_| error("invalid session rotation IDs"))?;
    let new =
        std::str::from_utf8(&header[72..136]).map_err(|_| error("invalid session rotation IDs"))?;
    if !valid_id(old) || !valid_id(new) || old == new {
        return Err(error("invalid session rotation IDs"));
    }
    let expires = u64::from_be_bytes(header[136..144].try_into().unwrap());
    let len = u64::from_be_bytes(header[144..].try_into().unwrap());
    if len > config.max_bytes as u64 {
        return Err(error("session rotation intent exceeds storage bounds"));
    }
    let bytes = read_payload(&mut file, len as usize, check)?;
    drop(file);
    validate_payload(config, &bytes, check)?;
    let old_path = paths(config, old).0;
    let old_file = if exists(&old_path)? {
        Some(open(&old_path, false)?)
    } else {
        None
    };
    let new_file = open(&paths(config, new).0, false)?;
    for file in old_file.iter().chain(std::iter::once(&new_file)) {
        match file.try_lock_exclusive() {
            Ok(()) => {}
            Err(error) if contended(&error) => return Ok(false),
            Err(error) => return Err(storage(error)),
        }
    }
    // Establish intent durability before writing records, even when replaying
    // an interruption immediately after intent publication.
    sync_store(config)?;
    apply_rotation(
        config,
        &Rotation {
            old,
            new,
            expires,
            bytes: &bytes,
        },
        old_file.is_some(),
        check,
    )?;
    Ok(true)
}

// Caller holds the store lock. Per-record lock attempts are nonblocking, so a
// long-running request never blocks unrelated sessions or deadlocks regeneration.
fn collect(config: &Config, check: &impl Fn() -> NativeResult<()>) -> NativeResult<usize> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(&config.directory).map_err(storage)? {
        check()?;
        if entries.len() > config.max_sessions * 2 + 256 {
            return Err(error("session directory entry limit exceeded"));
        }
        entries.push(entry.map_err(storage)?);
    }
    let time = now()?;
    let mut active = 0;
    for entry in entries {
        check()?;
        let name = entry.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| error("unexpected session directory entry"))?;
        if name == ".store.lock" {
            continue;
        }
        if name.starts_with(".session-tmp-") {
            check_file(&entry.path())?;
            fs::remove_file(entry.path()).map_err(storage)?;
            continue;
        }
        if let Some(id) = name.strip_suffix(".data").filter(|id| valid_id(id)) {
            let (lock_path, _) = paths(config, id);
            if !exists(&lock_path)? && exists(&entry.path())? {
                check_file(&entry.path())?;
                fs::remove_file(entry.path()).map_err(storage)?;
            }
            continue;
        }
        let id = name
            .strip_suffix(".lock")
            .filter(|id| valid_id(id))
            .ok_or_else(|| error("unexpected session directory entry"))?;
        let (lock_path, data_path) = paths(config, id);
        let file = open(&lock_path, false)?;
        match file.try_lock_exclusive() {
            Err(e) if contended(&e) => {
                active += 1;
                continue;
            }
            Err(e) => return Err(storage(e)),
            Ok(()) => {}
        }
        let expired = if exists(&data_path)? {
            expiry(&data_path)? <= time
        } else {
            true
        };
        if expired {
            if exists(&data_path)? {
                fs::remove_file(data_path).map_err(storage)?;
            }
            drop(file);
            fs::remove_file(lock_path).map_err(storage)?;
        } else {
            active += 1;
        }
    }
    Ok(active)
}
struct Lease {
    id: String,
    _file: File,
}
fn create(
    config: &Config,
    credit: usize,
    check: &impl Fn() -> NativeResult<()>,
) -> NativeResult<Lease> {
    let _store = store_lock(config, check)?;
    if collect(config, check)? >= config.max_sessions + credit {
        return Err(error("session store capacity reached"));
    }
    for _ in 0..8 {
        check()?;
        let id = new_id()?;
        let (path, _) = paths(config, &id);
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let file = match options.open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(storage(e)),
        };
        lock(&file, check)?;
        // For rotation, absence of data distinguishes a reservation from a
        // record already published by recovery (even a later revoked record).
        if credit == 0 {
            atomic_record(config, &id, 0, br#"{"Map":[]}"#, check)?;
        }
        return Ok(Lease { id, _file: file });
    }
    Err(error("could not allocate a unique session ID"))
}
fn resume(
    config: &Config,
    id: &str,
    check: &impl Fn() -> NativeResult<()>,
) -> NativeResult<Option<(Lease, Vec<u8>)>> {
    let started = Instant::now();
    loop {
        if started.elapsed() > Duration::from_secs(30) {
            return Err(error("session lock wait exceeded 30 seconds"));
        }
        check()?;
        let store = store_lock(config, check)?;
        let (path, data) = paths(config, id);
        if !exists(&path)? {
            return Ok(None);
        }
        let file = open(&path, false)?;
        match file.try_lock_exclusive() {
            Err(e) if contended(&e) => {
                drop(store);
                std::thread::sleep(Duration::from_millis(5));
                continue;
            }
            Err(e) => return Err(storage(e)),
            Ok(()) => {}
        }
        drop(store);
        if !exists(&data)? || expiry(&data)? <= now()? {
            return Ok(None);
        }
        check_file(&data)?;
        let mut bytes = Vec::new();
        File::open(data)
            .map_err(storage)?
            .take((config.max_bytes as u64) + 9)
            .read_to_end(&mut bytes)
            .map_err(storage)?;
        if bytes.len() < 8 || bytes.len() > config.max_bytes + 8 {
            return Err(error("session record exceeds storage bounds"));
        }
        bytes.drain(..8);
        return Ok(Some((
            Lease {
                id: id.into(),
                _file: file,
            },
            bytes,
        )));
    }
}
#[derive(Serialize, Deserialize)]
enum Key {
    Int(i64),
    String(String),
}
#[derive(Serialize, Deserialize)]
enum Stored {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    Bytes(Vec<u8>),
    List(Vec<Stored>),
    Map(Vec<(Key, Stored)>),
}
fn measure(
    value: &Value,
    depth: usize,
    total: &mut usize,
    limit: usize,
    check: &impl Fn() -> NativeResult<()>,
) -> NativeResult<()> {
    check()?;
    if depth > 32 {
        return Err(error("session values exceed 32 nesting levels"));
    }
    *total = total.saturating_add(std::mem::size_of::<Value>());
    match value {
        Value::String(s) => *total = total.saturating_add(s.len()),
        Value::Bytes(b) => *total = total.saturating_add(b.len()),
        Value::List(values) => {
            for value in values {
                measure(value, depth + 1, total, limit, check)?;
            }
        }
        Value::Map(entries) => {
            for (key, value) in entries {
                *total = total.saturating_add(MapKey::LOGICAL_BYTES);
                if let MapKey::String(s) = key {
                    *total = total.saturating_add(s.len());
                }
                measure(value, depth + 1, total, limit, check)?;
            }
        }
        Value::Float(f) if !f.is_finite() => return Err(error("session floats must be finite")),
        Value::NativeObject(_) | Value::Callable(_) => {
            return Err(error("sessions cannot store native resources or callables"));
        }
        _ => {}
    }
    if *total > limit {
        return Err(error("session value byte limit exceeded"));
    }
    Ok(())
}
fn stored(value: &Value) -> Stored {
    match value {
        Value::Null => Stored::Null,
        Value::Bool(v) => Stored::Bool(*v),
        Value::Int(v) => Stored::Int(*v),
        Value::Float(v) => Stored::Float(*v),
        Value::String(v) => Stored::String(v.clone()),
        Value::Bytes(v) => Stored::Bytes(v.to_vec()),
        Value::List(v) => Stored::List(v.iter().map(stored).collect()),
        Value::Map(v) => Stored::Map(
            v.iter()
                .map(|(k, v)| {
                    (
                        match k {
                            MapKey::Int(i) => Key::Int(*i),
                            MapKey::String(s) => Key::String(s.to_string()),
                        },
                        stored(v),
                    )
                })
                .collect(),
        ),
        _ => unreachable!(),
    }
}
fn value(stored: Stored) -> Value {
    match stored {
        Stored::Null => Value::Null,
        Stored::Bool(v) => Value::Bool(v),
        Stored::Int(v) => Value::Int(v),
        Stored::Float(v) => Value::Float(v),
        Stored::String(v) => Value::String(v),
        Stored::Bytes(v) => Value::Bytes(v.into()),
        Stored::List(v) => Value::List(v.into_iter().map(value).collect()),
        Stored::Map(v) => Value::Map(
            v.into_iter()
                .map(|(k, v)| {
                    (
                        match k {
                            Key::Int(i) => MapKey::Int(i),
                            Key::String(s) => MapKey::String(s.into()),
                        },
                        value(v),
                    )
                })
                .collect(),
        ),
    }
}
struct Buffer {
    bytes: Vec<u8>,
    limit: usize,
}
impl Write for Buffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.limit.saturating_sub(self.bytes.len()) {
            return Err(io::Error::other("session encoded byte limit exceeded"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn encode(data: &Value, config: &Config, context: &RuntimeContext<'_>) -> NativeResult<Vec<u8>> {
    measure(data, 0, &mut 0, config.max_bytes, &|| {
        context.check_cancelled()
    })?;
    let mut output = Buffer {
        bytes: vec![],
        limit: config.max_bytes,
    };
    serde_json::to_writer(&mut output, &stored(data))
        .map_err(|_| error("session encoded byte limit exceeded"))?;
    Ok(output.bytes)
}
struct State {
    config: Config,
    cookie: Option<String>,
    leases: Vec<Lease>,
    data: Value,
    encoded: Vec<u8>,
    started: bool,
    destroyed: bool,
    closed: bool,
    rotation_failed: bool,
    response: Rc<RefCell<Response>>,
    cancellation: Option<Arc<AtomicBool>>,
}
impl State {
    fn active(&self) -> NativeResult<()> {
        if !self.started || self.destroyed || self.closed {
            Err(error("session must be started, open, and not destroyed"))
        } else {
            Ok(())
        }
    }
    fn start(&mut self, context: &RuntimeContext<'_>) -> NativeResult<()> {
        if self.response.borrow().headers_committed() {
            return Err(error("session cannot start after response headers commit"));
        }
        if self.destroyed || self.closed {
            return Err(error(
                "a closed or destroyed session cannot restart in the same request",
            ));
        }
        if self.started {
            return Ok(());
        }
        let resumed = if let Some(id) = &self.cookie {
            resume(&self.config, id, &|| context.check_cancelled())?
        } else {
            None
        };
        let (lease, encoded) = if let Some(record) = resumed {
            record
        } else {
            (
                create(&self.config, 0, &|| context.check_cancelled())?,
                br#"{"Map":[]}"#.to_vec(),
            )
        };
        let data =
            value(serde_json::from_slice(&encoded).map_err(|_| error("invalid session record"))?);
        if !matches!(data, Value::Map(_)) {
            return Err(error("session record must contain a map"));
        }
        measure(&data, 0, &mut 0, self.config.max_bytes, &|| {
            context.check_cancelled()
        })?;
        cookies::managed_session_cookie(
            &mut self.response.borrow_mut(),
            &lease.id,
            self.config.secure,
            self.config.ttl.as_secs(),
            false,
        )?;
        self.data = data;
        self.encoded = encoded;
        self.leases.push(lease);
        self.started = true;
        self.cancellation = context.cancellation.clone();
        Ok(())
    }
}
/// Keeps the record lease alive until the request finishes. Dropping without
/// finish discards mutations; the OS releases file locks even after worker death.
#[derive(Clone)]
pub struct Session(Rc<SessionLifetime>);
struct SessionLifetime {
    state: Rc<RefCell<State>>,
}
impl Drop for SessionLifetime {
    fn drop(&mut self) {
        let mut state = self.state.borrow_mut();
        state.closed = true;
        state.leases.clear();
        state.data = Value::Null;
        state.encoded.clear();
    }
}
impl Session {
    /// Save an active session and forbid opening/restarting sessions after transmission.
    pub fn seal(&self) -> NativeResult<()> {
        self.finish()?;
        self.0.state.borrow_mut().closed = true;
        Ok(())
    }
    pub fn finish(&self) -> NativeResult<()> {
        finish(&self.0.state)
    }
}
fn finish(state: &Rc<RefCell<State>>) -> NativeResult<()> {
    let mut state = state.borrow_mut();
    if state.rotation_failed {
        return Err(error("session rotation completion previously failed"));
    }
    if !state.started || state.closed {
        return Ok(());
    }
    let check = || {
        if state
            .cancellation
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            Err(NativeError::new("Interrupted", "execution interrupted"))
        } else {
            Ok(())
        }
    };
    let _store = store_lock(&state.config, &check)?;
    // Validate final cookie/header space before changing persistent state.
    let current = state.leases.last().unwrap();
    let mut response = state.response.borrow().clone();
    cookies::managed_session_cookie(
        &mut response,
        &current.id,
        state.config.secure,
        state.config.ttl.as_secs(),
        state.destroyed,
    )?;
    let expires = if state.destroyed {
        0
    } else {
        now()?.saturating_add(state.config.ttl.as_millis() as u64)
    };
    let bytes = if state.destroyed {
        br#"{"Map":[]}"#.as_slice()
    } else {
        &state.encoded
    };
    if state.leases.len() > 1 {
        let rotation = Rotation {
            old: &state.leases[0].id,
            new: &current.id,
            expires,
            bytes,
        };
        let accepted = Cell::new(false);
        let result = publish_rotation(&state.config, &rotation, &accepted, &check)
            .and_then(|()| apply_rotation(&state.config, &rotation, true, &check));
        if accepted.get() {
            state.closed = true;
            state.rotation_failed = result.is_err();
            state.leases.clear();
        }
        result?;
    } else {
        atomic_record(&state.config, &current.id, expires, bytes, &check)?;
    }
    *state.response.borrow_mut() = response;
    state.closed = true;
    state.leases.clear();
    Ok(())
}
/// Register request-local Session APIs with access only to the host's dedicated store.
pub fn register(
    runtime: &mut Runtime,
    config: Config,
    headers: &[(String, String)],
    response: Rc<RefCell<Response>>,
) -> NativeResult<Session> {
    let mut config = config;
    config.prepare()?;
    // Invalid/ambiguous session cookies are rejected only when start() is used;
    // ordinary endpoints can still handle malformed cookies themselves.
    let cookies = cookies::request_cookies(headers);
    let (cookie, invalid) = match cookies {
        Ok(pairs) => {
            let ids: Vec<_> = pairs
                .into_iter()
                .filter(|(name, _)| name == "SCRIPTA_SESSION")
                .collect();
            if ids.len() > 1 {
                (None, true)
            } else {
                (ids.into_iter().next().map(|(_, value)| value), false)
            }
        }
        Err(_) => (None, true),
    };
    let state = Rc::new(RefCell::new(State {
        config,
        cookie: cookie.filter(|id| valid_id(id)),
        leases: vec![],
        data: Value::map(vec![]),
        encoded: vec![],
        started: false,
        destroyed: false,
        closed: false,
        rotation_failed: false,
        response,
        cancellation: None,
    }));
    for name in [
        "start",
        "id",
        "get",
        "has",
        "set",
        "remove",
        "all",
        "regenerate",
        "destroy",
        "close",
    ] {
        let state = state.clone();
        let owner = Rc::downgrade(&runtime.native_identity());
        let (parameters, returns) = match name {
            "get" => (vec![NativeType::String], NativeType::Any),
            "has" | "remove" => (vec![NativeType::String], NativeType::Bool),
            "set" => (vec![NativeType::String, NativeType::Any], NativeType::Null),
            "id" => (vec![], NativeType::String),
            "all" => (vec![], NativeType::Map),
            _ => (vec![], NativeType::Null),
        };
        let signature = if name == "get" {
            NativeSignature::new(parameters, returns).with_optional(vec![NativeType::Any])
        } else {
            NativeSignature::new(parameters, returns)
        };
        runtime.register(
            format!("Session::{name}"),
            NativeFunction::new(signature, move |context, args| {
                context.check_cancelled()?;
                context.permissions.require("web.session")?;
                if !context
                    .runtime_identity
                    .as_ref()
                    .is_some_and(|id| owner.ptr_eq(&Rc::downgrade(id)))
                {
                    return Err(error("session belongs to another request runtime"));
                }
                let state_ref = state.clone();
                let mut state = state.borrow_mut();
                if name == "start" {
                    if invalid {
                        return Err(error("malformed or duplicate session cookie"));
                    }
                    state.start(context)?;
                    return Ok(Value::Null);
                }
                state.active()?;
                if name == "close" {
                    drop(state);
                    finish(&state_ref)?;
                    return Ok(Value::Null);
                }
                match name {
                    "id" => Ok(Value::String(state.leases.last().unwrap().id.clone())),
                    "all" => Ok(state.data.clone()),
                    "get" | "has" | "remove" | "set" => {
                        let Value::String(key) = &args[0] else {
                            unreachable!()
                        };
                        let Value::Map(entries) = &state.data else {
                            unreachable!()
                        };
                        let index = entries
                            .iter()
                            .position(|(k, _)| matches!(k, MapKey::String(text) if text == key));
                        if name == "get" {
                            return Ok(index
                                .map(|i| entries[i].1.clone())
                                .unwrap_or_else(|| args.get(1).cloned().unwrap_or(Value::Null)));
                        }
                        if name == "has" {
                            return Ok(Value::Bool(index.is_some()));
                        }
                        if name == "set" {
                            measure(&args[1], 0, &mut 0, state.config.max_bytes, &|| {
                                context.check_cancelled()
                            })?;
                        }
                        let mut candidate = entries.clone();
                        if name == "remove" {
                            if let Some(index) = index {
                                candidate.remove(index);
                            }
                        } else if let Some(index) = index {
                            candidate[index].1 = args[1].clone();
                        } else {
                            candidate.push((MapKey::String(key.as_str().into()), args[1].clone()));
                        }
                        let candidate = Value::Map(candidate);
                        let encoded = encode(&candidate, &state.config, context)?;
                        state.data = candidate;
                        state.encoded = encoded;
                        Ok(if name == "remove" {
                            Value::Bool(index.is_some())
                        } else {
                            Value::Null
                        })
                    }
                    "regenerate" => {
                        if state.leases.len() > 1 {
                            return Err(error("session ID can regenerate only once per request"));
                        }
                        let lease = create(&state.config, 1, &|| context.check_cancelled())?;
                        cookies::managed_session_cookie(
                            &mut state.response.borrow_mut(),
                            &lease.id,
                            state.config.secure,
                            state.config.ttl.as_secs(),
                            false,
                        )?;
                        state.leases.push(lease);
                        Ok(Value::Null)
                    }
                    "destroy" => {
                        cookies::managed_session_cookie(
                            &mut state.response.borrow_mut(),
                            "",
                            state.config.secure,
                            state.config.ttl.as_secs(),
                            true,
                        )?;
                        state.destroyed = true;
                        Ok(Value::Null)
                    }
                    _ => unreachable!(),
                }
            }),
        )?;
    }
    Ok(Session(Rc::new(SessionLifetime { state })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        cell::Cell,
        process::{Child, Command, Stdio},
    };

    const ID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    const CHUNK: usize = 64 * 1024;

    #[test]
    fn failed_decided_rotation_closes_the_request_and_releases_its_leases() {
        for cancelled in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let config = config(directory.path());
            let mut options = scr_runtime::RuntimeOptions::default();
            options
                .context
                .permissions
                .allowed
                .insert("web.session".into());
            let mut runtime = Runtime::with_options(options);
            crate::register(&mut runtime).unwrap();
            let response = super::super::register(
                &mut runtime,
                super::super::Request {
                    method: "GET".into(),
                    path: "/".into(),
                    query_string: String::new(),
                    headers: vec![],
                    body: vec![],
                    request_id: None,
                    connection: Default::default(),
                },
                32768,
            )
            .unwrap();
            let session = register(&mut runtime, config.clone(), &[], response).unwrap();
            runtime.execute_source(
                "Session::start();$old=Session::id();Session::regenerate();$new=Session::id();Session::set(\"key\",\"after\");$result=42;",
                &mut Vec::new(),
            ).unwrap();
            let id = |name| match runtime.get_global(name).unwrap() {
                Value::String(id) => id.clone(),
                _ => panic!("expected ID"),
            };
            let old = id("old");
            let new = id("new");
            let _reset = RotationReset;
            ROTATION_FAULT.with(|slot| {
                *slot.borrow_mut() = Some(Box::new(move |step| {
                    if step == "new-published" {
                        Err(NativeError::new(
                            if cancelled {
                                "Interrupted"
                            } else {
                                "SessionError"
                            },
                            "injected failure",
                        ))
                    } else {
                        Ok(())
                    }
                }))
            });
            let failure = runtime
                .execute_source("$result=Session::close();", &mut Vec::new())
                .unwrap_err();
            assert!(failure.message.contains("injected failure"));
            assert_eq!(runtime.get_global("result"), Some(&Value::Int(42)));
            ROTATION_FAULT.with(|slot| slot.borrow_mut().take());
            assert!(
                runtime
                    .execute_source("Session::set(\"key\",\"retry\");", &mut Vec::new())
                    .is_err()
            );
            assert!(
                session
                    .finish()
                    .unwrap_err()
                    .to_string()
                    .contains("previously failed")
            );
            assert!(session.0.state.borrow().leases.is_empty());
            for id in [&old, &new] {
                let file = open(&paths(&config, id).0, false).unwrap();
                let started = Instant::now();
                // Concurrent process fixtures can inherit an open flock until
                // exec closes the descriptor, after the parent has dropped it.
                lock(&file, &|| {
                    assert!(
                        started.elapsed() < Duration::from_secs(2),
                        "lease stayed locked after failed close"
                    );
                    Ok(())
                })
                .unwrap();
            }
            // Recovery works even while the failed host guard is retained.
            let _store = store_lock(&config, &|| Ok(())).unwrap();
            assert_eq!(
                fs::read(paths(&config, &old).1).unwrap(),
                record(0, br#"{"Map":[]}"#)
            );
            let bytes = fs::read(paths(&config, &new).1).unwrap();
            assert_eq!(&bytes[8..], encoded("after"));
            assert!(!config.directory.join(ROTATION_FILE).exists());
        }
    }

    fn config(directory: &Path) -> Config {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(directory, fs::Permissions::from_mode(0o700)).unwrap();
        }
        let mut config = Config::new(directory.into());
        config.max_bytes = 1024 * 1024;
        config.prepare().unwrap();
        config
    }
    fn payload() -> Vec<u8> {
        serde_json::to_vec(&Stored::Map(vec![(
            Key::String("key".into()),
            Stored::String("n".repeat(2 * CHUNK + 17)),
        )]))
        .unwrap()
    }
    fn no_staging(config: &Config) {
        assert!(fs::read_dir(&config.directory).unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".session-tmp-")
        }));
    }
    fn record(expires: u64, bytes: &[u8]) -> Vec<u8> {
        [expires.to_be_bytes().as_slice(), bytes].concat()
    }

    #[test]
    fn cancelled_record_staging_preserves_old_bytes_and_removes_every_partial_file() {
        let bytes = payload();
        let checkpoints = Cell::new(0);
        let directory = tempfile::tempdir().unwrap();
        let config = config(directory.path());
        atomic_record(&config, ID, 200, &bytes, &|| {
            checkpoints.set(checkpoints.get() + 1);
            Ok(())
        })
        .unwrap();
        assert_eq!(
            checkpoints.get(),
            6,
            "include prefix, partial payloads and prepublication"
        );
        for existing in [false, true] {
            for fail_at in 1..=checkpoints.get() {
                let directory = tempfile::tempdir().unwrap();
                let config = self::config(directory.path());
                let (_, path) = paths(&config, ID);
                if existing {
                    atomic_record(&config, ID, 100, br#"{"Map":[]}"#, &|| Ok(())).unwrap();
                }
                let original = fs::read(&path).ok();
                let calls = Cell::new(0);
                let error = atomic_record(&config, ID, 200, &bytes, &|| {
                    calls.set(calls.get() + 1);
                    if calls.get() == fail_at {
                        Err(NativeError::new(
                            "Interrupted",
                            "injected record interruption",
                        ))
                    } else {
                        Ok(())
                    }
                })
                .unwrap_err();
                assert_eq!(error.kind, "Interrupted");
                assert_eq!(fs::read(&path).ok(), original, "checkpoint {fail_at}");
                no_staging(&config);
                atomic_record(&config, ID, 200, &bytes, &|| Ok(())).unwrap();
                assert_eq!(fs::read(&path).unwrap(), record(200, &bytes));
                no_staging(&config);
            }
        }
    }

    #[test]
    fn staging_and_publication_errors_preserve_record_and_permissions() {
        for during_write in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let config = config(directory.path());
            atomic_record(&config, ID, 100, br#"{"Map":[]}"#, &|| Ok(())).unwrap();
            let (_, path) = paths(&config, ID);
            let original = fs::read(&path).unwrap();
            let permissions = fs::metadata(&path).unwrap().permissions();
            let result = replace_record(
                &config,
                ID,
                &|| Ok(()),
                |file| {
                    file.write_all(b"partial record").map_err(storage)?;
                    if during_write {
                        Err(storage(io::Error::other("injected write error")))
                    } else {
                        Ok(())
                    }
                },
                |file, _| {
                    // An actual failed rename retains the staged file for RAII removal.
                    file.persist(config.directory.join("missing/record"))
                        .map(|_| ())
                        .map_err(|e| storage(e.error))
                },
            );
            assert_eq!(result.unwrap_err().kind, "SessionError");
            assert_eq!(fs::read(&path).unwrap(), original);
            assert_eq!(fs::metadata(&path).unwrap().permissions(), permissions);
            no_staging(&config);
        }
    }

    #[test]
    fn cancellation_after_publication_does_not_report_a_rolled_back_record() {
        let directory = tempfile::tempdir().unwrap();
        let config = config(directory.path());
        let cancelled = Cell::new(false);
        let result = replace_record(
            &config,
            ID,
            &|| {
                if cancelled.get() {
                    Err(NativeError::new("Interrupted", "execution interrupted"))
                } else {
                    Ok(())
                }
            },
            |file| {
                file.write_all(&record(200, br#"{"Map":[]}"#))
                    .map_err(storage)
            },
            |file, path| {
                file.persist(path).map_err(|e| storage(e.error))?;
                cancelled.set(true);
                Ok(())
            },
        );
        result.unwrap();
        assert!(cancelled.get());
        assert_eq!(
            fs::read(paths(&config, ID).1).unwrap(),
            record(200, br#"{"Map":[]}"#)
        );
        no_staging(&config);
    }

    #[test]
    fn publication_rechecks_readonly_and_symlink_destinations() {
        let directory = tempfile::tempdir().unwrap();
        let config = config(directory.path());
        let (_, path) = paths(&config, ID);
        atomic_record(&config, ID, 100, br#"{"Map":[]}"#, &|| Ok(())).unwrap();
        let before = fs::read(&path).unwrap();
        let permissions = fs::metadata(&path).unwrap().permissions();
        let calls = Cell::new(0);
        let result = atomic_record(&config, ID, 200, &payload(), &|| {
            calls.set(calls.get() + 1);
            if calls.get() == 6 {
                let mut readonly = permissions.clone();
                readonly.set_readonly(true);
                fs::set_permissions(&path, readonly).unwrap();
            }
            Ok(())
        });
        assert!(result.unwrap_err().message.contains("writable"));
        assert_eq!(fs::read(&path).unwrap(), before);
        fs::set_permissions(&path, permissions).unwrap();
        no_staging(&config);
        #[cfg(unix)]
        {
            let saved = config.directory.join("saved");
            let external = tempfile::NamedTempFile::new().unwrap();
            fs::write(external.path(), b"external").unwrap();
            let calls = Cell::new(0);
            let result = atomic_record(&config, ID, 200, &payload(), &|| {
                calls.set(calls.get() + 1);
                if calls.get() == 6 {
                    fs::rename(&path, &saved).unwrap();
                    std::os::unix::fs::symlink(external.path(), &path).unwrap();
                }
                Ok(())
            });
            assert!(result.unwrap_err().message.contains("regular files"));
            assert_eq!(fs::read(&saved).unwrap(), before);
            assert_eq!(fs::read(external.path()).unwrap(), b"external");
            assert!(
                fs::symlink_metadata(&path)
                    .unwrap()
                    .file_type()
                    .is_symlink()
            );
            no_staging(&config);
        }
    }

    struct ChildGuard(Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    fn pause(marker: &Path) -> ! {
        fs::write(marker, b"ready").unwrap();
        loop {
            std::thread::park();
        }
    }

    // The parent invokes just this test in a fresh process; no production hook or
    // environment-dependent behavior is compiled into the session backend.
    #[test]
    fn record_writer_child() {
        let Some(directory) = std::env::var_os("SCRIPTA_RECORD_TEST_DIRECTORY") else {
            return;
        };
        let marker = PathBuf::from(std::env::var_os("SCRIPTA_RECORD_TEST_MARKER").unwrap());
        let stop: usize = std::env::var("SCRIPTA_RECORD_TEST_STOP")
            .unwrap()
            .parse()
            .unwrap();
        let config = config(Path::new(&directory));
        let _store = store_lock(&config, &|| Ok(())).unwrap();
        let (lock_path, _) = paths(&config, ID);
        let lease = open(&lock_path, false).unwrap();
        lock(&lease, &|| Ok(())).unwrap();
        let calls = Cell::new(0);
        atomic_record(&config, ID, u64::MAX, &payload(), &|| {
            calls.set(calls.get() + 1);
            if calls.get() == stop {
                pause(&marker);
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(stop, 7);
        pause(&marker);
    }

    #[test]
    fn killed_writers_leave_complete_records_releasable_locks_and_reclaimable_staging() {
        let _guard = crate::DESCRIPTOR_LIFECYCLE_TEST
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for stop in 1..=7 {
            let directory = tempfile::tempdir().unwrap();
            let config = config(directory.path());
            let control = tempfile::tempdir().unwrap();
            let marker = control.path().join("ready");
            let (lock_path, path) = paths(&config, ID);
            drop(open(&lock_path, true).unwrap());
            let old = br#"{"Map":[]}"#;
            atomic_record(&config, ID, u64::MAX, old, &|| Ok(())).unwrap();
            let mut child = ChildGuard(
                Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "web::session::tests::record_writer_child",
                        "--nocapture",
                    ])
                    .env("SCRIPTA_RECORD_TEST_DIRECTORY", directory.path())
                    .env("SCRIPTA_RECORD_TEST_MARKER", &marker)
                    .env("SCRIPTA_RECORD_TEST_STOP", stop.to_string())
                    .stdout(Stdio::null())
                    .spawn()
                    .unwrap(),
            );
            let started = Instant::now();
            while !marker.exists() {
                assert!(
                    child.0.try_wait().unwrap().is_none(),
                    "writer exited before checkpoint {stop}"
                );
                assert!(
                    started.elapsed() < Duration::from_secs(10),
                    "writer checkpoint {stop} timed out"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            // Sample at a deterministic write boundary, not after an arbitrary delay.
            let new = payload();
            assert_eq!(
                fs::read(&path).unwrap(),
                record(u64::MAX, if stop == 7 { &new } else { old })
            );
            child.0.kill().unwrap();
            child.0.wait().unwrap();
            let store = open(&config.directory.join(".store.lock"), false).unwrap();
            store.try_lock_exclusive().unwrap();
            let lease = open(&lock_path, false).unwrap();
            lease.try_lock_exclusive().unwrap();
            drop(lease);
            drop(store);
            let (_, loaded) = resume(&config, ID, &|| Ok(())).unwrap().unwrap();
            assert_eq!(loaded, if stop == 7 { payload() } else { old.to_vec() });
            let store = store_lock(&config, &|| Ok(())).unwrap();
            assert_eq!(collect(&config, &|| Ok(())).unwrap(), 1);
            no_staging(&config);
            drop(store);
        }
    }

    const NEW_ID: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
    const ROTATION_STEPS: &[&str] = &[
        "intent-header",
        "intent-payload",
        "before-intent",
        "intent-published",
        "intent-synced",
        "new-published",
        "old-revoked",
        "records-synced",
        "intent-removed",
        "removal-synced",
    ];
    struct RotationReset;
    impl Drop for RotationReset {
        fn drop(&mut self) {
            ROTATION_FAULT.with(|slot| slot.borrow_mut().take());
        }
    }
    fn encoded(text: &str) -> Vec<u8> {
        serde_json::to_vec(&Stored::Map(vec![(
            Key::String("key".into()),
            Stored::String(text.into()),
        )]))
        .unwrap()
    }
    fn rotation_fixture(config: &Config) -> (File, File, File) {
        let store = store_lock(config, &|| Ok(())).unwrap();
        let old = open(&paths(config, ID).0, true).unwrap();
        old.try_lock_exclusive().unwrap();
        let new = open(&paths(config, NEW_ID).0, true).unwrap();
        new.try_lock_exclusive().unwrap();
        atomic_record(config, ID, u64::MAX, &encoded("before"), &|| Ok(())).unwrap();
        (store, old, new)
    }
    fn install_intent(config: &Config, bytes: &[u8]) {
        let accepted = Cell::new(false);
        publish_rotation(
            config,
            &Rotation {
                old: ID,
                new: NEW_ID,
                expires: u64::MAX,
                bytes,
            },
            &accepted,
            &|| Ok(()),
        )
        .unwrap();
        assert!(accepted.get());
    }
    fn rewrite_intent(config: &Config, bytes: &[u8]) {
        let mut file = open(&config.directory.join(ROTATION_FILE), true).unwrap();
        file.write_all(bytes).unwrap();
        file.sync_all().unwrap();
    }
    fn assert_rotation(config: &Config, committed: bool, bytes: &[u8]) {
        if committed {
            assert_eq!(expiry(&paths(config, ID).1).unwrap(), 0);
            assert_eq!(
                fs::read(paths(config, NEW_ID).1).unwrap(),
                record(u64::MAX, bytes)
            );
        } else {
            assert_eq!(
                fs::read(paths(config, ID).1).unwrap(),
                record(u64::MAX, &encoded("before"))
            );
            assert!(!paths(config, NEW_ID).1.exists());
        }
        assert!(!config.directory.join(ROTATION_FILE).exists());
    }

    #[test]
    fn rotation_faults_preserve_predecision_state_or_recover_the_complete_commit() {
        let _reset = RotationReset;
        for (index, &step) in ROTATION_STEPS.iter().enumerate() {
            let directory = tempfile::tempdir().unwrap();
            let config = config(directory.path());
            let leases = rotation_fixture(&config);
            let bytes = payload();
            let accepted = Cell::new(false);
            ROTATION_FAULT.with(|slot| {
                *slot.borrow_mut() = Some(Box::new(move |at| {
                    if at == step {
                        Err(error("injected rotation failure"))
                    } else {
                        Ok(())
                    }
                }))
            });
            let rotation = Rotation {
                old: ID,
                new: NEW_ID,
                expires: u64::MAX,
                bytes: &bytes,
            };
            let result = publish_rotation(&config, &rotation, &accepted, &|| Ok(()))
                .and_then(|()| apply_rotation(&config, &rotation, true, &|| Ok(())));
            ROTATION_FAULT.with(|slot| slot.borrow_mut().take());
            assert!(result.unwrap_err().message.contains("injected"));
            assert_eq!(accepted.get(), index >= 3, "{step}");
            drop(leases);
            let store = store_lock(&config, &|| Ok(())).unwrap();
            assert_rotation(&config, index >= 3, &bytes);
            no_staging(&config);
            drop(store);
            let store = store_lock(&config, &|| Ok(())).unwrap();
            assert_rotation(&config, index >= 3, &bytes);
            drop(store);
        }
    }

    #[test]
    fn replay_preserves_later_updates_and_revocation_and_missing_old_leases() {
        for revoked in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let config = config(directory.path());
            let leases = rotation_fixture(&config);
            install_intent(&config, &encoded("rotation"));
            let intent = fs::read(config.directory.join(ROTATION_FILE)).unwrap();
            drop(leases);
            let store = store_lock(&config, &|| Ok(())).unwrap();
            let bytes = if revoked {
                br#"{"Map":[]}"#.to_vec()
            } else {
                encoded("latest")
            };
            let expires = if revoked { 0 } else { u64::MAX };
            atomic_record(&config, NEW_ID, expires, &bytes, &|| Ok(())).unwrap();
            fs::remove_file(paths(&config, ID).1).unwrap();
            fs::remove_file(paths(&config, ID).0).unwrap();
            rewrite_intent(&config, &intent);
            drop(store);
            let store = store_lock(&config, &|| Ok(())).unwrap();
            assert_eq!(
                fs::read(paths(&config, NEW_ID).1).unwrap(),
                record(expires, &bytes)
            );
            assert!(!paths(&config, ID).0.exists());
            assert!(!paths(&config, ID).1.exists());
            assert!(!config.directory.join(ROTATION_FILE).exists());
            drop(store);
        }
    }

    #[test]
    fn malformed_truncated_and_oversized_intents_fail_closed_without_record_writes() {
        let directory = tempfile::tempdir().unwrap();
        let config = config(directory.path());
        let leases = rotation_fixture(&config);
        install_intent(&config, &encoded("after"));
        let path = config.directory.join(ROTATION_FILE);
        let good = fs::read(&path).unwrap();
        drop(leases);
        let original = fs::read(paths(&config, ID).1).unwrap();
        let mut cases: Vec<_> = (0..good.len()).map(|len| good[..len].to_vec()).collect();
        let mut bad = good.clone();
        bad[0] = b'X';
        cases.push(bad);
        let mut bad = good.clone();
        bad[8] = b'/';
        cases.push(bad);
        let mut bad = good.clone();
        bad[72..136].copy_from_slice(ID.as_bytes());
        cases.push(bad);
        let mut bad = good.clone();
        bad[144..152].copy_from_slice(&(config.max_bytes as u64 + 1).to_be_bytes());
        cases.push(bad);
        let mut bad = good.clone();
        bad.push(0);
        cases.push(bad);
        for data in [
            br#"{"Unknown":[]}"#.as_slice(),
            br#"{"List":[]}"#,
            br#"{"Map":[[{"String":"k"},"Null"],[{"String":"k"},"Null"]]}"#,
        ] {
            let mut bad = good[..ROTATION_HEADER].to_vec();
            bad[144..152].copy_from_slice(&(data.len() as u64).to_be_bytes());
            bad.extend_from_slice(data);
            cases.push(bad);
        }
        for bad in cases {
            fs::write(&path, &bad).unwrap();
            let error = store_lock(&config, &|| Ok(())).unwrap_err();
            assert_eq!(error.kind, "SessionError");
            assert_eq!(fs::read(&path).unwrap(), bad);
            assert_eq!(fs::read(paths(&config, ID).1).unwrap(), original);
            assert!(!paths(&config, NEW_ID).1.exists());
        }
        fs::write(&path, &good).unwrap();
        drop(store_lock(&config, &|| Ok(())).unwrap());
        assert_rotation(&config, true, &encoded("after"));
    }

    #[test]
    fn intent_byte_limits_are_exact_and_failed_admission_preserves_the_old_record() {
        let bytes = encoded(&"\n".repeat(200));
        for over in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let mut config = config(directory.path());
            config.max_bytes = bytes.len();
            let leases = rotation_fixture(&config);
            let accepted = Cell::new(false);
            let mut candidate = bytes.clone();
            if over {
                candidate.push(b' ');
            }
            let result = publish_rotation(
                &config,
                &Rotation {
                    old: ID,
                    new: NEW_ID,
                    expires: u64::MAX,
                    bytes: &candidate,
                },
                &accepted,
                &|| Ok(()),
            );
            assert_eq!(result.is_err(), over);
            assert_eq!(accepted.get(), !over);
            drop(leases);
            drop(store_lock(&config, &|| Ok(())).unwrap());
            assert_rotation(&config, !over, &bytes);
        }
    }

    #[test]
    fn recovery_waits_without_holding_store_lock_and_is_cancellable() {
        let directory = tempfile::tempdir().unwrap();
        let config = config(directory.path());
        let (store, old, new) = rotation_fixture(&config);
        install_intent(&config, &encoded("after"));
        drop(store);
        let cancellation = Arc::new(AtomicBool::new(false));
        let signal = cancellation.clone();
        let other = config.clone();
        let (ready, wait) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            ready.send(()).unwrap();
            store_lock(&other, &|| {
                if signal.load(Ordering::Acquire) {
                    Err(NativeError::new("Interrupted", "execution interrupted"))
                } else {
                    Ok(())
                }
            })
            .unwrap_err()
        });
        wait.recv_timeout(Duration::from_secs(2)).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        let file = open(&config.directory.join(".store.lock"), false).unwrap();
        let started = Instant::now();
        loop {
            match file.try_lock_exclusive() {
                Ok(()) => break,
                Err(e) if contended(&e) => {
                    assert!(
                        started.elapsed() < Duration::from_secs(1),
                        "recovery blocked a lease owner from finishing"
                    );
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(e) => panic!("store lock failed: {e}"),
            }
        }
        cancellation.store(true, Ordering::Release);
        assert_eq!(worker.join().unwrap().kind, "Interrupted");
        assert!(!paths(&config, NEW_ID).1.exists());
        drop(file);
        drop(old);
        drop(new);
        drop(store_lock(&config, &|| Ok(())).unwrap());
        assert_rotation(&config, true, &encoded("after"));
    }

    #[test]
    fn recovery_preserves_readonly_and_symlink_targets_and_keeps_the_intent() {
        let directory = tempfile::tempdir().unwrap();
        let config = config(directory.path());
        let leases = rotation_fixture(&config);
        install_intent(&config, &encoded("after"));
        drop(leases);
        let old = paths(&config, ID).1;
        let before = fs::read(&old).unwrap();
        let permissions = fs::metadata(&old).unwrap().permissions();
        let mut readonly = permissions.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&old, readonly).unwrap();
        assert!(
            store_lock(&config, &|| Ok(()))
                .unwrap_err()
                .message
                .contains("writable")
        );
        assert_eq!(fs::read(&old).unwrap(), before);
        assert!(config.directory.join(ROTATION_FILE).exists());
        fs::set_permissions(&old, permissions).unwrap();
        #[cfg(unix)]
        {
            let external = tempfile::NamedTempFile::new().unwrap();
            fs::write(external.path(), b"external").unwrap();
            let new = paths(&config, NEW_ID).1;
            fs::remove_file(&new).unwrap();
            std::os::unix::fs::symlink(external.path(), &new).unwrap();
            assert!(
                store_lock(&config, &|| Ok(()))
                    .unwrap_err()
                    .message
                    .contains("regular files")
            );
            assert_eq!(fs::read(external.path()).unwrap(), b"external");
            assert_eq!(fs::read(&old).unwrap(), before);
            assert!(config.directory.join(ROTATION_FILE).exists());
            fs::remove_file(new).unwrap();
        }
        drop(store_lock(&config, &|| Ok(())).unwrap());
        assert_rotation(&config, true, &encoded("after"));
    }

    #[test]
    fn rotation_writer_child() {
        let Some(directory) = std::env::var_os("SCRIPTA_ROTATION_TEST_DIRECTORY") else {
            return;
        };
        let config = config(Path::new(&directory));
        let marker = PathBuf::from(std::env::var_os("SCRIPTA_ROTATION_TEST_MARKER").unwrap());
        let step = std::env::var("SCRIPTA_ROTATION_TEST_STEP").unwrap();
        ROTATION_FAULT.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move |at| {
                if at == step {
                    pause(&marker);
                }
                Ok(())
            }))
        });
        let _store = store_lock(&config, &|| Ok(())).unwrap();
        assert_eq!(
            std::env::var("SCRIPTA_ROTATION_TEST_MODE").unwrap(),
            "commit",
            "recovery did not reach its checkpoint"
        );
        let old = open(&paths(&config, ID).0, false).unwrap();
        old.try_lock_exclusive().unwrap();
        let new = open(&paths(&config, NEW_ID).0, false).unwrap();
        new.try_lock_exclusive().unwrap();
        let accepted = Cell::new(false);
        let bytes = payload();
        let rotation = Rotation {
            old: ID,
            new: NEW_ID,
            expires: u64::MAX,
            bytes: &bytes,
        };
        publish_rotation(&config, &rotation, &accepted, &|| Ok(())).unwrap();
        apply_rotation(&config, &rotation, true, &|| Ok(())).unwrap();
        panic!("writer did not reach its checkpoint");
    }

    #[test]
    fn killed_rotation_and_recovery_writers_never_admit_a_partial_rotation() {
        let _guard = crate::DESCRIPTOR_LIFECYCLE_TEST
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        for recovering in [false, true] {
            for (index, &step) in ROTATION_STEPS.iter().enumerate() {
                if recovering && index < 5 {
                    continue;
                }
                let directory = tempfile::tempdir().unwrap();
                let config = config(directory.path());
                let leases = rotation_fixture(&config);
                let bytes = payload();
                if recovering {
                    install_intent(&config, &bytes);
                }
                drop(leases);
                let control = tempfile::tempdir().unwrap();
                let marker = control.path().join("ready");
                let mut child = ChildGuard(
                    Command::new(std::env::current_exe().unwrap())
                        .args([
                            "--exact",
                            "web::session::tests::rotation_writer_child",
                            "--nocapture",
                        ])
                        .env("SCRIPTA_ROTATION_TEST_DIRECTORY", directory.path())
                        .env("SCRIPTA_ROTATION_TEST_MARKER", &marker)
                        .env("SCRIPTA_ROTATION_TEST_STEP", step)
                        .env(
                            "SCRIPTA_ROTATION_TEST_MODE",
                            if recovering { "recover" } else { "commit" },
                        )
                        .stdout(Stdio::null())
                        .spawn()
                        .unwrap(),
                );
                let started = Instant::now();
                while !marker.exists() {
                    assert!(
                        child.0.try_wait().unwrap().is_none(),
                        "child exited before {step}"
                    );
                    assert!(
                        started.elapsed() < Duration::from_secs(10),
                        "child checkpoint {step} timed out"
                    );
                    std::thread::sleep(Duration::from_millis(5));
                }
                child.0.kill().unwrap();
                child.0.wait().unwrap();
                let store = store_lock(&config, &|| Ok(())).unwrap();
                assert_rotation(&config, recovering || index >= 3, &bytes);
                for id in [ID, NEW_ID] {
                    let file = open(&paths(&config, id).0, false).unwrap();
                    file.try_lock_exclusive().unwrap();
                }
                assert_eq!(collect(&config, &|| Ok(())).unwrap(), 1);
                no_staging(&config);
                drop(store);
            }
        }
    }
}
