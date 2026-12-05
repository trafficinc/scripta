use super::*;
use std::{fs::File, path::PathBuf};

pub(super) fn check_destination(
    context: &RuntimeContext<'_>,
    policy: &FilesystemPolicy,
    path: &Path,
) -> NativeResult<()> {
    policy.check(context, path, true)?;
    match std::fs::symlink_metadata(path) {
        Ok(_) => Err(NativeError::new(
            "AlreadyExistsError",
            "download destination already exists",
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(NativeError::new("FilesystemError", e.to_string())),
    }
}

/// A preflighted destination using the standard HTTP download policy. Preparation
/// does not create files. Publication rechecks policy and never overwrites a path.
#[derive(Debug, Clone)]
pub struct DownloadDestination {
    policy: FilesystemPolicy,
    path: PathBuf,
    identity: PathBuf,
}
impl DownloadDestination {
    /// The host must prepare the filesystem policy once before passing it here.
    pub fn prepare(
        context: &RuntimeContext<'_>,
        policy: &FilesystemPolicy,
        destination: &str,
    ) -> NativeResult<Self> {
        Self::from_path(context, policy, &paths::resolve(context, destination)?)
    }
    pub(super) fn from_path(
        context: &RuntimeContext<'_>,
        policy: &FilesystemPolicy,
        path: &Path,
    ) -> NativeResult<Self> {
        check_destination(context, policy, path)?;
        let parent = path
            .parent()
            .ok_or_else(|| NativeError::new("PathError", "download destination needs a parent"))?;
        policy.check(context, parent, true)?;
        let parent = std::fs::canonicalize(parent)
            .map_err(|e| NativeError::new("FilesystemError", e.to_string()))?;
        if !parent.is_dir() {
            return Err(NativeError::new(
                "FilesystemError",
                "download parent must be a directory",
            ));
        }
        let name = path.file_name().ok_or_else(|| {
            NativeError::new("PathError", "download destination needs a filename")
        })?;
        Ok(Self {
            policy: policy.clone(),
            path: path.to_owned(),
            identity: parent.join(name),
        })
    }
    /// Canonical parent plus filename, for detecting repeated batch destinations.
    pub fn identity(&self) -> &Path {
        &self.identity
    }
    /// Retained path and policy payload for a native caller's queue accounting.
    pub fn payload_bytes(&self) -> usize {
        let roots = self.policy.roots.as_ref().map_or(0, |roots| {
            roots.iter().fold(0usize, |size, root| {
                size.saturating_add(std::mem::size_of::<PathBuf>())
                    .saturating_add(root.as_os_str().len())
            })
        });
        self.path
            .as_os_str()
            .len()
            .saturating_add(self.identity.as_os_str().len())
            .saturating_add(roots)
    }
    /// Publish a bounded, already received binary body through a temporary file.
    pub fn publish_bytes(&self, context: &RuntimeContext<'_>, bytes: &[u8]) -> NativeResult<u64> {
        self.publish(context, |file| {
            for chunk in bytes.chunks(64 * 1024) {
                context.check_cancelled()?;
                context.permissions.require("filesystem.write")?;
                file.write_all(chunk)
                    .map_err(|e| NativeError::new("FilesystemError", e.to_string()))?;
            }
            Ok(bytes.len() as u64)
        })
    }
    pub(super) fn publish<T>(
        &self,
        context: &RuntimeContext<'_>,
        write: impl FnOnce(&mut File) -> NativeResult<T>,
    ) -> NativeResult<T> {
        context.check_cancelled()?;
        check_destination(context, &self.policy, &self.path)?;
        let parent = self
            .path
            .parent()
            .ok_or_else(|| NativeError::new("PathError", "download destination needs a parent"))?;
        self.policy.check(context, parent, true)?;
        let mut temporary = tempfile::Builder::new()
            .prefix(".scripta-download-")
            .tempfile_in(parent)
            .map_err(|e| NativeError::new("FilesystemError", e.to_string()))?;
        let result = write(temporary.as_file_mut()).and_then(|result| {
            context.permissions.require("filesystem.write")?;
            temporary
                .as_file()
                .sync_all()
                .map_err(|e| NativeError::new("FilesystemError", e.to_string()))?;
            context.check_cancelled()?;
            check_destination(context, &self.policy, &self.path)?;
            Ok(result)
        });
        let result = match result {
            Ok(result) => result,
            Err(mut error) => {
                if let Err(cleanup) = temporary.close() {
                    error
                        .message
                        .push_str(&format!("; download cleanup failed: {cleanup}"));
                }
                return Err(error);
            }
        };
        temporary
            .into_temp_path()
            .persist_noclobber(&self.path)
            .map_err(|e| {
                let mut error = NativeError::new(
                    if e.error.kind() == std::io::ErrorKind::AlreadyExists {
                        "AlreadyExistsError"
                    } else {
                        "FilesystemError"
                    },
                    e.error.to_string(),
                );
                if let Err(cleanup) = e.path.close() {
                    error
                        .message
                        .push_str(&format!("; download cleanup failed: {cleanup}"));
                }
                error
            })?;
        Ok(result)
    }
}
