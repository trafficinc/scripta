//! Project-local packages. Installation is explicit; execution never uses Git or the network.
use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

mod commands;
mod index;
mod requirements;

const MANIFEST: &str = "scripta.toml";
const LOCK: &str = "scripta.lock";
const STORE: &str = ".scripta/packages";
const NAMESPACED: &str = ".namespaced";
const INSTALL_LOCK: &str = ".scripta-install.lock";
const INSTALL_MAGIC: &[u8] = b"SCRIPTA-INSTALL-LOCK-1\n";
const TRANSACTION: &str = ".scripta/install-transaction";
const CLEANUP: &str = ".scripta/install-cleanup";
const METADATA_LIMIT: usize = 16 * 1024 * 1024;
const JOURNAL_LIMIT: usize = 1024;
const INSTALL_OWNER: &[u8] = b"SCRIPTA-INSTALL-TRANSACTION-1\n";
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    #[serde(skip_serializing_if = "Option::is_none")]
    test: Option<crate::testing::TestConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    package: Option<Package>,
    #[serde(skip_serializing_if = "Option::is_none")]
    registry: Option<Registry>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    extensions: BTreeMap<String, requirements::Requirement>,
    #[serde(default)]
    dependencies: BTreeMap<String, Dependency>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Registry {
    index: String,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Package {
    name: String,
    version: String,
    #[serde(default = "default_entry")]
    entry: String,
}
fn default_entry() -> String {
    // Preserve the historical default for manifests that omit entry.
    "main.scr".into()
}
#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Dependency {
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    git: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rev: Option<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Lockfile {
    format: u32,
    #[serde(default)]
    packages: BTreeMap<String, Locked>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Locked {
    source: Dependency,
    version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    commit: Option<String>,
    checksum: String,
    #[serde(default)]
    dependencies: BTreeMap<String, Locked>,
}

fn fail(message: impl Into<String>) -> Box<dyn std::error::Error> {
    io::Error::other(message.into()).into()
}
fn valid_name(name: &str) -> bool {
    name.len() <= 129
        && name.split('/').count() <= 2
        && name.split('/').all(|part| {
            !part.is_empty()
                && part.len() <= 64
                && part.as_bytes()[0].is_ascii_lowercase()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        })
}

// Keep the legacy single-name layout. The reserved directory cannot be a
// package name, so `owner` and `owner/name` never overlap on disk.
fn package_directory(store: &Path, name: &str) -> PathBuf {
    if name.contains('/') {
        store.join(NAMESPACED).join(name)
    } else {
        store.join(name)
    }
}
fn read_manifest(root: &Path) -> Result<Manifest> {
    let path = root.join(MANIFEST);
    let manifest: Manifest = toml::from_str(&fs::read_to_string(&path)?)
        .map_err(|e| fail(format!("{}: {e}", path.display())))?;
    requirements::validate(&manifest)?;
    if let Some(config) = &manifest.test {
        config.validate().map_err(fail)?;
    }
    if let Some(package) = &manifest.package {
        if !valid_name(&package.name) {
            return Err(fail(
                "package.name must be name or owner/name; each part must start with a lowercase letter and use lowercase letters, digits, '-' or '_' (max 64 characters per part)",
            ));
        }
        Version::parse(&package.version)?;
        let entry = Path::new(&package.entry);
        if entry.as_os_str().is_empty()
            || !entry
                .components()
                .all(|c| matches!(c, Component::Normal(_)))
        {
            return Err(fail(
                "package.entry must be a relative file path without '..'",
            ));
        }
    }
    if manifest
        .registry
        .as_ref()
        .is_some_and(|r| r.index.is_empty() || r.index.starts_with('-') || r.index.contains('\0'))
    {
        return Err(fail(
            "registry.index must be a nonempty index path or Git source",
        ));
    }
    for (name, dep) in &manifest.dependencies {
        if !valid_name(name) {
            return Err(fail(format!("invalid dependency name '{name}'")));
        }
        match (&dep.path, &dep.git) {
            (Some(path), None) if !path.is_empty() && dep.rev.is_none() => {}
            (None, Some(url)) if !url.is_empty() && !url.starts_with('-') => {
                if dep.version.is_some() == dep.rev.is_some() {
                    return Err(fail(format!(
                        "{name}: Git dependencies need exactly one of version or rev"
                    )));
                }
            }
            _ => return Err(fail(format!("{name}: specify exactly one of path or git"))),
        }
        if let Some(version) = &dep.version {
            VersionReq::parse(version)?;
        }
        if dep
            .rev
            .as_ref()
            .is_some_and(|r| r.is_empty() || r.starts_with('-'))
        {
            return Err(fail(format!("{name}: invalid Git revision")));
        }
    }
    Ok(manifest)
}
fn project(start: &Path) -> Result<PathBuf> {
    let start = fs::canonicalize(start)?;
    start
        .ancestors()
        .find(|p| p.join(MANIFEST).is_file())
        .map(Path::to_owned)
        .ok_or_else(|| fail("no scripta.toml found; run 'scripta init' first"))
}

pub(crate) fn test_configuration(cwd: &Path) -> Result<(PathBuf, crate::testing::TestConfig)> {
    if let Some(root) = cwd.ancestors().find(|p| p.join(MANIFEST).is_file()) {
        let manifest = read_manifest(root)?;
        Ok((root.to_owned(), manifest.test.unwrap_or_default()))
    } else {
        Ok((cwd.to_owned(), crate::testing::TestConfig::default()))
    }
}
fn read_lock(root: &Path) -> Result<Option<Lockfile>> {
    let text = match fs::read_to_string(root.join(LOCK)) {
        Ok(text) => text,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let lock: Lockfile = toml::from_str(&text)?;
    if lock.format != 1 {
        return Err(fail("unsupported scripta.lock format"));
    }
    Ok(Some(lock))
}
fn lock_matches(manifest: &Manifest, lock: &BTreeMap<String, Locked>) -> bool {
    manifest.dependencies.len() == lock.len()
        && manifest
            .dependencies
            .iter()
            .all(|(name, dep)| lock.get(name).is_some_and(|l| l.source == *dep))
}
fn write_atomic(path: &Path, bytes: &[u8], staging: &Path) -> Result<()> {
    let mut file = tempfile::Builder::new()
        .prefix(".journal-tmp-")
        .tempfile_in(staging)?;
    for chunk in bytes.chunks(64 * 1024) {
        file.write_all(chunk)?;
        install_checkpoint("metadata-copy")?;
    }
    file.as_file().sync_all()?;
    install_checkpoint("metadata-ready")?;
    writable_metadata(path)?;
    file.persist(path).map_err(|e| e.error)?;
    Ok(())
}

fn local_git_path(path: &Path) -> Result<String> {
    let canonical = fs::canonicalize(path)?;
    let text = canonical
        .to_str()
        .ok_or_else(|| fail("Git repository paths must be UTF-8"))?;
    #[cfg(windows)]
    {
        Ok(windows_git_path(text))
    }
    #[cfg(not(windows))]
    {
        Ok(text.to_owned())
    }
}

fn git_clone_destination(path: &Path) -> Result<String> {
    let text = path
        .to_str()
        .ok_or_else(|| fail("temporary path is not UTF-8"))?;
    #[cfg(windows)]
    let destination = windows_git_path(text);
    #[cfg(not(windows))]
    let destination = text.to_owned();
    Ok(destination)
}

// Git for Windows can interpret extended-length source paths as SCP syntax
// and reject extended-length clone destinations when creating the worktree.
// Preserve drive/UNC identity using Git's ordinary forward-slash path spelling.
#[cfg(any(windows, test))]
fn windows_git_path(path: &str) -> String {
    if let Some(unc) = path.strip_prefix(r"\\?\UNC\") {
        format!("//{}", unc.replace('\\', "/"))
    } else {
        path.strip_prefix(r"\\?\")
            .unwrap_or(path)
            .replace('\\', "/")
    }
}

/// Package subcommands receive native OS arguments; manifest strings must be UTF-8.
pub fn execute(args: &[std::ffi::OsString], cwd: &Path) -> Result<String> {
    execute_with_extensions(args, cwd, &crate::extensions::compiled())
}
/// Package commands for an embedding host's actual registered extension catalog.
pub fn execute_with_extensions(
    args: &[std::ffi::OsString],
    cwd: &Path,
    extensions: &[crate::extensions::ExtensionInfo],
) -> Result<String> {
    let args: Vec<&str> = args
        .iter()
        .map(|s| {
            s.to_str()
                .ok_or_else(|| fail("package arguments must be UTF-8"))
        })
        .collect::<Result<_>>()?;
    match args.as_slice() {
        ["init"] => {
            let name = cwd
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|n| valid_name(n))
                .unwrap_or("app");
            let manifest = Manifest {
                package: Some(Package {
                    name: name.into(),
                    version: "0.1.0".into(),
                    entry: "main.scripta".into(),
                }),
                ..Default::default()
            };
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(cwd.join(MANIFEST))?;
            let result = (|| -> io::Result<bool> {
                file.write_all(
                    toml::to_string_pretty(&manifest)
                        .map_err(io::Error::other)?
                        .as_bytes(),
                )?;
                match fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(cwd.join("main.scripta"))
                {
                    Ok(mut source) => {
                        if let Err(error) = source.write_all(b"echo \"Hello, Scripta!\\n\";\n") {
                            drop(source);
                            let _ = fs::remove_file(cwd.join("main.scripta"));
                            return Err(error);
                        }
                        Ok(true)
                    }
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(false),
                    Err(error) => Err(error),
                }
            })();
            match result {
                Ok(true) => Ok("Created scripta.toml and main.scripta".into()),
                Ok(false) => Ok("Created scripta.toml; kept existing main.scripta".into()),
                Err(error) => {
                    drop(file);
                    let _ = fs::remove_file(cwd.join(MANIFEST));
                    Err(error.into())
                }
            }
        }
        ["install", rest @ ..] | ["update", rest @ ..] => {
            let update = args[0] == "update";
            if rest.iter().any(|a| !matches!(*a, "--locked" | "--offline"))
                || update && rest.contains(&"--locked")
            {
                return Err(fail(
                    "usage: scripta install [--locked] [--offline] | scripta update [--offline]",
                ));
            }
            let root = project(cwd)?;
            let guard = prepare_installation(&root, extensions)?;
            let manifest = read_manifest(&root)?;
            install(
                &guard,
                &manifest,
                InstallOptions {
                    update,
                    locked: rest.contains(&"--locked"),
                    offline: rest.contains(&"--offline"),
                    new_manifest: None,
                    reuse_installed: false,
                    extensions,
                },
            )?;
            Ok("Installed dependencies".into())
        }
        ["add", name, rest @ ..] => {
            if !valid_name(name) {
                return Err(fail("invalid dependency name"));
            }
            let mut dep = Dependency {
                path: None,
                git: None,
                version: None,
                rev: None,
            };
            let mut index_source = None;
            let mut offline = false;
            let mut options = rest.iter().copied();
            while let Some(flag) = options.next() {
                if flag == "--offline" {
                    if offline {
                        return Err(fail("duplicate dependency option --offline"));
                    }
                    offline = true;
                    continue;
                }
                let value = options
                    .next()
                    .ok_or_else(|| fail("dependency options need values"))?;
                let slot = match flag {
                    "--path" => &mut dep.path,
                    "--git" => &mut dep.git,
                    "--version" => &mut dep.version,
                    "--rev" => &mut dep.rev,
                    "--index" => &mut index_source,
                    _ => return Err(fail(format!("unknown dependency option {flag}"))),
                };
                if slot.replace(value.into()).is_some() {
                    return Err(fail(format!("duplicate dependency option {flag}")));
                }
            }
            let root = project(cwd)?;
            let guard = if path_exists(&root.join(TRANSACTION))? {
                Some(prepare_installation(&root, extensions)?)
            } else {
                None
            };
            let lease = if guard.is_none() {
                read_lease(&root)?
            } else {
                None
            };
            let manifest = read_manifest(&root)?;
            requirements::check(&manifest, extensions)?;
            if guard.is_none() {
                verify_read_lease(&root, &lease)?;
            }
            drop(lease);
            let indexed = dep.path.is_none() && dep.git.is_none();
            if indexed {
                let catalog = index::load(
                    cwd,
                    Some((&root, &manifest)),
                    index_source.as_deref(),
                    offline,
                )?;
                dep = catalog.dependency(name, dep.version, dep.rev)?;
            } else if index_source.is_some() {
                return Err(fail("--index cannot be combined with --path or --git"));
            }
            // CLI paths are relative to the caller; manifest paths are relative to the project.
            if let Some(path) = &mut dep.path {
                *path = fs::canonicalize(cwd.join(&*path))?
                    .to_str()
                    .ok_or_else(|| fail("package paths must be UTF-8"))?
                    .into();
                if let Ok(relative) = Path::new(path).strip_prefix(&root) {
                    *path = relative.to_string_lossy().replace('\\', "/");
                }
            }
            if let Some(url) = &mut dep.git
                && cwd.join(&*url).is_dir()
            {
                *url = local_git_path(&cwd.join(&*url))?;
            }
            let guard = match guard {
                Some(guard) => guard,
                None => prepare_installation(&root, extensions)?,
            };
            let mut current = read_manifest(&root)?;
            if indexed
                && index_source.is_none()
                && current.registry.as_ref().map(|r| &r.index)
                    != manifest.registry.as_ref().map(|r| &r.index)
            {
                return Err(fail(
                    "project registry changed during dependency lookup; retry add",
                ));
            }
            requirements::check(&current, extensions)?;
            current.dependencies.insert((*name).into(), dep);
            let manifest = current;
            let text = toml::to_string_pretty(&manifest)?;
            // Validate before starting installation, using the same checks as file manifests.
            let validation = tempfile::tempdir()?;
            fs::write(validation.path().join(MANIFEST), &text)?;
            read_manifest(validation.path())?;
            install(
                &guard,
                &manifest,
                InstallOptions {
                    update: false,
                    locked: false,
                    offline,
                    new_manifest: Some(text),
                    reuse_installed: false,
                    extensions,
                },
            )?;
            Ok(format!("Added {name} and installed dependencies"))
        }
        ["remove", name] => commands::remove(cwd, name),
        ["list", rest @ ..] => commands::list(cwd, rest),
        ["outdated", rest @ ..] => commands::outdated(cwd, rest),
        ["search", rest @ ..] => index::search(cwd, rest),
        _ => Err(fail(
            "usage: scripta init | scripta add <name> [--path <dir> | --git <url>] [--version <constraint> | --rev <ref>] [--index <source>] [--offline] | scripta remove <name> | scripta install [--locked] [--offline] | scripta update [--offline] | scripta list [--tree] | scripta outdated [--offline] | scripta search [query] [--index <source>] [--offline]",
        )),
    }
}

fn prepare_installation(
    root: &Path,
    extensions: &[crate::extensions::ExtensionInfo],
) -> Result<InstallGuard> {
    // Fail unavailable host requirements before creating coordination files on a
    // healthy project. Pending recovery must precede manifest validation instead.
    if !path_exists(&root.join(TRANSACTION))? {
        requirements::check(&read_manifest(root)?, extensions)?;
    }
    InstallGuard::acquire(root)
}
#[derive(Debug)]
struct InstallLease(File);
impl Drop for InstallLease {
    fn drop(&mut self) {
        // Closing one descriptor need not release a flock inherited across fork.
        // End the lease with its owner, even while such a duplicate remains open.
        let _ = self.0.unlock();
    }
}
struct InstallGuard {
    root: PathBuf,
    _lease: InstallLease,
}
impl InstallGuard {
    fn acquire(root: &Path) -> Result<Self> {
        let parent = root.join(".scripta");
        real_directory(&parent, false)?;
        let path = root.join(INSTALL_LOCK);
        let file = if path_exists(&path)? {
            regular_file(&path)?;
            let file = InstallLease(fs::OpenOptions::new().read(true).write(true).open(&path)?);
            try_install_lease(&file.0, true)?;
            validate_install_lock(&file.0)?;
            control_file(&path)?;
            file
        } else {
            fs::create_dir_all(&parent)?;
            // Prepare the version and hold its lease before exposing the stable
            // inode. Death before publication leaves no ambiguous empty sentinel.
            let mut staged = tempfile::Builder::new()
                .prefix(".install-lock-")
                .tempfile_in(&parent)?;
            staged.as_file().try_lock()?;
            staged.write_all(INSTALL_MAGIC)?;
            staged.as_file().sync_all()?;
            InstallLease(staged.persist_noclobber(&path).map_err(|_| {
                fail("cannot acquire installation lock (another install may be running)")
            })?)
        };
        let guard = Self {
            root: root.into(),
            _lease: file,
        };
        fs::create_dir_all(&parent)?;
        recover_install(root)?;
        Ok(guard)
    }
}
fn path_exists(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}
fn real_directory(path: &Path, private: bool) -> Result<bool> {
    if !path_exists(path)? {
        return Ok(false);
    }
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(fail("package installation paths must be real directories"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if private && metadata.permissions().mode() & 0o077 != 0 {
            return Err(fail("package transaction must have private permissions"));
        }
    }
    #[cfg(not(unix))]
    let _ = private;
    Ok(true)
}
fn regular_file(path: &Path) -> Result<fs::Metadata> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(fail("package metadata must be regular files"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err(fail("package metadata must not be hard-linked"));
        }
    }
    Ok(metadata)
}
fn control_file(path: &Path) -> Result<()> {
    #[cfg(not(unix))]
    regular_file(path)?;
    #[cfg(unix)]
    let metadata = regular_file(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err(fail("package control files must have private permissions"));
        }
    }
    Ok(())
}
fn validate_install_lock(file: &File) -> Result<()> {
    let mut bytes = Vec::new();
    file.take(INSTALL_MAGIC.len() as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes != INSTALL_MAGIC {
        return Err(fail(
            "unrecognized installation lock; for a legacy sentinel, confirm no old installer is running before removing it",
        ));
    }
    Ok(())
}
fn try_install_lease(file: &File, exclusive: bool) -> Result<()> {
    let result = if exclusive {
        file.try_lock()
    } else {
        file.try_lock_shared()
    };
    result.map_err(|error| match error {
        fs::TryLockError::WouldBlock => fail(if exclusive {
            "cannot acquire installation lock (another install or package validation may be running)"
        } else { "package installation is in progress; retry after it finishes" }),
        fs::TryLockError::Error(error) => error.into(),
    })
}
fn read_lease(root: &Path) -> Result<Option<InstallLease>> {
    real_directory(&root.join(".scripta"), false)?;
    let path = root.join(INSTALL_LOCK);
    let file = if path_exists(&path)? {
        regular_file(&path)?;
        let file = InstallLease(File::open(&path)?);
        try_install_lease(&file.0, false)?;
        validate_install_lock(&file.0)?;
        control_file(&path)?;
        Some(file)
    } else {
        None
    };
    if path_exists(&root.join(TRANSACTION))? {
        return Err(fail(
            "interrupted package installation; run 'scripta install' to recover",
        ));
    }
    Ok(file)
}
fn verify_read_lease(root: &Path, lease: &Option<InstallLease>) -> Result<()> {
    if lease.is_none() && path_exists(&root.join(INSTALL_LOCK))? {
        return Err(fail(
            "package installation started during validation; retry after it finishes",
        ));
    }
    Ok(())
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct InstallJournal {
    format: u32,
    had_store: bool,
    old_lock: Option<String>,
    old_manifest: String,
    next_lock: String,
    next_manifest: Option<String>,
}
fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn bounded_metadata(path: &Path, limit: usize) -> Result<Vec<u8>> {
    let metadata = regular_file(path)?;
    if metadata.len() > limit as u64 {
        return Err(fail("package metadata size limit exceeded"));
    }
    let mut bytes = Vec::new();
    bytes
        .try_reserve_exact(metadata.len() as usize)
        .map_err(|_| fail("package metadata allocation failed"))?;
    File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(fail("package metadata size limit exceeded"));
    }
    Ok(bytes)
}
fn writable_metadata(path: &Path) -> Result<()> {
    if path_exists(path)? && regular_file(path)?.permissions().readonly() {
        return Err(fail("package metadata destination must be writable"));
    }
    Ok(())
}
fn private_directory(path: &Path) -> Result<()> {
    let builder = fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = builder;
        builder.mode(0o700);
        builder
    };
    builder.create(path)?;
    Ok(())
}
fn journal_file(directory: &Path, name: &str, bytes: &[u8]) -> Result<()> {
    let mut file = tempfile::Builder::new()
        .prefix(".journal-tmp-")
        .tempfile_in(directory)?;
    for chunk in bytes.chunks(64 * 1024) {
        file.write_all(chunk)?;
        if name != "owner" {
            install_checkpoint("journal-copy")?;
        }
    }
    file.as_file().sync_all()?;
    file.persist_noclobber(directory.join(name))
        .map_err(|error| error.error)?;
    Ok(())
}
#[cfg(test)]
type InstallFault = Box<dyn Fn(&str) -> Result<()>>;
#[cfg(test)]
thread_local! { static INSTALL_FAULT: std::cell::RefCell<Option<InstallFault>> = std::cell::RefCell::new(None); }
fn install_checkpoint(step: &str) -> Result<()> {
    #[cfg(test)]
    return INSTALL_FAULT.with(|slot| slot.borrow().as_ref().map_or(Ok(()), |hook| hook(step)));
    #[cfg(not(test))]
    {
        let _ = step;
        Ok(())
    }
}
fn finish_install(root: &Path) -> Result<()> {
    fs::rename(root.join(TRANSACTION), root.join(CLEANUP))?;
    install_checkpoint("detached")?;
    cleanup_install(root)?;
    install_checkpoint("cleaned")
}
fn transaction_owner(directory: &Path) -> Result<()> {
    control_file(&directory.join("owner"))?;
    if bounded_metadata(&directory.join("owner"), INSTALL_OWNER.len())? != INSTALL_OWNER {
        return Err(fail(
            "unrecognized package transaction owner; directory retained",
        ));
    }
    Ok(())
}
fn cleanup_install(root: &Path) -> Result<()> {
    let directory = root.join(CLEANUP);
    if !real_directory(&directory, true)? {
        return Ok(());
    }
    // Empty reserved directories can remain after creation or the final unlink.
    // Never infer ownership of a nonempty directory from its name alone.
    if fs::read_dir(&directory)?.next().is_none() {
        fs::remove_dir(&directory)?;
        return Ok(());
    }
    transaction_owner(&directory)?;
    for entry in fs::read_dir(&directory)? {
        let entry = entry?;
        if entry.file_name() == "owner" {
            continue;
        }
        if entry.file_type()?.is_dir() {
            fs::remove_dir_all(entry.path())?;
        } else {
            fs::remove_file(entry.path())?;
        }
        install_checkpoint("cleanup-entry")?;
    }
    // Keep ownership evidence until every other entry has been removed.
    fs::remove_file(directory.join("owner"))?;
    fs::remove_dir(directory)?;
    Ok(())
}
fn validate_transaction_entries(directory: &Path) -> Result<()> {
    for (count, entry) in fs::read_dir(directory)?.enumerate() {
        if count >= 64 {
            return Err(fail("package transaction entry limit exceeded"));
        }
        let entry = entry?;
        let name = entry.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| fail("invalid package transaction entry"))?;
        if !matches!(
            name,
            "owner"
                | "ready"
                | "committed"
                | "old.lock"
                | "old.manifest"
                | "next.lock"
                | "next.manifest"
                | "next"
                | "previous"
                | "discard"
        ) && !name.starts_with(".journal-tmp-")
        {
            return Err(fail("unrecognized package transaction entry"));
        }
        if matches!(name, "next" | "previous" | "discard") {
            real_directory(&entry.path(), false)?;
        } else {
            control_file(&entry.path())?;
        }
    }
    Ok(())
}
fn validate_journal(directory: &Path) -> Result<InstallJournal> {
    control_file(&directory.join("ready"))?;
    let journal: InstallJournal =
        serde_json::from_slice(&bounded_metadata(&directory.join("ready"), JOURNAL_LIMIT)?)
            .map_err(|_| fail("invalid package installation journal"))?;
    if journal.format != 1 {
        return Err(fail("unsupported package installation journal"));
    }
    for (name, expected) in [
        ("old.lock", journal.old_lock.as_ref()),
        ("old.manifest", Some(&journal.old_manifest)),
        ("next.lock", Some(&journal.next_lock)),
        ("next.manifest", journal.next_manifest.as_ref()),
    ] {
        if let Some(expected) = expected {
            if expected.len() != 64
                || digest(&bounded_metadata(&directory.join(name), METADATA_LIMIT)?) != *expected
            {
                return Err(fail("package journal metadata checksum mismatch"));
            }
        } else if path_exists(&directory.join(name))? {
            return Err(fail("unexpected package journal metadata"));
        }
    }
    Ok(journal)
}
fn current_metadata(path: &Path) -> Result<Option<String>> {
    writable_metadata(path)?;
    if path_exists(path)? {
        Ok(Some(digest(&bounded_metadata(path, METADATA_LIMIT)?)))
    } else {
        Ok(None)
    }
}
fn rollback_install(root: &Path, journal: &InstallJournal) -> Result<()> {
    let directory = root.join(TRANSACTION);
    let current_lock = current_metadata(&root.join(LOCK))?;
    let current_manifest = current_metadata(&root.join(MANIFEST))?;
    if current_lock != journal.old_lock && current_lock.as_ref() != Some(&journal.next_lock)
        || current_manifest.as_ref() != Some(&journal.old_manifest)
            && !journal
                .next_manifest
                .as_ref()
                .is_some_and(|next| current_manifest.as_ref() == Some(next))
    {
        return Err(fail(
            "package metadata changed outside the interrupted installation; recovery retained",
        ));
    }
    let next = real_directory(&directory.join("next"), false)?;
    let previous = real_directory(&directory.join("previous"), false)?;
    let discard = real_directory(&directory.join("discard"), false)?;
    let store = real_directory(&root.join(STORE), false)?;
    if journal.had_store {
        if previous {
            if store {
                if next || discard {
                    return Err(fail("invalid package recovery tree state"));
                }
                fs::rename(root.join(STORE), directory.join("discard"))?;
                install_checkpoint("rollback-discarded")?;
            } else if !next && !discard {
                return Err(fail("missing package recovery tree"));
            }
            fs::rename(directory.join("previous"), root.join(STORE))?;
            install_checkpoint("rollback-restored")?;
        } else if !store || !next && !discard {
            return Err(fail("missing previous package tree"));
        }
    } else {
        if previous || store && (next || discard) {
            return Err(fail("invalid initial package recovery tree state"));
        }
        if store {
            fs::rename(root.join(STORE), directory.join("discard"))?;
            install_checkpoint("rollback-discarded")?;
        } else if !next && !discard {
            return Err(fail("missing initial package recovery tree"));
        }
    }
    for (name, backup, expected) in [
        (LOCK, "old.lock", journal.old_lock.as_ref()),
        (MANIFEST, "old.manifest", Some(&journal.old_manifest)),
    ] {
        if current_metadata(&root.join(name))?.as_ref() != expected {
            if expected.is_some() {
                write_atomic(
                    &root.join(name),
                    &bounded_metadata(&directory.join(backup), METADATA_LIMIT)?,
                    &directory,
                )?;
            } else {
                fs::remove_file(root.join(name))?;
            }
        }
        install_checkpoint(if name == LOCK {
            "rollback-lock"
        } else {
            "rollback-manifest"
        })?;
    }
    install_checkpoint("rolled-back")?;
    finish_install(root)
}
fn recover_install(root: &Path) -> Result<()> {
    cleanup_install(root)?;
    let directory = root.join(TRANSACTION);
    if !real_directory(&directory, true)? {
        return Ok(());
    }
    if fs::read_dir(&directory)?.next().is_none() {
        return finish_install(root);
    }
    transaction_owner(&directory)?;
    validate_transaction_entries(&directory)?;
    if !path_exists(&directory.join("ready"))? {
        if path_exists(&directory.join("previous"))?
            || path_exists(&directory.join("discard"))?
            || path_exists(&directory.join("committed"))?
        {
            return Err(fail(
                "package recovery journal is missing; transaction retained",
            ));
        }
        // No root mutation is allowed before ready is published.
        return finish_install(root);
    }
    let journal = validate_journal(&directory)?;
    if path_exists(&directory.join("committed"))? {
        if bounded_metadata(&directory.join("committed"), 32)? != b"SCRPKG-COMMIT-1\n"
            || current_metadata(&root.join(LOCK))?.as_ref() != Some(&journal.next_lock)
            || current_metadata(&root.join(MANIFEST))?.as_ref()
                != Some(
                    journal
                        .next_manifest
                        .as_ref()
                        .unwrap_or(&journal.old_manifest),
                )
            || !real_directory(&root.join(STORE), false)?
        {
            return Err(fail(
                "invalid committed package installation; recovery retained",
            ));
        }
        finish_install(root)
    } else {
        rollback_install(root, &journal)
    }
}
struct Installer<'a> {
    update: bool,
    offline: bool,
    reuse_installed: bool,
    active: HashSet<String>,
    count: usize,
    extensions: Vec<crate::extensions::ExtensionInfo<'a>>,
}
struct InstallOptions<'a> {
    update: bool,
    locked: bool,
    offline: bool,
    new_manifest: Option<String>,
    reuse_installed: bool,
    extensions: &'a [crate::extensions::ExtensionInfo<'a>],
}
fn install(guard: &InstallGuard, manifest: &Manifest, options: InstallOptions<'_>) -> Result<()> {
    let root = &guard.root;
    let InstallOptions {
        update,
        locked,
        offline,
        new_manifest,
        reuse_installed,
        extensions,
    } = options;
    // Remove only reuses verified snapshots, so it can repair an incompatible
    // project on this host without requiring the removed native extension.
    if !reuse_installed {
        requirements::check(manifest, extensions)?;
    }
    let old_lock = read_lock(root)?;
    if locked
        && !old_lock
            .as_ref()
            .is_some_and(|l| lock_matches(manifest, &l.packages))
    {
        return Err(fail(
            "scripta.lock is missing or out of date; run 'scripta install' without --locked",
        ));
    }
    let directory = root.join(TRANSACTION);
    private_directory(&directory)?;
    let result = (|| -> Result<()> {
        journal_file(&directory, "owner", INSTALL_OWNER)?;
        install_checkpoint("created")?;
        let had_store = real_directory(&root.join(STORE), false)?;
        writable_metadata(&root.join(LOCK))?;
        writable_metadata(&root.join(MANIFEST))?;
        let old_manifest = bounded_metadata(&root.join(MANIFEST), METADATA_LIMIT)?;
        let old_lock_bytes = if path_exists(&root.join(LOCK))? {
            Some(bounded_metadata(&root.join(LOCK), METADATA_LIMIT)?)
        } else {
            None
        };
        let mut installer = Installer {
            update,
            offline,
            reuse_installed,
            active: HashSet::new(),
            count: 0,
            extensions: extensions.to_vec(),
        };
        let packages = installer.dependencies(
            root,
            manifest,
            old_lock.as_ref().map(|l| &l.packages),
            &directory.join("next"),
            &root.join(STORE),
        )?;
        install_checkpoint("staged")?;
        let text = toml::to_string_pretty(&Lockfile {
            format: 1,
            packages,
        })?;
        if text.len() > METADATA_LIMIT
            || new_manifest
                .as_ref()
                .is_some_and(|text| text.len() > METADATA_LIMIT)
        {
            return Err(fail("package metadata size limit exceeded"));
        }
        journal_file(&directory, "old.manifest", &old_manifest)?;
        if let Some(bytes) = &old_lock_bytes {
            journal_file(&directory, "old.lock", bytes)?;
        }
        journal_file(&directory, "next.lock", text.as_bytes())?;
        if let Some(text) = &new_manifest {
            journal_file(&directory, "next.manifest", text.as_bytes())?;
        }
        install_checkpoint("metadata-staged")?;
        let journal = InstallJournal {
            format: 1,
            had_store,
            old_lock: old_lock_bytes.as_deref().map(digest),
            old_manifest: digest(&old_manifest),
            next_lock: digest(text.as_bytes()),
            next_manifest: new_manifest.as_ref().map(|text| digest(text.as_bytes())),
        };
        journal_file(&directory, "ready", &serde_json::to_vec(&journal)?)?;
        install_checkpoint("ready")?;
        if had_store {
            fs::rename(root.join(STORE), directory.join("previous"))?;
        }
        install_checkpoint("previous-moved")?;
        fs::rename(directory.join("next"), root.join(STORE))?;
        install_checkpoint("next-published")?;
        writable_metadata(&root.join(LOCK))?;
        write_atomic(&root.join(LOCK), text.as_bytes(), &directory)?;
        install_checkpoint("lock-published")?;
        if let Some(text) = &new_manifest {
            writable_metadata(&root.join(MANIFEST))?;
            write_atomic(&root.join(MANIFEST), text.as_bytes(), &directory)?;
        }
        install_checkpoint("manifest-published")?;
        journal_file(&directory, "committed", b"SCRPKG-COMMIT-1\n")?;
        install_checkpoint("committed")?;
        finish_install(root)
    })();
    if result.is_err() {
        recover_install(root).map_err(|_| fail("package installation recovery failed; transaction retained; run 'scripta install' to retry recovery"))?;
    }
    result
}

