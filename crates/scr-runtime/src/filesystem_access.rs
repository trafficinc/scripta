//! Host-prepared directory handles for scoped regular-file I/O.
//! Unsupported platforms/operations fail closed; this is not an ambient path opener.
use crate::{NativeError, NativeResult, PermissionConfig};
#[cfg(unix)]
use scr_permissions::{Operation, PathResource, SecurityMode};
use scr_permissions::{Permission, PermissionManager, Resource, Scope};
#[cfg(unix)]
use std::sync::{Arc, RwLock};
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};

fn denied() -> NativeError {
    NativeError::new(
        "PermissionError",
        "scoped filesystem operation is unavailable or denied",
    )
}
fn io_error(error: impl Into<io::Error>) -> NativeError {
    let error = error.into();
    let kind = match error.kind() {
        io::ErrorKind::NotFound => "FileNotFoundError",
        io::ErrorKind::AlreadyExists => "AlreadyExistsError",
        io::ErrorKind::PermissionDenied => "PermissionError",
        _ => "FilesystemError",
    };
    NativeError::new(kind, error.to_string())
}
#[cfg(unix)]
#[derive(Debug)]
struct Anchor {
    path: PathBuf,
    directory: File,
}
/// Prepared at trusted host setup; clones/forks retain the opened directory identities.
#[derive(Clone, Debug, Default)]
pub(crate) struct FileAuthority {
    #[cfg(unix)]
    anchors: Arc<RwLock<Vec<Arc<Anchor>>>>,
    unavailable: bool,
}
impl FileAuthority {
    pub fn prepare(manager: &PermissionManager) -> Self {
        #[cfg(unix)]
        {
            match Self::prepare_unix(manager) {
                Ok(anchors) => Self {
                    anchors: Arc::new(RwLock::new(anchors.into_iter().map(Arc::new).collect())),
                    unavailable: false,
                },
                Err(_) => Self {
                    anchors: Arc::new(RwLock::new(Vec::new())),
                    unavailable: true,
                },
            }
        }
        #[cfg(not(unix))]
        {
            let _ = manager;
            Self::default()
        }
    }
    pub(crate) fn acquire_rule(&self, rule: &scr_permissions::Rule) -> NativeResult<()> {
        #[cfg(unix)]
        {
            if self.unavailable {
                return Err(denied());
            }
            let mut path = match rule.scope() {
                Scope::All => PathBuf::from("/"),
                Scope::Tree(path) => path.as_path().to_owned(),
                Scope::Exact(Resource::Path(path)) => {
                    path.as_path().parent().ok_or_else(denied)?.to_owned()
                }
                _ => return Ok(()),
            };
            {
                let anchors = self.anchors.read().map_err(|_| denied())?;
                if anchors.iter().any(|anchor| path.starts_with(&anchor.path)) {
                    return Ok(());
                }
            }
            let directory = loop {
                match directory(&path) {
                    Ok(directory) => break directory,
                    Err(error) if error.kind() == io::ErrorKind::NotFound && path.pop() => {}
                    Err(error) => return Err(io_error(error)),
                }
            };
            let mut anchors = self.anchors.write().map_err(|_| denied())?;
            if !anchors.iter().any(|anchor| path.starts_with(&anchor.path)) {
                if anchors.len() >= 4096 {
                    return Err(NativeError::new(
                        "ResourceLimitError",
                        "filesystem anchor limit exceeded",
                    ));
                }
                anchors.push(Arc::new(Anchor { path, directory }));
                anchors.sort_by_key(|anchor| std::cmp::Reverse(anchor.path.components().count()));
            }
            Ok(())
        }
        #[cfg(not(unix))]
        {
            let _ = rule;
            Ok(())
        }
    }
    #[cfg(unix)]
    fn prepare_unix(manager: &PermissionManager) -> NativeResult<Vec<Anchor>> {
        let snapshot = manager.snapshot()?;
        let mut paths = std::collections::BTreeSet::new();
        for rule in snapshot
            .startup_grants
            .iter()
            .chain(&snapshot.execution_grants)
            .chain(snapshot.host_ceiling.grants())
        {
            if !matches!(rule.permission(), Permission::Read | Permission::Write) {
                continue;
            }
            let path = match rule.scope() {
                Scope::Tree(path) => path.as_path(),
                Scope::Exact(Resource::Path(path)) => path.as_path().parent().ok_or_else(denied)?,
                Scope::All
                    if !manager
                        .authorize(Operation::category(rule.permission()))
                        .is_allowed() =>
                {
                    Path::new("/")
                }
                _ => continue,
            };
            paths.insert(path.to_owned());
        }
        if snapshot.startup_mode == SecurityMode::Unrestricted
            && [Permission::Read, Permission::Write]
                .iter()
                .any(|p| !manager.authorize(Operation::category(*p)).is_allowed())
        {
            paths.insert(PathBuf::from("/"));
        }
        let mut anchors = Vec::new();
        for mut path in paths {
            loop {
                match directory(&path) {
                    Ok(directory) => {
                        anchors.push(Anchor { path, directory });
                        break;
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound && path.pop() => {}
                    Err(error) => return Err(io_error(error)),
                }
            }
        }
        anchors.sort_by_key(|a| std::cmp::Reverse(a.path.components().count()));
        Ok(anchors)
    }
}

/// Host-owned directory identity used to reject substituted startup roots in workers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilesystemRootIdentity {
    pub path: PathBuf,
    pub device: u64,
    pub inode: u64,
}
impl PermissionConfig {
    /// Trusted host control transport: prepare/export the one anchor needed by a
    /// grant, never file contents. This does not itself grant policy authority.
    pub fn prepare_permission_roots(
        &self,
        rule: &scr_permissions::Rule,
    ) -> NativeResult<Vec<FilesystemRootIdentity>> {
        if !matches!(rule.permission(), Permission::Read | Permission::Write) {
            return Ok(Vec::new());
        }
        self.file_authority.acquire_rule(rule)?;
        let path = match rule.scope() {
            Scope::All => Path::new("/"),
            Scope::Tree(path) => path.as_path(),
            Scope::Exact(Resource::Path(path)) => path.as_path().parent().ok_or_else(denied)?,
            _ => return Err(denied()),
        };
        let mut roots = self.filesystem_roots()?;
        roots.retain(|root| path.starts_with(&root.path));
        roots.sort_by_key(|root| std::cmp::Reverse(root.path.components().count()));
        roots.truncate(1);
        Ok(roots)
    }
    /// Import a parent-approved pinned identity. Existing identities are never
    /// replaced; descend from an existing ancestor before considering ambient roots.
    pub fn install_permission_roots(&self, roots: &[FilesystemRootIdentity]) -> NativeResult<()> {
        if roots.len() > 1 {
            return Err(denied());
        }
        #[cfg(unix)]
        for root in roots {
            use std::os::unix::fs::MetadataExt;
            PathResource::new(&root.path).map_err(|_| denied())?;
            let existing = self
                .file_authority
                .anchors
                .read()
                .map_err(|_| denied())?
                .iter()
                .find(|anchor| root.path.starts_with(&anchor.path))
                .cloned();
            let file = if let Some(anchor) = existing {
                descend(
                    &anchor.directory,
                    root.path.strip_prefix(&anchor.path).map_err(|_| denied())?,
                )
                .map_err(io_error)?
            } else {
                directory(&root.path).map_err(io_error)?
            };
            let metadata = file.metadata().map_err(io_error)?;
            if metadata.dev() != root.device || metadata.ino() != root.inode {
                return Err(denied());
            }
            let mut anchors = self.file_authority.anchors.write().map_err(|_| denied())?;
            if let Some(anchor) = anchors.iter().find(|anchor| anchor.path == root.path) {
                let metadata = anchor.directory.metadata().map_err(io_error)?;
                if metadata.dev() != root.device || metadata.ino() != root.inode {
                    return Err(denied());
                }
            } else {
                if anchors.len() >= 4096 {
                    return Err(NativeError::new(
                        "ResourceLimitError",
                        "filesystem anchor limit exceeded",
                    ));
                }
                anchors.push(Arc::new(Anchor {
                    path: root.path.clone(),
                    directory: file,
                }));
                anchors.sort_by_key(|anchor| std::cmp::Reverse(anchor.path.components().count()));
            }
        }
        #[cfg(not(unix))]
        if !roots.is_empty() {
            return Err(denied());
        }
        Ok(())
    }
    pub fn filesystem_roots(&self) -> NativeResult<Vec<FilesystemRootIdentity>> {
        if self.file_authority.unavailable {
            return Err(denied());
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            self.file_authority
                .anchors
                .read()
                .map_err(|_| denied())?
                .iter()
                .map(|anchor| {
                    let metadata = anchor.directory.metadata().map_err(io_error)?;
                    Ok(FilesystemRootIdentity {
                        path: anchor.path.clone(),
                        device: metadata.dev(),
                        inode: metadata.ino(),
                    })
                })
                .collect()
        }
        #[cfg(not(unix))]
        {
            Ok(Vec::new())
        }
    }
}

