//! Project-local packages. Installation is explicit; execution never uses Git or the network.
use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command;

mod commands;
mod index;
mod requirements;

const MANIFEST: &str = "scripta.toml";
const LOCK: &str = "scripta.lock";
const STORE: &str = ".scripta/packages";
const NAMESPACED: &str = ".namespaced";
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
fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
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

// Git for Windows does not accept std::fs::canonicalize's extended-length
// prefixes as clone sources: it can interpret the drive colon as SCP syntax.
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
            let manifest = read_manifest(&root)?;
            install(
                &root,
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
            let mut manifest = read_manifest(&root)?;
            requirements::check(&manifest, extensions)?;
            if dep.path.is_none() && dep.git.is_none() {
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
            manifest.dependencies.insert((*name).into(), dep);
            let text = toml::to_string_pretty(&manifest)?;
            // Validate before starting installation, using the same checks as file manifests.
            let validation = tempfile::tempdir()?;
            fs::write(validation.path().join(MANIFEST), &text)?;
            read_manifest(validation.path())?;
            install(
                &root,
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

struct InstallGuard(PathBuf);
impl Drop for InstallGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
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
fn install(root: &Path, manifest: &Manifest, options: InstallOptions<'_>) -> Result<()> {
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
    let guard_path = root.join(".scripta-install.lock");
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&guard_path)
        .map_err(|e| {
            fail(format!(
                "cannot acquire installation lock (another install may be running): {e}"
            ))
        })?;
    let _guard = InstallGuard(guard_path);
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
    let store_parent = root.join(".scripta");
    if fs::symlink_metadata(&store_parent).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(fail(".scripta must not be a symlink"));
    }
    fs::create_dir_all(&store_parent)?;
    let stage = tempfile::tempdir_in(&store_parent)?;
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
        &stage.path().join("packages"),
        &root.join(STORE),
    )?;
    let text = toml::to_string_pretty(&Lockfile {
        format: 1,
        packages,
    })?;
    // Stage everything before replacing the installed tree. Keep the previous tree
    // and metadata until both atomic file replacements have succeeded.
    let store = root.join(STORE);
    let backup = stage.path().join("previous");
    let had_store = store.exists();
    if had_store {
        fs::rename(&store, &backup)?;
    }
    if let Err(e) = fs::rename(stage.path().join("packages"), &store) {
        if had_store {
            fs::rename(&backup, &store)?;
        }
        return Err(e.into());
    }
    let old_lock_bytes = fs::read(root.join(LOCK)).ok();
    let commit = (|| -> Result<()> {
        write_atomic(&root.join(LOCK), text.as_bytes())?;
        if let Some(text) = &new_manifest {
            write_atomic(&root.join(MANIFEST), text.as_bytes())?;
        }
        Ok(())
    })();
    if commit.is_err() {
        fs::remove_dir_all(&store)?;
        if had_store {
            fs::rename(&backup, &store)?;
        }
        if let Some(bytes) = old_lock_bytes {
            write_atomic(&root.join(LOCK), &bytes)?;
        } else {
            let _ = fs::remove_file(root.join(LOCK));
        }
    }
    commit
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
            let temp = tempfile::tempdir()?;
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
                        repo.to_str()
                            .ok_or_else(|| fail("temporary path is not UTF-8"))?,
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
fn git(root: Option<&Path>, args: &[&str]) -> Result<String> {
    let mut command = Command::new("git");
    command.env("GIT_TERMINAL_PROMPT", "0");
    // Keep checkouts independent of machine line-ending defaults and prevent
    // hooks inherited from Git templates/configuration from running on install.
    let hooks = tempfile::tempdir()?;
    command
        .args(["-c", "core.autocrlf=false", "-c", "core.eol=lf", "-c"])
        .arg(format!("core.hooksPath={}", hooks.path().display()));
    if let Some(root) = root {
        command.arg("-C").arg(root);
    }
    let output = command.args(args).output().map_err(|e| {
        fail(format!(
            "cannot run Git (install Git to use Git packages): {e}"
        ))
    })?;
    if !output.status.success() {
        return Err(fail(format!(
            "Git failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    Ok(String::from_utf8(output.stdout)?)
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
    check_execution_checked(&root, extensions, probe)?;
    let manifest = read_manifest(&root)?;
    if !manifest.dependencies.contains_key(name) {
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
    Ok(())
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
    use super::windows_git_path;

    #[test]
    fn metadata_publication_failure_restores_previous_tree_and_lock_bytes() {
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
            // Force the second metadata publication to fail after the tree and
            // lockfile replacements. The preexisting destination stays intact.
            fs::create_dir(root.join(MANIFEST)).unwrap();
            fs::write(root.join(MANIFEST).join("sentinel"), b"preserve").unwrap();
            let result = install(
                root,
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
            assert!(!root.join(".scripta-install.lock").exists());
            assert_eq!(fs::read_dir(root.join(".scripta")).unwrap().count(), 1);
            assert_eq!(
                fs::read_dir(root).unwrap().count(),
                2 + usize::from(had_lock)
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