impl Installer<'_> {
    fn dependencies(
        &mut self,
        source_root: &Path,
        manifest: &Manifest,
        locked: Option<&BTreeMap<String, Locked>>,
        dest: &Path,
        installed: &Path,
    ) -> Result<BTreeMap<String, Locked>> {
        fs::create_dir_all(dest)?;
        let mut result = BTreeMap::new();
        for (name, dep) in &manifest.dependencies {
            self.count += 1;
            if self.count > 256 || self.active.len() >= 32 {
                return Err(fail("dependency graph exceeds 256 packages or 32 levels"));
            }
            let pin = if self.update {
                None
            } else {
                locked
                    .and_then(|l| l.get(name))
                    .filter(|l| l.source == *dep)
            };
            let destination = package_directory(dest, name);
            let old = package_directory(installed, name);
            // Only fetches need an external clone directory. Local/reused
            // sources must not leave unused global TempDirs on forced exit.
            let mut source_temp = None;
            let (source, commit, identity) = if self.reuse_installed {
                let pin = pin.ok_or_else(|| {
                    fail(format!(
                        "{name}: no matching lock entry; run 'scripta install' first"
                    ))
                })?;
                if checksum(&old)? != pin.checksum {
                    return Err(fail(format!(
                        "{name}: installed checksum mismatch; run 'scripta install' first"
                    )));
                }
                let identity = format!("installed:{}", fs::canonicalize(&old)?.display());
                (old.clone(), pin.commit.clone(), identity)
            } else if let Some(path) = &dep.path {
                let source = fs::canonicalize(source_root.join(path))?;
                let identity = format!("path:{}", source.display());
                (source, None, identity)
            } else if let Some(pin) =
                pin.filter(|p| old.is_dir() && checksum(&old).is_ok_and(|c| c == p.checksum))
            {
                let commit = pin
                    .commit
                    .clone()
                    .ok_or_else(|| fail("Git lock entry has no commit"))?;
                let identity = format!("git:{}@{commit}", dep.git.as_ref().unwrap());
                (old.clone(), Some(commit), identity)
            } else {
                if self.offline {
                    return Err(fail(format!(
                        "{name} is not installed with its locked checksum; offline installation cannot fetch Git packages"
                    )));
                }
                let temp = source_temp.insert(git_temporary()?);
                let repo = temp.path().join("repo");
                let url = dep.git.as_ref().unwrap();
                // Relative Git paths in hand-written manifests use the manifest directory.
                let url = if source_root.join(url).is_dir() {
                    local_git_path(&source_root.join(url))?
                } else {
                    url.clone()
                };
                git(
                    None,
                    &[
                        "clone",
                        "--quiet",
                        "--no-checkout",
                        "--no-hardlinks",
                        "--",
                        &url,
                        &git_clone_destination(&repo)?,
                    ],
                )?;
                let reference = if let Some(pin) = pin {
                    pin.commit
                        .clone()
                        .ok_or_else(|| fail("Git lock entry has no commit"))?
                } else if let Some(rev) = &dep.rev {
                    rev.clone()
                } else {
                    let req = VersionReq::parse(dep.version.as_ref().unwrap())?;
                    let tags = git(Some(&repo), &["tag", "--list"])?;
                    let mut candidates: Vec<_> = tags
                        .lines()
                        .filter_map(|tag| {
                            Version::parse(tag.strip_prefix('v').unwrap_or(tag))
                                .ok()
                                .filter(|v| req.matches(v))
                                .map(|v| (v, tag.to_owned()))
                        })
                        .collect();
                    candidates.sort();
                    candidates
                        .pop()
                        .ok_or_else(|| fail(format!("{name}: no Git version tag matches {req}")))?
                        .1
                };
                let commit = git(
                    Some(&repo),
                    &[
                        "rev-parse",
                        "--verify",
                        "--end-of-options",
                        &format!("{reference}^{{commit}}"),
                    ],
                )?
                .trim()
                .to_owned();
                if !is_commit(&commit) {
                    return Err(fail("Git returned an invalid commit ID"));
                }
                git(
                    Some(&repo),
                    &[
                        "-c",
                        "advice.detachedHead=false",
                        "checkout",
                        "--quiet",
                        "--detach",
                        &commit,
                        "--",
                    ],
                )?;
                let identity = format!("git:{}@{commit}", dep.git.as_ref().unwrap());
                (repo, Some(commit), identity)
            };
            if !self.active.insert(identity.clone()) {
                return Err(fail(format!("circular package dependency at {name}")));
            }
            let package_manifest = read_manifest(&source)?;
            let package = package_manifest
                .package
                .as_ref()
                .ok_or_else(|| fail(format!("{name}: dependency needs a [package] section")))?;
            if package.name != *name {
                return Err(fail(format!(
                    "{name}: package declares name '{}'",
                    package.name
                )));
            }
            let version = Version::parse(&package.version)?;
            if let Some(req) = &dep.version
                && !VersionReq::parse(req)?.matches(&version)
            {
                return Err(fail(format!(
                    "{name}: package version {version} does not satisfy {req}"
                )));
            }
            let digest = checksum(&source)?;
            if let Some(pin) = pin {
                if digest != pin.checksum || package.version != pin.version || commit != pin.commit
                {
                    return Err(fail(format!(
                        "{name}: locked package content changed; use 'scripta update' to accept new content"
                    )));
                }
                if !lock_matches(&package_manifest, &pin.dependencies) {
                    return Err(fail(format!("{name}: invalid transitive lock entries")));
                }
            }
            if !self.reuse_installed {
                requirements::check(&package_manifest, &self.extensions)?;
            }
            copy_tree(&source, &destination)?;
            if checksum(&destination)? != digest {
                return Err(fail(format!(
                    "{name}: source changed during installation; retry"
                )));
            }
            // Requirements must describe the snapshot actually being installed,
            // not a manifest that changed between metadata parsing and hashing.
            if toml::to_string(&read_manifest(&destination)?)?
                != toml::to_string(&package_manifest)?
            {
                return Err(fail(format!(
                    "{name}: manifest changed during installation; retry"
                )));
            }
            if !destination.join(&package.entry).is_file() {
                return Err(fail(format!(
                    "{name}: entry '{}' is missing",
                    package.entry
                )));
            }
            let children = self.dependencies(
                &source,
                &package_manifest,
                pin.map(|p| &p.dependencies),
                &destination.join(STORE),
                &old.join(STORE),
            )?;
            result.insert(
                name.clone(),
                Locked {
                    source: dep.clone(),
                    version: package.version.clone(),
                    commit,
                    checksum: digest,
                    dependencies: children,
                },
            );
            self.active.remove(&identity);
        }
        Ok(result)
    }
}
fn is_commit(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|c| c.is_ascii_hexdigit())
}
fn git_temporary() -> Result<scr_stdlib::filesystem::OwnedTemporary> {
    let parent = match git_supervision::temporary_parent()? {
        Some(parent) => parent,
        None => fs::canonicalize(std::env::temp_dir())?,
    };
    scr_stdlib::filesystem::OwnedTemporary::create(&parent, true).map_err(Into::into)
}
fn git(root: Option<&Path>, args: &[&str]) -> Result<String> {
    validate_git_arguments(args)?;
    let args = args.iter().map(|arg| (*arg).to_owned()).collect::<Vec<_>>();
    let bytes = match git_supervision::request(root, &args) {
        Some(result) => result?,
        None => git_supervision::run_git(
            root,
            &args,
            None,
            &std::sync::atomic::AtomicBool::new(false),
        )?,
    };
    String::from_utf8(bytes).map_err(|_| fail("Git output is not UTF-8"))
}
fn validate_git_arguments(args: &[&str]) -> Result<()> {
    let bytes = args
        .iter()
        .try_fold(0usize, |total, arg| total.checked_add(arg.len()));
    if args.is_empty() || args.len() > 256 || bytes.is_none_or(|bytes| bytes > 1024 * 1024) {
        return Err(fail("Git arguments exceed 256 entries or 1 MiB"));
    }
    Ok(())
}