/// A checked regular-file descriptor. Every read/write/metadata call rechecks the
/// execution's current authority, including buffered consumers on later invocations.
/// Dropping it releases the descriptor without requiring authority.
#[derive(Debug)]
pub struct AuthorizedFile {
    file: File,
    permissions: PermissionConfig,
    resource: Resource,
    writing: bool,
}
impl AuthorizedFile {
    pub fn check(&self) -> NativeResult<()> {
        self.permissions.require_filesystem_resource(
            if self.writing {
                "filesystem.write"
            } else {
                "filesystem.read"
            },
            &self.resource,
        )
    }
    pub fn metadata(&self) -> NativeResult<std::fs::Metadata> {
        self.check()?;
        self.file.metadata().map_err(io_error)
    }
    pub fn resource(&self) -> &Resource {
        &self.resource
    }
}
impl Read for AuthorizedFile {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.permissions
            .require_filesystem_resource("filesystem.read", &self.resource)
            .map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, e))?;
        let len = bytes.len().min(64 * 1024);
        self.file.read(&mut bytes[..len])
    }
}
impl Write for AuthorizedFile {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.permissions
            .require_filesystem_resource("filesystem.write", &self.resource)
            .map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, e))?;
        self.file.write(&bytes[..bytes.len().min(64 * 1024)])
    }
    fn flush(&mut self) -> io::Result<()> {
        self.check()
            .map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, e))?;
        self.file.flush()
    }
}
impl Seek for AuthorizedFile {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.check()
            .map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, e))?;
        self.file.seek(position)
    }
}
impl PermissionConfig {
    /// Native path adapters conservatively deny ASCII case aliases. Unicode name
    /// equivalence is not proved: scoped denies with non-ASCII paths fail closed.
    /// This adds denials only; it never broadens case-sensitive descriptor grants.
    pub fn require_filesystem_resource(
        &self,
        capability: &str,
        resource: &Resource,
    ) -> NativeResult<()> {
        if !matches!(resource, Resource::Path(_)) {
            return Err(denied());
        }
        let permission = match capability {
            "filesystem.read" => Permission::Read,
            "filesystem.write" => Permission::Write,
            _ => return Err(denied()),
        };
        self.check_filesystem_aliases(permission, resource)?;
        self.require_resource(capability, resource)
    }
    pub(crate) fn check_filesystem_aliases(
        &self,
        permission: Permission,
        resource: &Resource,
    ) -> NativeResult<()> {
        let Resource::Path(path) = resource else {
            return Err(denied());
        };
        let snapshot = self.manager().snapshot()?;
        for rule in snapshot
            .startup_denies
            .iter()
            .chain(&snapshot.revocations)
            .chain(snapshot.host_ceiling.denies())
        {
            if rule.permission() != permission {
                continue;
            }
            let (scope, tree) = match rule.scope() {
                Scope::Tree(root) => (root.as_path(), true),
                Scope::Exact(Resource::Path(path)) => (path.as_path(), false),
                _ => continue,
            };
            let requested = path.as_path().to_str().ok_or_else(denied)?;
            let scope = scope.to_str().ok_or_else(denied)?;
            if !requested.is_ascii() || !scope.is_ascii() {
                return Err(denied());
            }
            let requested = PathBuf::from(requested.to_ascii_lowercase());
            let scope = PathBuf::from(scope.to_ascii_lowercase());
            if requested == scope || tree && requested.starts_with(scope) {
                return Err(denied());
            }
        }
        Ok(())
    }
}

