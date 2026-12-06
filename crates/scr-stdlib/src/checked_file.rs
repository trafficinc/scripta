//! Regular-file adapters; buffered consumers must call check before exposing data.
use super::{FilesystemPolicy, open_read, open_write};
use scr_runtime::{AuthorizedFile, NativeResult, PermissionConfig, RuntimeContext};
use std::{
    fs::File,
    io::{self, Read, Write},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Debug)]
enum Handle {
    Legacy(File),
    Scoped(AuthorizedFile),
}
/// Regular-file I/O with current authority/cancellation checks on each chunk.
/// Buffered readers must additionally call `check` before returning buffered data.
#[derive(Debug)]
pub struct CheckedFile {
    handle: Handle,
    permissions: PermissionConfig,
    capability: &'static str,
    cancellation: Option<Arc<AtomicBool>>,
}
impl CheckedFile {
    pub fn check(&self) -> NativeResult<()> {
        if self
            .cancellation
            .as_ref()
            .is_some_and(|c| c.load(Ordering::Relaxed))
        {
            return Err(scr_runtime::NativeError::new(
                "Interrupted",
                "execution interrupted",
            ));
        }
        match &self.handle {
            Handle::Legacy(_) => self.permissions.require(self.capability),
            Handle::Scoped(file) => file.check(),
        }
    }
    pub fn metadata(&self) -> NativeResult<std::fs::Metadata> {
        self.check()?;
        match &self.handle {
            Handle::Legacy(file) => file.metadata().map_err(Into::into),
            Handle::Scoped(file) => file.metadata(),
        }
    }
    fn check_io(&self) -> io::Result<()> {
        self.check()
            .map_err(|e| io::Error::new(io::ErrorKind::PermissionDenied, e))
    }
    #[cfg(test)]
    pub(super) fn lock_exclusive(&self) -> io::Result<()> {
        match &self.handle {
            Handle::Legacy(file) => fs2::FileExt::lock_exclusive(file),
            Handle::Scoped(_) => Err(io::Error::other("fixture requires legacy file")),
        }
    }
}
impl Read for CheckedFile {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.check_io()?;
        let count = bytes.len().min(64 * 1024);
        match &mut self.handle {
            Handle::Legacy(file) => file.read(&mut bytes[..count]),
            Handle::Scoped(file) => file.read(&mut bytes[..count]),
        }
    }
}
impl Write for CheckedFile {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.check_io()?;
        let bytes = &bytes[..bytes.len().min(64 * 1024)];
        match &mut self.handle {
            Handle::Legacy(file) => file.write(bytes),
            Handle::Scoped(file) => file.write(bytes),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        self.check_io()?;
        match &mut self.handle {
            Handle::Legacy(file) => file.flush(),
            Handle::Scoped(file) => file.flush(),
        }
    }
}
impl FilesystemPolicy {
    /// Resolve an extension's UTF-8 path using runtime cwd and checked path syntax.
    pub fn open_checked_read_path(
        &self,
        context: &RuntimeContext<'_>,
        path: &str,
    ) -> NativeResult<CheckedFile> {
        let path = super::paths::resolve(context, path)?;
        self.open_checked_read(context, &path)
    }

    /// Handle-bound regular-file read, including scoped policies on supported hosts.
    pub fn open_checked_read(
        &self,
        context: &RuntimeContext<'_>,
        path: &Path,
    ) -> NativeResult<CheckedFile> {
        self.open_checked(context, path, false, false)
    }
    /// Handle-bound regular-file create/write. Parents must already exist.
    pub fn open_checked_write(
        &self,
        context: &RuntimeContext<'_>,
        path: &Path,
        append: bool,
    ) -> NativeResult<CheckedFile> {
        self.open_checked(context, path, true, append)
    }
    fn open_checked(
        &self,
        context: &RuntimeContext<'_>,
        path: &Path,
        writing: bool,
        append: bool,
    ) -> NativeResult<CheckedFile> {
        context.check_cancelled()?;
        if !path.is_absolute() {
            return Err(scr_runtime::NativeError::new(
                "PathError",
                "checked file paths must be absolute",
            ));
        }
        let capability = if writing {
            "filesystem.write"
        } else {
            "filesystem.read"
        };
        let broad = context.permissions.require(capability).is_ok();
        if broad {
            self.check(context, path, writing)?;
        } else {
            // No ambient path probes before scoped admission. The descriptor
            // adapter rejects symlinks/parents, so prepared root namespaces can
            // be composed lexically without canonicalize/check-then-open.
            let resource = scr_runtime::permissions::Resource::Path(
                scr_runtime::permissions::PathResource::new(path).map_err(|_| {
                    scr_runtime::NativeError::new("PermissionError", "unsupported scoped path")
                })?,
            );
            context
                .permissions
                .require_filesystem_resource(capability, &resource)?;
            if (writing && !self.write)
                || (!writing && !self.read)
                || self
                    .roots
                    .as_ref()
                    .is_some_and(|roots| !roots.iter().any(|root| path.starts_with(root)))
            {
                return Err(scr_runtime::NativeError::new(
                    "PermissionError",
                    "filesystem policy denies this operation",
                ));
            }
        }
        let handle = if broad {
            Handle::Legacy(if writing {
                open_write(path, append)?
            } else {
                open_read(path)?
            })
        } else {
            Handle::Scoped(
                context
                    .permissions
                    .open_scoped_file(path, writing, append)?,
            )
        };
        Ok(CheckedFile {
            handle,
            permissions: context.permissions.clone(),
            capability,
            cancellation: context.cancellation.clone(),
        })
    }
}