pub(crate) fn execute_in_cli(
    args: &[std::ffi::OsString],
    cwd: &Path,
    extensions: &[crate::extensions::ExtensionInfo],
) -> Result<String> {
    git_supervision::scope(|| execute_with_extensions(args, cwd, extensions))
}
pub(crate) fn git_worker(executor: Option<PathBuf>) -> std::process::ExitCode {
    git_supervision::worker(executor)
}

// The CLI opts into re-execution explicitly; an arbitrary embedding executable
// must never be guessed to support these private worker modes.
mod git_supervision {
    use super::*;
    use process_wrap::std::{StdChildWrapper, StdCommandWrap};
    use std::{
        cell::RefCell,
        io::{Seek, SeekFrom},
        process::{Child, ChildStdin, ExitCode, Stdio},
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc::{self, Receiver, RecvTimeoutError},
        },
        time::{Duration, Instant},
    };
    const META_LIMIT: usize = 1024 * 1024;
    pub(super) const OUTPUT_LIMIT: usize = 4 * 1024 * 1024;
    const POLL: Duration = Duration::from_millis(5);
    type Reply = (Message, Vec<u8>);
    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Request {
        version: u32,
        root: Option<PathBuf>,
        args: Vec<String>,
    }
    #[derive(Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    enum Message {
        Ready { version: u32, root: PathBuf },
        Output { error: Option<String> },
        Stopped { error: Option<String> },
    }
    fn read_frame(input: &mut impl Read, limit: usize) -> Result<Option<Vec<u8>>> {
        let mut header = [0; 4];
        if input.read(&mut header[..1])? == 0 {
            return Ok(None);
        }
        input.read_exact(&mut header[1..])?;
        let len = u32::from_be_bytes(header) as usize;
        if len > limit {
            return Err(fail("Git protocol frame exceeds its limit"));
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(len)
            .map_err(|_| fail("Git protocol allocation failed"))?;
        bytes.resize(len, 0);
        input.read_exact(&mut bytes)?;
        Ok(Some(bytes))
    }
    fn write_frame(output: &mut impl Write, bytes: &[u8], limit: usize) -> Result<()> {
        if bytes.len() > limit {
            return Err(fail("Git protocol frame exceeds its limit"));
        }
        output.write_all(&(bytes.len() as u32).to_be_bytes())?;
        output.write_all(bytes)?;
        output.flush()?;
        Ok(())
    }
    fn send_reply(output: &mut impl Write, message: &Message, bytes: &[u8]) -> Result<()> {
        write_frame(output, &serde_json::to_vec(message)?, META_LIMIT)?;
        write_frame(output, bytes, OUTPUT_LIMIT)
    }
    fn replies(mut input: impl Read + Send + 'static) -> Receiver<Reply> {
        let (send, receive) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let _ = (|| -> Result<()> {
                while let Some(bytes) = read_frame(&mut input, META_LIMIT)? {
                    let message = serde_json::from_slice(&bytes)?;
                    let bytes = read_frame(&mut input, OUTPUT_LIMIT)?
                        .ok_or_else(|| fail("incomplete Git reply"))?;
                    if send.send((message, bytes)).is_err() {
                        break;
                    }
                }
                Ok(())
            })();
        });
        receive
    }
    fn requests(dead: Arc<AtomicBool>, invalid: Arc<AtomicBool>) -> Receiver<Request> {
        let (send, receive) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let result = (|| -> Result<()> {
                let mut input = io::stdin().lock();
                while let Some(bytes) = read_frame(&mut input, META_LIMIT)? {
                    let request: Request =
                        serde_json::from_slice(&bytes).map_err(|_| fail("invalid Git request"))?;
                    if request.version != 1 || request.args.is_empty() || request.args.len() > 256 {
                        return Err(fail("invalid Git argument count"));
                    }
                    send.try_send(request)
                        .map_err(|_| fail("unexpected pipelined Git request"))?;
                }
                Ok(())
            })();
            if result.is_err() {
                invalid.store(true, Ordering::Release);
            }
            dead.store(true, Ordering::Release);
        });
        receive
    }
    struct DirectChild {
        child: Child,
        finished: bool,
    }
    impl Drop for DirectChild {
        fn drop(&mut self) {
            if !self.finished {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }
    }
    fn capture(file: &mut File) -> Result<Vec<u8>> {
        let len = file.metadata()?.len();
        if len > OUTPUT_LIMIT as u64 {
            return Err(fail("Git output exceeds 4 MiB per stream"));
        }
        let mut bytes = Vec::new();
        bytes
            .try_reserve_exact(len as usize)
            .map_err(|_| fail("Git output allocation failed"))?;
        file.seek(SeekFrom::Start(0))?;
        file.take(OUTPUT_LIMIT as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > OUTPUT_LIMIT {
            return Err(fail("Git output exceeds 4 MiB per stream"));
        }
        Ok(bytes)
    }
    pub(super) fn run_git(
        root: Option<&Path>,
        args: &[String],
        parent: Option<&Path>,
        dead: &AtomicBool,
    ) -> Result<Vec<u8>> {
        if dead.load(Ordering::Acquire) {
            return Err(fail("Git owner disconnected"));
        }
        let parent = match parent {
            Some(parent) => parent.to_owned(),
            None => fs::canonicalize(std::env::temp_dir())?,
        };
        let hooks = scr_stdlib::filesystem::OwnedTemporary::create(&parent, true)?;
        let mut stdout = tempfile::tempfile_in(&parent)?;
        let mut stderr = tempfile::tempfile_in(&parent)?;
        let mut command = Command::new("git");
        command
            .env("GIT_TERMINAL_PROMPT", "0")
            .args(["-c", "core.autocrlf=false", "-c", "core.eol=lf", "-c"])
            .arg(format!("core.hooksPath={}", hooks.path().display()))
            .stdin(Stdio::null())
            .stdout(Stdio::from(stdout.try_clone()?))
            .stderr(Stdio::from(stderr.try_clone()?));
        if let Some(root) = root {
            command.arg("-C").arg(root);
        }
        let child = command
            .args(args)
            .spawn()
            .map_err(|_| fail("cannot run Git (install Git to use Git packages)"))?;
        let mut child = DirectChild {
            child,
            finished: false,
        };
        let status = loop {
            if dead.load(Ordering::Acquire) {
                return Err(fail("Git owner disconnected"));
            }
            if stdout.metadata()?.len() > OUTPUT_LIMIT as u64
                || stderr.metadata()?.len() > OUTPUT_LIMIT as u64
            {
                return Err(fail("Git output exceeds 4 MiB per stream"));
            }
            if let Some(status) = child.child.try_wait()? {
                child.finished = true;
                break status;
            }
            std::thread::sleep(POLL);
        };
        let bytes = capture(&mut stdout)?;
        let diagnostic = capture(&mut stderr)?;
        if !status.success() {
            // Bound diagnostics separately from capture and never echo credential
            // shaped output or authenticated URLs through the embedding API.
            let diagnostic = String::from_utf8_lossy(&diagnostic);
            let known_credential = args.iter().any(|arg| {
                arg.split_once("://")
                    .and_then(|(_, authority)| authority.split_once('@'))
                    .map(|(userinfo, _)| {
                        userinfo
                            .split_once(':')
                            .map_or(userinfo, |(_, password)| password)
                    })
                    .is_some_and(|secret| !secret.is_empty() && diagnostic.contains(secret))
            });
            let mut diagnostic = if known_credential {
                "[REDACTED]".into()
            } else {
                scr_diagnostics::redact_text(diagnostic.trim(), &[])
            };
            let mut end = diagnostic.len().min(16 * 1024);
            while !diagnostic.is_char_boundary(end) {
                end -= 1;
            }
            diagnostic.truncate(end);
            return Err(fail(format!("Git failed: {diagnostic}")));
        }
        Ok(bytes)
    }
    struct Executor {
        child: Box<dyn StdChildWrapper>,
        input: Option<ChildStdin>,
        receive: Receiver<Reply>,
        stopped: bool,
    }
    #[cfg(unix)]
    fn storage_operation<T>(
        dead: &AtomicBool,
        operation: impl FnMut() -> io::Result<T>,
    ) -> Result<T> {
        storage_retry(dead, false, operation)
    }
    #[cfg(unix)]
    fn storage_retry<T>(
        dead: &AtomicBool,
        admitting: bool,
        mut operation: impl FnMut() -> io::Result<T>,
    ) -> Result<T> {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if dead.load(Ordering::Acquire) {
                return Err(fail("Git owner disconnected"));
            }
            match operation() {
                Ok(value) => return Ok(value),
                Err(error)
                    if (error.kind() == io::ErrorKind::WouldBlock
                        || (admitting
                            && matches!(
                                error.kind(),
                                io::ErrorKind::NotFound | io::ErrorKind::InvalidData
                            )))
                        && Instant::now() < deadline =>
                {
                    std::thread::sleep(POLL)
                }
                Err(error) => return Err(error.into()),
            }
        }
    }
    struct Storage {
        #[cfg(unix)]
        registry: scr_stdlib::filesystem::temporary_recovery::Registry,
        #[cfg(unix)]
        owner: Option<scr_stdlib::filesystem::temporary_recovery::Owner>,
        #[cfg(unix)]
        generation: String,
        #[cfg(unix)]
        path: PathBuf,
        #[cfg(unix)]
        exposed: bool,
        #[cfg(not(unix))]
        root: scr_stdlib::filesystem::OwnedTemporary,
    }
    #[cfg(unix)]
    fn join_storage(
        root: &Path,
        dead: &AtomicBool,
    ) -> Result<scr_stdlib::filesystem::temporary_recovery::WorkerLease> {
        use scr_stdlib::filesystem::temporary_recovery::Registry;
        let generation = root
            .parent()
            .ok_or_else(|| fail("invalid Git storage path"))?;
        if root.file_name().is_none_or(|name| name != "payload") {
            return Err(fail("invalid Git storage path"));
        }
        let name = generation
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| fail("invalid Git storage generation"))?;
        let directory = generation
            .parent()
            .ok_or_else(|| fail("invalid Git storage domain"))?;
        let registry = storage_operation(dead, || Registry::open_for_current_user(directory))?;
        storage_operation(dead, || {
            registry.join_worker(name)?.ok_or_else(|| {
                io::Error::new(io::ErrorKind::WouldBlock, "Git storage is being recovered")
            })
        })
    }
    impl Storage {
        fn create(parent: &Path, dead: &AtomicBool) -> Result<Self> {
            #[cfg(unix)]
            {
                use scr_stdlib::filesystem::temporary_recovery::{Registry, State};
                let registry = storage_retry(dead, true, || {
                    Registry::open_or_create_for_current_user(parent, "git-recovery")
                })?;
                // Keep a backlog of small abandoned generations from consuming
                // the entire readiness timeout. Remaining evidence stays owned.
                let mut recovered = 0;
                let mut retained = 0;
                let mut report = |generation: &str| {
                    retained += 1;
                    if retained <= 8 {
                        eprintln!(
                            "Git temporary storage retained for diagnosis or unconfirmed writer shutdown: {generation}"
                        );
                    }
                };
                for generation in storage_operation(dead, || registry.generations())? {
                    if dead.load(Ordering::Acquire) {
                        return Err(fail("Git owner disconnected"));
                    }
                    if recovered == 16 {
                        break;
                    }
                    let claim = match registry.try_claim(&generation) {
                        Ok(None) => continue,
                        Ok(Some(claim)) => claim,
                        Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
                        Err(_) => {
                            report(&generation);
                            continue;
                        }
                    };
                    if !matches!(
                        claim.state(),
                        State::Ready | State::CleanupEligible | State::Cleaning
                    ) {
                        report(&generation);
                        continue;
                    }
                    let mut claim = claim;
                    let cleanup = claim
                        .begin_managed_recovery()
                        .and_then(|()| claim.cleanup_managed_directory())
                        .and_then(|()| claim.retire());
                    if cleanup.is_err() {
                        report(&generation);
                    } else {
                        recovered += 1;
                    }
                }
                if retained > 8 {
                    eprintln!(
                        "Additional Git temporary records retained: {}",
                        retained - 8
                    );
                }
                let mut owner = storage_operation(dead, || registry.reserve())?;
                let generation = owner.generation().to_owned();
                let path = owner.create_managed_directory()?;
                Ok(Self {
                    registry,
                    owner: Some(owner),
                    generation,
                    path,
                    exposed: false,
                })
            }
            #[cfg(not(unix))]
            {
                let _ = dead;
                Ok(Self {
                    root: scr_stdlib::filesystem::OwnedTemporary::create(parent, true)?,
                })
            }
        }
        fn path(&self) -> &Path {
            #[cfg(unix)]
            {
                &self.path
            }
            #[cfg(not(unix))]
            {
                self.root.path()
            }
        }
        fn expose(&mut self) -> Result<()> {
            #[cfg(unix)]
            if !self.exposed {
                self.owner
                    .as_mut()
                    .ok_or_else(|| fail("Git temporary owner is closed"))?
                    .expose_writers()?;
                self.exposed = true;
            }
            Ok(())
        }
        fn close(&mut self) -> Result<()> {
            #[cfg(unix)]
            {
                let alive = AtomicBool::new(false);
                if let Some(owner) = &mut self.owner {
                    storage_operation(&alive, || owner.confirm_shutdown())?;
                }
                self.owner.take();
                storage_operation(&alive, || {
                    if let Some(mut claim) = self.registry.try_claim(&self.generation)? {
                        claim.begin_cleanup()?;
                        claim.cleanup_managed_directory()?;
                        return claim.retire();
                    }
                    if !self.registry.generations()?.contains(&self.generation) {
                        return Ok(());
                    }
                    Err(io::Error::new(
                        io::ErrorKind::WouldBlock,
                        "Git temporary cleanup is busy",
                    ))
                })
            }
            #[cfg(not(unix))]
            {
                self.root.close().map_err(Into::into)
            }
        }
    }
    impl Executor {
        fn start(root: &Path) -> Result<Self> {
            let mut command = Command::new(std::env::current_exe()?);
            command
                .arg("__package-git-executor")
                .arg(root)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit());
            let mut command = StdCommandWrap::from(command);
            command.wrap(crate::testing::SetupCleanup);
            #[cfg(unix)]
            command.wrap(process_wrap::std::ProcessGroup::leader());
            #[cfg(windows)]
            command.wrap(process_wrap::std::JobObject);
            let mut child = command.spawn()?;
            let input = child.stdin().take();
            let receive = replies(child.stdout().take().unwrap());
            Ok(Self {
                child,
                input,
                receive,
                stopped: false,
            })
        }
        fn stop(&mut self) -> Result<()> {
            if !self.stopped {
                // Never poll/reap this persistent group leader before signalling
                // the group: retaining the child prevents PID/group-ID reuse.
                self.child.start_kill()?;
                self.child.inner_mut().wait()?;
                self.input.take();
                self.stopped = true;
            }
            Ok(())
        }
    }
    impl Drop for Executor {
        fn drop(&mut self) {
            let _ = self.stop();
        }
    }
    fn next_reply(receive: &Receiver<Reply>, dead: &AtomicBool) -> Result<Reply> {
        loop {
            if dead.load(Ordering::Acquire) {
                return Err(fail("Git owner disconnected"));
            }
            match receive.recv_timeout(POLL) {
                Ok(reply) => return Ok(reply),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(fail("Git executor disconnected"));
                }
            }
        }
    }
    fn executor(root: &Path) -> Result<()> {
        let dead = Arc::new(AtomicBool::new(false));
        let invalid = Arc::new(AtomicBool::new(false));
        let receive = requests(dead.clone(), invalid.clone());
        #[cfg(unix)]
        let _storage = join_storage(root, &dead)?;
        let mut output = io::stdout().lock();
        send_reply(
            &mut output,
            &Message::Ready {
                version: 1,
                root: root.into(),
            },
            &[],
        )?;
        while let Ok(request) = receive.recv() {
            if dead.load(Ordering::Acquire) {
                break;
            }
            let (error, bytes) =
                match run_git(request.root.as_deref(), &request.args, Some(root), &dead) {
                    Ok(bytes) => (None, bytes),
                    Err(error) => (Some(error.to_string()), vec![]),
                };
            send_reply(&mut output, &Message::Output { error }, &bytes)?;
            // Remain alive between requests, including after an error, so the
            // supervisor retains a stable process-group owner until cleanup.
        }
        if invalid.load(Ordering::Acquire) {
            return Err(fail("invalid Git request"));
        }
        Ok(())
    }
    fn supervisor() -> Result<()> {
        let dead = Arc::new(AtomicBool::new(false));
        let invalid = Arc::new(AtomicBool::new(false));
        let receive = requests(dead.clone(), invalid.clone());
        let parent = std::env::temp_dir();
        if parent.to_str().is_none() {
            return Err(fail("Git temporary paths must be UTF-8"));
        }
        // The host's configured parent can be a link (including macOS /tmp).
        // Resolve it once; owned roots themselves keep no-follow identity checks.
        let parent = fs::canonicalize(parent)?;
        if parent.to_str().is_none() {
            return Err(fail("Git temporary paths must be UTF-8"));
        }
        let mut root = Storage::create(&parent, &dead)?;
        if root.path().to_str().is_none() {
            return Err(fail("Git temporary paths must be UTF-8"));
        }
        let mut executor = Executor::start(root.path())?;
        let mut output = io::stdout().lock();
        let result = (|| -> Result<()> {
            match next_reply(&executor.receive, &dead)? {
                (
                    Message::Ready {
                        version: 1,
                        root: child,
                    },
                    bytes,
                ) if child == root.path() && bytes.is_empty() => {}
                _ => return Err(fail("invalid Git executor startup")),
            }
            send_reply(
                &mut output,
                &Message::Ready {
                    version: 1,
                    root: root.path().into(),
                },
                &[],
            )?;
            while let Ok(request) = receive.recv() {
                if dead.load(Ordering::Acquire) {
                    break;
                }
                root.expose()?;
                write_frame(
                    executor.input.as_mut().unwrap(),
                    &serde_json::to_vec(&request)?,
                    META_LIMIT,
                )?;
                let (message, bytes) = next_reply(&executor.receive, &dead)?;
                let failed = matches!(&message, Message::Output { error: Some(_) });
                if !matches!(message, Message::Output { .. }) {
                    return Err(fail("invalid Git executor reply"));
                }
                send_reply(&mut output, &message, &bytes)?;
                if failed {
                    break;
                }
            }
            if invalid.load(Ordering::Acquire) {
                return Err(fail("invalid Git request"));
            }
            Ok(())
        })();
        let stopped = executor.stop();
        let retained_path = root.path().to_owned();
        let cleanup = if stopped.is_ok() {
            root.close()
        } else {
            // This helper exits immediately after reporting failure. Retain the
            // directory if stopping its writers could not be established.
            std::mem::forget(root);
            Err(fail(
                "cannot stop Git process group; temporary storage retained",
            ))
        };
        let error = cleanup.err().map(|error| {
            format!(
                "Git temporary cleanup failed; storage retained: {}: {error}",
                retained_path.display(),
            )
        });
        let _ = send_reply(
            &mut output,
            &Message::Stopped {
                error: error.clone(),
            },
            &[],
        );
        if let Some(error) = error {
            return Err(fail(error));
        }
        if dead.load(Ordering::Acquire) && !invalid.load(Ordering::Acquire) {
            Ok(())
        } else {
            result
        }
    }
    pub(super) fn worker(root: Option<PathBuf>) -> ExitCode {
        let result = match root {
            Some(root) => executor(&root),
            None => supervisor(),
        };
        match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{}", scr_diagnostics::redact_text(&error.to_string(), &[]));
                ExitCode::from(1)
            }
        }
    }
    struct Client {
        child: Child,
        input: Option<ChildStdin>,
        receive: Receiver<Reply>,
        root: PathBuf,
        #[cfg(unix)]
        storage: Option<scr_stdlib::filesystem::temporary_recovery::WorkerLease>,
        closed: bool,
    }
    impl Client {
        fn start() -> Result<Self> {
            let mut command = Command::new(std::env::current_exe()?);
            command
                .arg("__package-git-supervisor")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit());
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                command.process_group(0);
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                command.creation_flags(0x0000_0200); /* CREATE_NEW_PROCESS_GROUP */
            }
            let mut child = command.spawn()?;
            let input = child.stdin.take();
            let receive = replies(child.stdout.take().unwrap());
            let mut client = Self {
                child,
                input,
                receive,
                root: PathBuf::new(),
                #[cfg(unix)]
                storage: None,
                closed: false,
            };
            match client.receive.recv_timeout(Duration::from_secs(30)) {
                Ok((Message::Ready { version: 1, root }, bytes)) if bytes.is_empty() => {
                    #[cfg(unix)]
                    {
                        client.storage = Some(join_storage(&root, &AtomicBool::new(false))?);
                    }
                    client.root = root;
                    Ok(client)
                }
                _ => Err(fail("cannot start Git supervisor")),
            }
        }
        fn request(&mut self, root: Option<&Path>, args: &[String]) -> Result<Vec<u8>> {
            let request = Request {
                version: 1,
                root: root.map(Path::to_owned),
                args: args.into(),
            };
            write_frame(
                self.input
                    .as_mut()
                    .ok_or_else(|| fail("Git supervisor is closed"))?,
                &serde_json::to_vec(&request)?,
                META_LIMIT,
            )?;
            match self
                .receive
                .recv()
                .map_err(|_| fail("Git supervisor disconnected"))?
            {
                (Message::Output { error: None }, bytes) => Ok(bytes),
                (Message::Output { error: Some(error) }, _) => Err(fail(error)),
                _ => Err(fail("unexpected Git supervisor reply")),
            }
        }
        fn close(&mut self) -> Result<()> {
            if self.closed {
                return Ok(());
            }
            #[cfg(unix)]
            self.storage.take();
            self.input.take();
            let acknowledged = self.receive.recv_timeout(Duration::from_secs(10));
            let start = Instant::now();
            let status = loop {
                if let Some(status) = self.child.try_wait()? {
                    break status;
                }
                if start.elapsed() > Duration::from_secs(10) {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    self.closed = true;
                    return Err(fail("Git supervisor did not stop; cleanup is unconfirmed"));
                }
                std::thread::sleep(POLL);
            };
            self.closed = true;
            match acknowledged {
                Ok((Message::Stopped { error: None }, bytes))
                    if bytes.is_empty() && status.success() =>
                {
                    Ok(())
                }
                Ok((Message::Stopped { error: Some(error) }, _)) => Err(fail(error)),
                _ => Err(fail("Git supervisor cleanup was not confirmed")),
            }
        }
    }
    impl Drop for Client {
        fn drop(&mut self) {
            let _ = self.close();
        }
    }
    #[derive(Default)]
    struct LazyClient {
        client: Option<Client>,
    }
    impl LazyClient {
        fn get(&mut self) -> Result<&mut Client> {
            if self.client.is_none() {
                self.client = Some(Client::start()?);
            }
            Ok(self.client.as_mut().unwrap())
        }
    }
    thread_local! { static CLI: RefCell<Option<LazyClient>> = const { RefCell::new(None) }; }
    struct Scope;
    impl Drop for Scope {
        fn drop(&mut self) {
            CLI.with(|slot| slot.borrow_mut().take());
        }
    }
    pub(super) fn scope(action: impl FnOnce() -> Result<String>) -> Result<String> {
        CLI.with(|slot| {
            if slot.borrow().is_some() {
                return Err(fail("package Git scope is already active"));
            }
            *slot.borrow_mut() = Some(LazyClient::default());
            Ok(())
        })?;
        let _scope = Scope;
        let result = action();
        let cleanup = CLI.with(|slot| {
            let mut context = slot.borrow_mut().take().unwrap();
            context.client.as_mut().map_or(Ok(()), Client::close)
        });
        match (result, cleanup) {
            (Ok(message), Ok(())) => Ok(message),
            (Err(error), Ok(())) => Err(error),
            (_, Err(error)) => Err(error),
        }
    }
    pub(super) fn temporary_parent() -> Result<Option<PathBuf>> {
        CLI.with(|slot| {
            slot.borrow_mut()
                .as_mut()
                .map(|context| context.get().map(|client| client.root.clone()))
                .transpose()
        })
    }
    pub(super) fn request(root: Option<&Path>, args: &[String]) -> Option<Result<Vec<u8>>> {
        CLI.with(|slot| {
            slot.borrow_mut()
                .as_mut()
                .map(|context| context.get().and_then(|client| client.request(root, args)))
        })
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn protocol_limits_and_every_truncation_fail_before_unbounded_allocation() {
            let mut wire = Vec::new();
            write_frame(&mut wire, b"12345678", 8).unwrap();
            assert_eq!(
                read_frame(&mut io::Cursor::new(&wire), 8).unwrap(),
                Some(b"12345678".to_vec())
            );
            assert!(read_frame(&mut io::Cursor::new(&wire), 7).is_err());
            assert!(read_frame(&mut io::Cursor::new(u32::MAX.to_be_bytes()), META_LIMIT).is_err());
            for len in 1..wire.len() {
                assert!(read_frame(&mut io::Cursor::new(&wire[..len]), 8).is_err());
            }
            assert!(read_frame(&mut io::empty(), 8).unwrap().is_none());
            let mut output = Vec::new();
            assert!(write_frame(&mut output, b"123456789", 8).is_err());
            assert!(output.is_empty());
        }
        #[test]
        fn argument_budgets_are_checked_before_cloning_or_spawning() {
            let exact = "x".repeat(1024 * 1024);
            assert!(validate_git_arguments(&[&exact]).is_ok());
            assert!(validate_git_arguments(&[&exact, "x"]).is_err());
            assert!(validate_git_arguments(&vec!["x"; 256]).is_ok());
            assert!(validate_git_arguments(&vec!["x"; 257]).is_err());
            assert!(validate_git_arguments(&[]).is_err());
        }
        #[test]
        fn capture_accepts_exact_limit_and_rejects_plus_one_without_partial_result() {
            let mut file = tempfile::tempfile().unwrap();
            file.set_len(OUTPUT_LIMIT as u64).unwrap();
            assert_eq!(capture(&mut file).unwrap().len(), OUTPUT_LIMIT);
            file.set_len(OUTPUT_LIMIT as u64 + 1).unwrap();
            assert!(
                capture(&mut file)
                    .unwrap_err()
                    .to_string()
                    .contains("4 MiB")
            );
        }
        #[test]
        fn lazy_cli_scope_clears_after_errors_and_unwind_without_assuming_an_embedding_host() {
            assert_eq!(
                scope(|| {
                    CLI.with(|slot| assert!(slot.borrow().as_ref().unwrap().client.is_none()));
                    assert!(scope(|| Ok("nested".into())).is_err());
                    Ok("local".into())
                })
                .unwrap(),
                "local"
            );
            assert!(
                scope(|| Err(fail("original")))
                    .unwrap_err()
                    .to_string()
                    .contains("original")
            );
            let unwind = std::panic::catch_unwind(|| scope(|| panic!("injected scope unwind")));
            assert!(unwind.is_err());
            CLI.with(|slot| assert!(slot.borrow().is_none()));
        }
    }
}