impl PermissionConfig {
    /// Open a scoped regular file relative to a directory pinned at host setup.
    /// Windows and unknown dynamically granted roots currently fail closed.
    /// `writing=true` selects create/write, `append=false` truncates only after
    /// checking the opened regular file. Parents must already exist.
    pub fn open_scoped_file(
        &self,
        path: &Path,
        writing: bool,
        append: bool,
    ) -> NativeResult<AuthorizedFile> {
        #[cfg(unix)]
        {
            use rustix::fs::{AtFlags, FileType, Mode, OFlags, openat, statat};
            if self.file_authority.unavailable {
                return Err(denied());
            }
            let text = path.to_str().ok_or_else(denied)?;
            if text.ends_with('/') || text.ends_with("/.") {
                return Err(NativeError::new(
                    "FilesystemError",
                    "regular-file path ends in a directory separator or dot",
                ));
            }
            let name = path.file_name().ok_or_else(denied)?;
            // Authorize the supplied namespace before any script-driven path probe.
            // Parent traversal and intermediate symlinks are unsupported rather
            // than resolved with ambient canonicalize/check-then-open operations.
            let namespace = PathResource::new(path).map_err(|_| denied())?;
            let parent = namespace.as_path().parent().ok_or_else(denied)?;
            let resource = Resource::Path(namespace.clone());
            let capability = if writing {
                "filesystem.write"
            } else {
                "filesystem.read"
            };
            self.require_filesystem_resource(capability, &resource)?;
            let anchor = self
                .file_authority
                .anchors
                .read()
                .map_err(|_| denied())?
                .iter()
                .find(|a| parent.starts_with(&a.path))
                .cloned()
                .ok_or_else(denied)?;
            let relative = parent.strip_prefix(&anchor.path).map_err(|_| denied())?;
            let directory = descend(&anchor.directory, relative).map_err(io_error)?;
            self.require_filesystem_resource(capability, &resource)?;
            // Reject stable non-regular targets without opening devices/pipes.
            // The no-follow open and descriptor metadata check remain necessary
            // because the directory entry may change after this observation.
            match statat(&directory, name, AtFlags::SYMLINK_NOFOLLOW) {
                Ok(info) if FileType::from_raw_mode(info.st_mode) == FileType::RegularFile => {}
                Ok(_) => {
                    return Err(NativeError::new(
                        "FilesystemError",
                        "expected a regular file without a final symlink",
                    ));
                }
                Err(rustix::io::Errno::NOENT) if writing => {}
                Err(error) => return Err(io_error(error)),
            }
            let base = OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY;
            let file = if writing {
                let flags = base
                    | OFlags::WRONLY
                    | if append {
                        OFlags::APPEND
                    } else {
                        OFlags::empty()
                    };
                match openat(
                    &directory,
                    name,
                    flags | OFlags::CREATE | OFlags::EXCL,
                    Mode::from_bits_truncate(0o666),
                ) {
                    Ok(fd) => File::from(fd),
                    Err(rustix::io::Errno::EXIST) => File::from(
                        openat(&directory, name, flags, Mode::empty()).map_err(io_error)?,
                    ),
                    Err(error) => return Err(io_error(error)),
                }
            } else {
                File::from(
                    openat(&directory, name, base | OFlags::RDONLY, Mode::empty())
                        .map_err(io_error)?,
                )
            };
            let metadata = file.metadata().map_err(io_error)?;
            if writing && metadata.permissions().readonly() {
                return Err(NativeError::new(
                    "PermissionError",
                    "file destination is read-only",
                ));
            }
            if !metadata.is_file() {
                return Err(NativeError::new(
                    "FilesystemError",
                    "expected a regular file without a final symlink",
                ));
            }
            self.require_filesystem_resource(capability, &resource)?;
            if writing && !append {
                file.set_len(0).map_err(io_error)?;
            }
            Ok(AuthorizedFile {
                file,
                permissions: self.clone(),
                resource,
                writing,
            })
        }
        #[cfg(not(unix))]
        {
            let _ = (path, writing, append);
            Err(denied())
        }
    }
}
#[cfg(unix)]
fn descend(start: &File, path: &Path) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, openat};
    let mut directory = start.try_clone()?;
    for component in path.components() {
        match component {
            std::path::Component::Normal(name) => {
                directory = File::from(openat(
                    &directory,
                    name,
                    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                    Mode::empty(),
                )?)
            }
            std::path::Component::CurDir => {}
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "path escapes directory handle",
                ));
            }
        }
    }
    Ok(directory)
}
#[cfg(unix)]
fn directory(path: &Path) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags, open};
    let root = File::from(open(
        "/",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    descend(
        &root,
        path.strip_prefix("/").map_err(|_| {
            io::Error::new(io::ErrorKind::PermissionDenied, "absolute path required")
        })?,
    )
}