// Deterministic content identity, independent of timestamps, file modes and host
// path separators. Links and special files are rejected rather than followed.
fn files(root: &Path) -> Result<Vec<(String, PathBuf)>> {
    files_checked(root, &mut || Ok(()))
}
fn files_checked(
    root: &Path,
    probe: &mut dyn FnMut() -> Result<()>,
) -> Result<Vec<(String, PathBuf)>> {
    fn visit(
        root: &Path,
        at: &Path,
        out: &mut Vec<(String, PathBuf)>,
        bytes: &mut u64,
        probe: &mut dyn FnMut() -> Result<()>,
    ) -> Result<()> {
        for entry in fs::read_dir(at)? {
            probe()?;
            let entry = entry?;
            let name = entry.file_name();
            if name.to_str().is_none_or(|s| s.contains('\\')) {
                return Err(fail("package filenames must be UTF-8 without backslashes"));
            }
            if matches!(
                name.to_str(),
                Some(".git" | ".scripta" | ".scripta-install.lock")
            ) {
                continue;
            }
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                return Err(fail(format!(
                    "package symlinks are unsupported: {}",
                    entry.path().display()
                )));
            }
            if kind.is_dir() {
                if entry.path().strip_prefix(root)?.components().count() > 64 {
                    return Err(fail("package directory depth exceeds 64 levels"));
                }
                visit(root, &entry.path(), out, bytes, probe)?;
            } else if kind.is_file() {
                *bytes = bytes
                    .checked_add(entry.metadata()?.len())
                    .ok_or_else(|| fail("package size overflow"))?;
                if *bytes > 64 * 1024 * 1024 || out.len() >= 10_000 {
                    return Err(fail("package exceeds 64 MiB or 10000 files"));
                }
                let path = entry.path();
                let relative = path
                    .strip_prefix(root)?
                    .to_str()
                    .ok_or_else(|| fail("package filenames must be UTF-8"))?
                    .replace('\\', "/");
                out.push((relative, path));
            } else {
                return Err(fail("package contains a special file"));
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    visit(root, root, &mut out, &mut 0, probe)?;
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}
fn checksum(root: &Path) -> Result<String> {
    checksum_checked(root, &mut || Ok(()))
}
fn checksum_checked(root: &Path, probe: &mut dyn FnMut() -> Result<()>) -> Result<String> {
    let mut hash = Sha256::new();
    for (name, path) in files_checked(root, probe)? {
        probe()?;
        let bytes = fs::read(path)?;
        hash.update((name.len() as u64).to_le_bytes());
        hash.update(name.as_bytes());
        hash.update((bytes.len() as u64).to_le_bytes());
        for chunk in bytes.chunks(64 * 1024) {
            probe()?;
            hash.update(chunk);
        }
    }
    Ok(format!("{:x}", hash.finalize()))
}
fn copy_tree(source: &Path, dest: &Path) -> Result<()> {
    fs::create_dir_all(dest)?;
    for (name, path) in files(source)? {
        let target = dest.join(name);
        fs::create_dir_all(target.parent().unwrap())?;
        fs::copy(path, target)?;
        install_checkpoint("copy-file")?;
    }
    Ok(())
}

/// Resolve a bare package name from the nearest manifest. Direct dependencies
/// are private to that manifest, preventing accidental access to a parent's deps.
pub fn resolve(base: &Path, name: &str) -> Result<Option<PathBuf>> {
    resolve_with_extensions(base, name, &crate::extensions::compiled())
}
/// Resolve using the metadata of the embedding host's actual registered extensions.
pub fn resolve_with_extensions(
    base: &Path,
    name: &str,
    extensions: &[crate::extensions::ExtensionInfo],
) -> Result<Option<PathBuf>> {
    resolve_checked(base, name, extensions, &mut || Ok(()))
}
fn resolve_checked(
    base: &Path,
    name: &str,
    extensions: &[crate::extensions::ExtensionInfo],
    probe: &mut dyn FnMut() -> Result<()>,
) -> Result<Option<PathBuf>> {
    if !valid_name(name) {
        return Ok(None);
    }
    let root = match project(base) {
        Ok(root) => root,
        Err(_) => return Ok(None),
    };
    let mut top = root.clone();
    while let Some(store) = installed_store(&top) {
        top = store
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| fail("invalid package layout"))?
            .to_owned();
    }
    let _lease = read_lease(&top)?;
    check_execution_checked(&root, extensions, probe)?;
    let manifest = read_manifest(&root)?;
    if !manifest.dependencies.contains_key(name) {
        verify_read_lease(&top, &_lease)?;
        return Ok(None);
    }
    let packages = installed_dependencies(&root, 0)?;
    let pin = &packages[name];
    let package_root = package_directory(&root.join(STORE), name);
    if checksum(&package_root)
        .map_err(|_| fail(format!("{name} is not installed; run 'scripta install'")))?
        != pin.checksum
    {
        return Err(fail(format!(
            "{name}: installed checksum mismatch; run 'scripta install'"
        )));
    }
    let package_manifest = read_manifest(&package_root)?;
    let package = package_manifest
        .package
        .ok_or_else(|| fail("installed package has no [package] section"))?;
    let entry = fs::canonicalize(package_root.join(package.entry))?;
    if !entry.starts_with(fs::canonicalize(&package_root)?) {
        return Err(fail("package entry escapes package directory"));
    }
    verify_read_lease(&top, &_lease)?;
    Ok(Some(entry))
}

/// Validate native requirements before executing a project. No Git, package
/// mutation, network or database work is performed. Standalone scripts are allowed.
pub fn check_execution(start: &Path) -> Result<()> {
    check_execution_with_extensions(start, &crate::extensions::compiled())
}
/// Hosts with a custom registration use the same metadata as their registration.
pub fn check_execution_with_extensions(
    start: &Path,
    extensions: &[crate::extensions::ExtensionInfo],
) -> Result<()> {
    check_execution_checked(start, extensions, &mut || Ok(()))
}
fn check_execution_checked(
    start: &Path,
    extensions: &[crate::extensions::ExtensionInfo],
    probe: &mut dyn FnMut() -> Result<()>,
) -> Result<()> {
    probe()?;
    let Some(root) = start.ancestors().find(|path| path.join(MANIFEST).is_file()) else {
        return Ok(());
    };
    let root = fs::canonicalize(root)?;
    let mut top = root.clone();
    // Entry paths inside a private installation still use the outer authoritative lock.
    for depth in 0..=32 {
        let Some(store) = installed_store(&top) else {
            break;
        };
        if depth == 32 {
            return Err(fail("installed dependency depth exceeded"));
        }
        top = store
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| fail("invalid package layout"))?
            .to_owned();
    }
    let _lease = read_lease(&top)?;
    let manifest = read_manifest(&top)?;
    requirements::check(&manifest, extensions)?;
    let packages = match read_lock(&top)? {
        Some(lock) if lock_matches(&manifest, &lock.packages) => lock.packages,
        None if manifest.dependencies.is_empty() => BTreeMap::new(),
        _ => {
            return Err(fail(
                "scripta.lock is missing or out of date; run 'scripta install'",
            ));
        }
    };
    check_installed_tree(&top, &manifest, &packages, extensions, 0, &mut 0, probe)?;
    if root != top {
        requirements::check(&read_manifest(&root)?, extensions)?;
    }
    verify_read_lease(&top, &_lease)
}
fn installed_store(root: &Path) -> Option<&Path> {
    root.ancestors().skip(1).find(|p| {
        p.file_name().is_some_and(|n| n == "packages")
            && p.parent()
                .is_some_and(|p| p.file_name().is_some_and(|n| n == ".scripta"))
    })
}
fn check_installed_tree(
    root: &Path,
    manifest: &Manifest,
    packages: &BTreeMap<String, Locked>,
    extensions: &[crate::extensions::ExtensionInfo],
    depth: usize,
    count: &mut usize,
    probe: &mut dyn FnMut() -> Result<()>,
) -> Result<()> {
    if depth > 32 || !lock_matches(manifest, packages) {
        return Err(fail(
            "invalid or oversized installed dependency graph; run 'scripta install'",
        ));
    }
    for (name, pin) in packages {
        probe()?;
        *count += 1;
        if *count > 256 || !valid_name(name) {
            return Err(fail("invalid or oversized installed dependency graph"));
        }
        let directory = package_directory(&root.join(STORE), name);
        if checksum_checked(&directory, probe)
            .map_err(|_| fail(format!("{name} is not installed; run 'scripta install'")))?
            != pin.checksum
        {
            return Err(fail(format!(
                "{name}: installed checksum mismatch; run 'scripta install'"
            )));
        }
        let child = read_manifest(&directory)?;
        let package = child
            .package
            .as_ref()
            .ok_or_else(|| fail("installed package has no [package] section"))?;
        if package.name != *name || package.version != pin.version {
            return Err(fail(format!(
                "{name}: installed package metadata differs from its lock entry"
            )));
        }
        requirements::check(&child, extensions)?;
        check_installed_tree(
            &directory,
            &child,
            &pin.dependencies,
            extensions,
            depth + 1,
            count,
            probe,
        )?;
    }
    Ok(())
}

type Cancellation = Option<std::sync::Arc<std::sync::atomic::AtomicBool>>;
fn cancelled(flag: &Cancellation) -> bool {
    flag.as_ref()
        .is_some_and(|f| f.load(std::sync::atomic::Ordering::Relaxed))
}
fn probe(flag: &Cancellation) -> Result<()> {
    if cancelled(flag) {
        Err(fail("package validation interrupted"))
    } else {
        Ok(())
    }
}
fn native_error(
    error: Box<dyn std::error::Error>,
    flag: &Cancellation,
) -> scr_runtime::NativeError {
    if cancelled(flag) {
        scr_runtime::NativeError::new("Interrupted", "package validation interrupted")
    } else {
        scr_runtime::NativeError::new("PackageError", error.to_string())
    }
}
// Walk the private installation layout back to the project's authoritative
// lockfile. Package-supplied lockfiles never override the root dependency graph.
fn installed_dependencies(root: &Path, depth: usize) -> Result<BTreeMap<String, Locked>> {
    if depth > 32 {
        return Err(fail("installed dependency depth exceeded"));
    }
    let packages = if let Some(store) = root.ancestors().skip(1).find(|p| {
        p.file_name().is_some_and(|n| n == "packages")
            && p.parent()
                .is_some_and(|p| p.file_name().is_some_and(|n| n == ".scripta"))
    }) {
        let parent = store
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| fail("invalid package layout"))?;
        let parent_dependencies = installed_dependencies(parent, depth + 1)?;
        let relative = root.strip_prefix(store)?;
        let relative = relative.strip_prefix(NAMESPACED).unwrap_or(relative);
        let name = relative
            .to_str()
            .ok_or_else(|| fail("invalid installed package name"))?
            .replace('\\', "/");
        if !valid_name(&name) {
            return Err(fail("invalid installed package name"));
        }
        let pin = parent_dependencies
            .get(&name)
            .ok_or_else(|| fail("package is absent from scripta.lock"))?;
        if checksum(root)? != pin.checksum {
            return Err(fail("installed package checksum mismatch"));
        }
        pin.dependencies.clone()
    } else {
        read_lock(root)?
            .ok_or_else(|| fail("scripta.lock is missing; run 'scripta install'"))?
            .packages
    };
    if !lock_matches(&read_manifest(root)?, &packages) {
        return Err(fail("dependencies changed; run 'scripta install'"));
    }
    Ok(packages)
}

pub(crate) fn preflight_configured(
    start: &Path,
    flag: &Cancellation,
    configured: &[scr_extension_host::ResolvedExtension],
) -> scr_runtime::NativeResult<()> {
    crate::extensions::with_configured(configured, |catalog| {
        check_execution_checked(start, catalog, &mut || probe(flag))
    })
    .map_err(|e| native_error(e, flag))
}
pub(crate) fn resolve_configured(
    base: &Path,
    name: &str,
    flag: &Cancellation,
    configured: &[scr_extension_host::ResolvedExtension],
) -> scr_runtime::NativeResult<Option<PathBuf>> {
    crate::extensions::with_configured(configured, |catalog| {
        resolve_checked(base, name, catalog, &mut || probe(flag))
    })
    .map_err(|e| native_error(e, flag))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    const TARGET: &str = "# replacement\n[dependencies.helper]\npath='source'\n";
    const COMMIT_STEPS: &[&str] = &[
        "created",
        "copy-file",
        "staged",
        "journal-copy",
        "metadata-staged",
        "ready",
        "previous-moved",
        "next-published",
        "metadata-copy",
        "metadata-ready",
        "lock-published",
        "manifest-published",
        "committed",
        "detached",
        "cleanup-entry",
        "cleaned",
    ];
    struct FaultReset;
    impl Drop for FaultReset {
        fn drop(&mut self) {
            INSTALL_FAULT.with(|slot| slot.borrow_mut().take());
        }
    }
    fn package_fixture(root: &Path, name: &str) {
        fs::create_dir_all(root).unwrap();
        fs::write(
            root.join(MANIFEST),
            format!("[package]\nname='{name}'\nversion='1.0.0'\nentry='main.scripta'\n"),
        )
        .unwrap();
        fs::write(
            root.join("main.scripta"),
            b"function value(){return 'new';}\n",
        )
        .unwrap();
    }
    fn seed_install(
        root: &Path,
        previous: bool,
        lock: bool,
        crlf: bool,
    ) -> (Vec<u8>, Option<Vec<u8>>) {
        let newline = if crlf { "\r\n" } else { "\n" };
        let manifest = format!("# exact original{newline}[dependencies]{newline}").into_bytes();
        let bytes = format!("format = 1{newline}# preserve bytes{newline}").into_bytes();
        fs::write(root.join(MANIFEST), &manifest).unwrap();
        if lock {
            fs::write(root.join(LOCK), &bytes).unwrap();
        }
        if previous {
            fs::create_dir_all(root.join(STORE)).unwrap();
            fs::write(root.join(STORE).join("original"), b"old tree\0").unwrap();
        }
        package_fixture(&root.join("source"), "helper");
        (manifest, lock.then_some(bytes))
    }
    fn fixture_install(guard: &InstallGuard) -> Result<()> {
        install(
            guard,
            &toml::from_str(TARGET).unwrap(),
            InstallOptions {
                update: true,
                locked: false,
                offline: true,
                new_manifest: Some(TARGET.into()),
                reuse_installed: false,
                extensions: &[],
            },
        )
    }
    fn assert_install_state(
        root: &Path,
        previous: bool,
        original: &(Vec<u8>, Option<Vec<u8>>),
        committed: bool,
    ) {
        let _lease = read_lease(root).unwrap();
        if committed {
            assert_eq!(fs::read(root.join(MANIFEST)).unwrap(), TARGET.as_bytes());
            assert!(!root.join(STORE).join("original").exists());
            assert_eq!(
                fs::read(root.join(STORE).join("helper/main.scripta")).unwrap(),
                b"function value(){return 'new';}\n"
            );
            check_execution_with_extensions(root, &[]).unwrap();
            assert!(
                resolve_with_extensions(root, "helper", &[])
                    .unwrap()
                    .is_some()
            );
        } else {
            assert_eq!(fs::read(root.join(MANIFEST)).unwrap(), original.0);
            assert_eq!(fs::read(root.join(LOCK)).ok(), original.1);
            assert_eq!(root.join(STORE).exists(), previous);
            if previous {
                assert_eq!(
                    fs::read(root.join(STORE).join("original")).unwrap(),
                    b"old tree\0"
                );
                assert_eq!(fs::read_dir(root.join(STORE)).unwrap().count(), 1);
            }
            check_execution_with_extensions(root, &[]).unwrap();
        }
        assert_eq!(fs::read(root.join(INSTALL_LOCK)).unwrap(), INSTALL_MAGIC);
        assert!(!root.join(TRANSACTION).exists());
        assert!(!root.join(CLEANUP).exists());
        assert_eq!(
            fs::read_dir(root.join(".scripta")).unwrap().count(),
            usize::from(committed || previous)
        );
    }
    struct Writer(Child);
    impl Drop for Writer {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    fn terminate_writer(root: &Path, step: &str, mode: &str) {
        let control = tempfile::tempdir().unwrap();
        let marker = control.path().join("ready");
        let mut child = Writer(
            Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "packages::tests::install_writer_child",
                    "--nocapture",
                ])
                .env("SCRIPTA_INSTALL_TEST_ROOT", root)
                .env("SCRIPTA_INSTALL_TEST_STEP", step)
                .env("SCRIPTA_INSTALL_TEST_MODE", mode)
                .env("SCRIPTA_INSTALL_TEST_MARKER", &marker)
                .stdout(Stdio::null())
                .spawn()
                .unwrap(),
        );
        let start = Instant::now();
        while !marker.exists() {
            assert!(
                child.0.try_wait().unwrap().is_none(),
                "{mode} child missed {step}"
            );
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "{mode} child timeout at {step}"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        child.0.kill().unwrap();
        child.0.wait().unwrap();
    }
    #[test]
    fn install_writer_child() {
        let Some(root) = std::env::var_os("SCRIPTA_INSTALL_TEST_ROOT") else {
            return;
        };
        let root = PathBuf::from(root);
        let step = std::env::var("SCRIPTA_INSTALL_TEST_STEP").unwrap();
        let marker = PathBuf::from(std::env::var_os("SCRIPTA_INSTALL_TEST_MARKER").unwrap());
        INSTALL_FAULT.with(|slot| {
            *slot.borrow_mut() = Some(Box::new(move |at| {
                if at == step {
                    fs::write(&marker, b"ready").unwrap();
                    loop {
                        std::thread::sleep(Duration::from_secs(1));
                    }
                }
                Ok(())
            }))
        });
        let guard = InstallGuard::acquire(&root).unwrap();
        assert_eq!(
            std::env::var("SCRIPTA_INSTALL_TEST_MODE").unwrap(),
            "install",
            "recovery missed checkpoint"
        );
        fixture_install(&guard).unwrap();
        panic!("installation missed checkpoint");
    }
    #[test]
    fn installation_failures_restore_exact_metadata_or_keep_the_decided_commit() {
        let _reset = FaultReset;
        for previous in [false, true] {
            for had_lock in [false, true] {
                for (index, &step) in COMMIT_STEPS.iter().enumerate() {
                    let directory = tempfile::tempdir().unwrap();
                    let root = directory.path();
                    let original = seed_install(root, previous, had_lock, had_lock);
                    let guard = InstallGuard::acquire(root).unwrap();
                    let fired = std::cell::Cell::new(false);
                    INSTALL_FAULT.with(|slot| {
                        *slot.borrow_mut() = Some(Box::new(move |at| {
                            if at == step && !fired.replace(true) {
                                Err(fail("injected install failure"))
                            } else {
                                Ok(())
                            }
                        }))
                    });
                    assert!(fixture_install(&guard).is_err(), "{step}");
                    INSTALL_FAULT.with(|slot| slot.borrow_mut().take());
                    drop(guard);
                    assert_install_state(root, previous, &original, index >= 12);
                }
            }
        }
    }
    #[test]
    fn killed_installers_recover_complete_old_or_new_states_and_reusable_leases() {
        for previous in [false, true] {
            for (index, &step) in COMMIT_STEPS.iter().enumerate() {
                let directory = tempfile::tempdir().unwrap();
                let root = directory.path();
                let original = seed_install(root, previous, previous, previous);
                terminate_writer(root, step, "install");
                if path_exists(&root.join(TRANSACTION)).unwrap() {
                    assert!(
                        check_execution_with_extensions(root, &[])
                            .unwrap_err()
                            .to_string()
                            .contains("interrupted package")
                    );
                }
                drop(InstallGuard::acquire(root).unwrap());
                assert_install_state(root, previous, &original, index >= 12);
                drop(InstallGuard::acquire(root).unwrap());
                assert_install_state(root, previous, &original, index >= 12);
            }
        }
    }
    #[test]
    fn rollback_itself_survives_process_death_and_partial_detached_cleanup() {
        for step in [
            "rollback-discarded",
            "rollback-restored",
            "metadata-copy",
            "metadata-ready",
            "rollback-lock",
            "rollback-manifest",
            "rolled-back",
            "detached",
            "cleanup-entry",
            "cleaned",
        ] {
            let directory = tempfile::tempdir().unwrap();
            let root = directory.path();
            let original = seed_install(root, true, true, true);
            terminate_writer(root, "manifest-published", "install");
            terminate_writer(root, step, "recover");
            if step == "detached" {
                // Recursive deletion can lose arbitrary journal files only after detachment.
                fs::remove_file(root.join(CLEANUP).join("ready")).unwrap();
                fs::remove_file(root.join(CLEANUP).join("old.lock")).unwrap();
            }
            drop(InstallGuard::acquire(root).unwrap());
            assert_install_state(root, true, &original, false);
        }
    }
    #[test]
    fn live_owners_read_leases_and_legacy_sentinels_are_not_stolen() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        seed_install(root, false, false, false);
        fs::write(root.join(INSTALL_LOCK), b"").unwrap();
        assert!(
            InstallGuard::acquire(root)
                .err()
                .unwrap()
                .to_string()
                .contains("legacy sentinel")
        );
        assert!(fs::read(root.join(INSTALL_LOCK)).unwrap().is_empty());
        assert!(!root.join(".scripta").exists());
        fs::remove_file(root.join(INSTALL_LOCK)).unwrap();
        let owner = InstallGuard::acquire(root).unwrap();
        assert!(
            InstallGuard::acquire(root)
                .err()
                .unwrap()
                .to_string()
                .contains("cannot acquire")
        );
        assert!(
            read_lease(root)
                .unwrap_err()
                .to_string()
                .contains("in progress")
        );
        let retained_owner = owner._lease.0.try_clone().unwrap();
        drop(owner);
        // Retain the duplicate across reacquisition, modeling an inherited fd.
        let reader = read_lease(root).unwrap();
        assert!(reader.is_some());
        assert!(
            InstallGuard::acquire(root)
                .err()
                .unwrap()
                .to_string()
                .contains("cannot acquire")
        );
        let retained_reader = reader.as_ref().unwrap().0.try_clone().unwrap();
        drop(reader);
        drop(InstallGuard::acquire(root).unwrap());
        drop((retained_owner, retained_reader));
    }
    #[test]
    fn command_recovery_precedes_add_and_remove_manifest_edits() {
        for remove in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let root = directory.path();
            let original = seed_install(root, true, true, true);
            package_fixture(&root.join("extra"), "extra");
            terminate_writer(root, "manifest-published", "install");
            if remove {
                let args = ["remove", "helper"].map(Into::into);
                assert!(
                    execute_with_extensions(&args, root, &[])
                        .unwrap_err()
                        .to_string()
                        .contains("not a direct dependency")
                );
                assert_install_state(root, true, &original, false);
            } else {
                let args = ["add", "extra", "--path", "extra", "--offline"].map(Into::into);
                execute_with_extensions(&args, root, &[]).unwrap();
                let manifest = read_manifest(root).unwrap();
                assert_eq!(
                    manifest.dependencies.keys().collect::<Vec<_>>(),
                    vec!["extra"]
                );
                check_execution_with_extensions(root, &[]).unwrap();
                assert!(!root.join(STORE).join("helper").exists());
            }
        }
    }
    #[test]
    fn invalid_journals_and_changed_metadata_fail_closed_without_rewrites() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let original = seed_install(root, true, true, true);
        terminate_writer(root, "ready", "install");
        let path = root.join(TRANSACTION).join("ready");
        let good = fs::read(&path).unwrap();
        let mut cases: Vec<_> = (0..good.len()).map(|n| good[..n].to_vec()).collect();
        for (key, value) in [
            ("format", serde_json::json!(2)),
            ("old_manifest", serde_json::json!("../outside")),
            ("unknown", serde_json::json!(true)),
        ] {
            let mut bad: serde_json::Value = serde_json::from_slice(&good).unwrap();
            bad[key] = value;
            cases.push(serde_json::to_vec(&bad).unwrap());
        }
        cases.push(vec![b'x'; JOURNAL_LIMIT + 1]);
        for bad in cases {
            fs::write(&path, &bad).unwrap();
            assert!(InstallGuard::acquire(root).is_err());
            assert_eq!(fs::read(&path).unwrap(), bad);
            assert_eq!(fs::read(root.join(MANIFEST)).unwrap(), original.0);
            assert_eq!(fs::read(root.join(LOCK)).ok(), original.1);
            assert_eq!(
                fs::read(root.join(STORE).join("original")).unwrap(),
                b"old tree\0"
            );
        }
        fs::write(&path, &good).unwrap();
        fs::write(root.join(LOCK), b"format=1\n# external edit\n").unwrap();
        assert!(
            InstallGuard::acquire(root)
                .err()
                .unwrap()
                .to_string()
                .contains("changed outside")
        );
        assert_eq!(
            fs::read(root.join(LOCK)).unwrap(),
            b"format=1\n# external edit\n"
        );
        fs::write(root.join(LOCK), original.1.as_ref().unwrap()).unwrap();
        // With no manifest publication planned, absence is an external change,
        // not a permitted intermediate state of the transaction.
        let mut descriptor: serde_json::Value = serde_json::from_slice(&good).unwrap();
        descriptor["next_manifest"] = serde_json::Value::Null;
        fs::write(&path, serde_json::to_vec(&descriptor).unwrap()).unwrap();
        let next_path = root.join(TRANSACTION).join("next.manifest");
        let next_bytes = fs::read(&next_path).unwrap();
        fs::remove_file(&next_path).unwrap();
        fs::remove_file(root.join(MANIFEST)).unwrap();
        assert!(
            InstallGuard::acquire(root)
                .err()
                .unwrap()
                .to_string()
                .contains("changed outside")
        );
        assert!(!root.join(MANIFEST).exists());
        fs::write(root.join(MANIFEST), &original.0).unwrap();
        journal_file(&root.join(TRANSACTION), "next.manifest", &next_bytes).unwrap();
        let mut exact = good;
        exact.resize(JOURNAL_LIMIT, b' ');
        fs::write(&path, &exact).unwrap();
        drop(InstallGuard::acquire(root).unwrap());
        assert_install_state(root, true, &original, false);
    }
    #[test]
    fn recovery_preserves_denied_metadata_and_symlink_targets() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let original = seed_install(root, true, true, false);
        terminate_writer(root, "next-published", "install");
        let path = root.join(LOCK);
        let permissions = fs::metadata(&path).unwrap().permissions();
        let mut readonly = permissions.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&path, readonly).unwrap();
        assert!(InstallGuard::acquire(root).is_err());
        assert_eq!(fs::read(&path).ok(), original.1);
        assert!(root.join(TRANSACTION).exists());
        fs::set_permissions(&path, permissions).unwrap();
        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            fs::write(outside.path().join("sentinel"), b"external").unwrap();
            let saved = outside.path().join("saved");
            fs::rename(root.join(STORE), &saved).unwrap();
            std::os::unix::fs::symlink(outside.path(), root.join(STORE)).unwrap();
            assert!(InstallGuard::acquire(root).is_err());
            assert_eq!(
                fs::read(outside.path().join("sentinel")).unwrap(),
                b"external"
            );
            fs::remove_file(root.join(STORE)).unwrap();
            fs::rename(saved, root.join(STORE)).unwrap();
            let journal = root.join(TRANSACTION).join("ready");
            let link = outside.path().join("linked");
            fs::hard_link(&journal, &link).unwrap();
            assert!(InstallGuard::acquire(root).is_err());
            fs::remove_file(link).unwrap();
        }
        drop(InstallGuard::acquire(root).unwrap());
        assert_install_state(root, true, &original, false);
    }
    #[test]
    fn reserved_recovery_names_do_not_authorize_removing_unrelated_files() {
        for name in [TRANSACTION, CLEANUP] {
            let directory = tempfile::tempdir().unwrap();
            let root = directory.path();
            let original = seed_install(root, true, true, false);
            fs::create_dir_all(root.join(".scripta")).unwrap();
            private_directory(&root.join(name)).unwrap();
            fs::write(root.join(name).join("old.manifest"), b"unrelated bytes").unwrap();
            assert!(InstallGuard::acquire(root).is_err());
            assert_eq!(
                fs::read(root.join(name).join("old.manifest")).unwrap(),
                b"unrelated bytes"
            );
            assert_eq!(fs::read(root.join(MANIFEST)).unwrap(), original.0);
            assert_eq!(fs::read(root.join(LOCK)).ok(), original.1);
            assert_eq!(
                fs::read(root.join(STORE).join("original")).unwrap(),
                b"old tree\0"
            );
        }
    }
    #[test]
    fn metadata_copy_limits_are_exact_and_plus_one_is_rejected() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("metadata");
        let file = File::create(&path).unwrap();
        file.set_len(METADATA_LIMIT as u64).unwrap();
        assert_eq!(
            bounded_metadata(&path, METADATA_LIMIT).unwrap().len(),
            METADATA_LIMIT
        );
        file.set_len(METADATA_LIMIT as u64 + 1).unwrap();
        assert!(
            bounded_metadata(&path, METADATA_LIMIT)
                .unwrap_err()
                .to_string()
                .contains("size limit")
        );
    }

    #[test]
    fn nonfile_metadata_destination_preserves_previous_tree_and_lock_bytes() {
        use super::*;
        for had_lock in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let root = directory.path();
            fs::create_dir_all(root.join(STORE)).unwrap();
            fs::write(root.join(STORE).join("previous"), b"keep snapshot").unwrap();
            let old = b"format = 1\n# preserve exact original metadata\n";
            if had_lock {
                fs::write(root.join(LOCK), old).unwrap();
            }
            // Reject this destination before publishing the tree or metadata.
            // Recovery must not remove or replace the existing directory.
            fs::create_dir(root.join(MANIFEST)).unwrap();
            fs::write(root.join(MANIFEST).join("sentinel"), b"preserve").unwrap();
            let guard = InstallGuard::acquire(root).unwrap();
            let result = install(
                &guard,
                &Manifest::default(),
                InstallOptions {
                    update: false,
                    locked: false,
                    offline: true,
                    new_manifest: Some("[dependencies]\n".into()),
                    reuse_installed: true,
                    extensions: &[],
                },
            );
            assert!(result.is_err());
            assert_eq!(
                fs::read(root.join(STORE).join("previous")).unwrap(),
                b"keep snapshot"
            );
            assert_eq!(
                fs::read(root.join(LOCK)).ok(),
                had_lock.then(|| old.to_vec())
            );
            assert_eq!(
                fs::read(root.join(MANIFEST).join("sentinel")).unwrap(),
                b"preserve"
            );
            // Windows blocks reads through a second handle while the lease is held.
            drop(guard);
            assert_eq!(fs::read(root.join(INSTALL_LOCK)).unwrap(), INSTALL_MAGIC);
            assert_eq!(fs::read_dir(root.join(".scripta")).unwrap().count(), 1);
            assert_eq!(
                fs::read_dir(root).unwrap().count(),
                3 + usize::from(had_lock)
            );
        }
    }

    #[test]
    fn incomplete_and_unsupported_lock_records_are_rejected_without_replacement() {
        use super::*;
        let directory = tempfile::tempdir().unwrap();
        for bytes in [
            b"format =".as_slice(),
            b"format = 2\n",
            b"format = 1\n[packages.a]\nversion = '1.0.0'\n",
            b"format = 1\nunknown_version = true\n",
            b"\xff\xfe",
        ] {
            fs::write(directory.path().join(LOCK), bytes).unwrap();
            assert!(read_lock(directory.path()).is_err());
            assert_eq!(fs::read(directory.path().join(LOCK)).unwrap(), bytes);
            assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 1);
        }
    }

    #[test]
    fn compatibility_preflight_and_snapshot_hashing_check_cancellation() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("payload"), vec![b'x'; 256 * 1024]).unwrap();
        let flag = Some(Arc::new(AtomicBool::new(false)));
        let mut count = 0;
        let error = super::checksum_checked(directory.path(), &mut || {
            count += 1;
            if count == 4 {
                flag.as_ref().unwrap().store(true, Ordering::Relaxed);
            }
            super::probe(&flag)
        })
        .unwrap_err();
        assert_eq!(super::native_error(error, &flag).kind, "Interrupted");
        let mut output = Vec::new();
        let error = crate::pipeline::run_with_options(
            "echo 'must not run';",
            &mut output,
            scr_runtime::RuntimeOptions {
                interrupt_flag: flag,
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(error.message.starts_with("Interrupted"));
        assert!(output.is_empty());
    }
    #[test]
    fn git_paths_preserve_windows_drives_and_unc_shares() {
        for (path, expected) in [
            (r"\\?\C:\Users\runner\repo", "C:/Users/runner/repo"),
            (r"\\?\D:\repo with spaces\世界", "D:/repo with spaces/世界"),
            (r"\\?\UNC\server\share\repo", "//server/share/repo"),
            (r"C:\repo with spaces", "C:/repo with spaces"),
            (r"\\server\share\repo", "//server/share/repo"),
            ("C:/already/normalized", "C:/already/normalized"),
        ] {
            assert_eq!(windows_git_path(path), expected, "{path}");
        }
    }
}
