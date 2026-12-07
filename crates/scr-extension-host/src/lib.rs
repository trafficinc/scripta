//! Manifest inspection, immutable settings and trusted native host composition.
//! No machine configuration discovery occurs in this crate.
use scr_extension_ffi::Extension;
use scr_runtime::{
    NativeError, NativeFunction, NativeResult, NativeSignature, NativeType, Runtime, Value,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

pub const TARGET: &str = env!("SCR_EXTENSION_TARGET");
pub const MAX_MANIFEST_BYTES: usize = 65_536;
pub const MAX_EXTENSIONS: usize = 64;
pub const MAX_SNAPSHOT_BYTES: usize = 1024 * 1024;
const MAX_LIBRARY_BYTES: u64 = 64 * 1024 * 1024;

fn invalid() -> NativeError {
    NativeError::new("ExtensionError", "invalid configured native extension")
}
fn checkpoint(flag: &Option<Arc<AtomicBool>>) -> NativeResult<()> {
    if flag
        .as_ref()
        .is_some_and(|flag| flag.load(Ordering::Relaxed))
    {
        Err(NativeError::new(
            "Interrupted",
            "extension validation interrupted",
        ))
    } else {
        Ok(())
    }
}
pub fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.as_bytes()[0].is_ascii_lowercase()
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}
pub fn valid_setting_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name.as_bytes()[0].is_ascii_alphabetic()
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}
fn relative(path: &Path) -> NativeResult<()> {
    if path.as_os_str().is_empty() || !path.components().all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(invalid());
    }
    Ok(())
}
fn regular(path: &Path) -> NativeResult<()> {
    let metadata = fs::symlink_metadata(path).map_err(|_| invalid())?;
    if !metadata.is_file() {
        return Err(invalid());
    }
    Ok(())
}
fn contained(root: &Path, path: &Path) -> NativeResult<PathBuf> {
    relative(path)?;
    let mut resolved = root.to_owned();
    for part in path.components() {
        resolved.push(part);
        if fs::symlink_metadata(&resolved)
            .map_err(|_| invalid())?
            .file_type()
            .is_symlink()
        {
            return Err(invalid());
        }
    }
    let resolved = fs::canonicalize(resolved).map_err(|_| invalid())?;
    if !resolved.starts_with(root) {
        return Err(invalid());
    }
    Ok(resolved)
}
fn digest(path: &Path, flag: &Option<Arc<AtomicBool>>) -> NativeResult<String> {
    regular(path)?;
    let mut file = fs::File::open(path).map_err(|_| invalid())?;
    if file.metadata().map_err(|_| invalid())?.len() > MAX_LIBRARY_BYTES {
        return Err(invalid());
    }
    let mut hash = Sha256::new();
    let mut buffer = [0; 8192];
    let mut total = 0_u64;
    loop {
        checkpoint(flag)?;
        let count = file.read(&mut buffer).map_err(|_| invalid())?;
        if count == 0 {
            break;
        }
        total += count as u64;
        if total > MAX_LIBRARY_BYTES {
            return Err(invalid());
        }
        hash.update(&buffer[..count]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Type {
    Null,
    Bool,
    Int,
    Float,
    String,
    Bytes,
    Resource,
}
impl Type {
    pub fn native(self) -> NativeType {
        match self {
            Self::Null => NativeType::Null,
            Self::Bool => NativeType::Bool,
            Self::Int => NativeType::Int,
            Self::Float => NativeType::Float,
            Self::String => NativeType::String,
            Self::Bytes => NativeType::Bytes,
            Self::Resource => NativeType::Object("ExtensionResource"),
        }
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Function {
    pub name: String,
    pub parameters: Vec<Type>,
    pub returns: Type,
}
impl Function {
    fn signature(&self) -> NativeSignature {
        NativeSignature::new(
            self.parameters.iter().map(|p| p.native()).collect(),
            self.returns.native(),
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub enum Setting {
    Int { min: i64, max: i64, default: i64 },
    Bool { default: bool },
    String { max_bytes: usize, default: String },
}
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "value",
    rename_all = "lowercase",
    deny_unknown_fields
)]
pub enum SettingValue {
    Int(i64),
    Bool(bool),
    String(String),
}
impl SettingValue {
    fn runtime(&self) -> Value {
        match self {
            Self::Int(v) => Value::Int(*v),
            Self::Bool(v) => Value::Bool(*v),
            Self::String(v) => Value::String(v.clone()),
        }
    }
}
impl Setting {
    fn parse(&self, raw: Option<&String>) -> NativeResult<SettingValue> {
        Ok(match self {
            Self::Int { min, max, default } => {
                if min > max || default < min || default > max {
                    return Err(invalid());
                }
                let value = match raw {
                    Some(raw) => {
                        let digits = raw.strip_prefix('-').unwrap_or(raw);
                        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                            return Err(invalid());
                        }
                        raw.parse::<i64>().map_err(|_| invalid())?
                    }
                    None => *default,
                };
                if value < *min || value > *max {
                    return Err(invalid());
                }
                SettingValue::Int(value)
            }
            Self::Bool { default } => SettingValue::Bool(match raw.map(String::as_str) {
                None => *default,
                Some("true") => true,
                Some("false") => false,
                _ => return Err(invalid()),
            }),
            Self::String { max_bytes, default } => {
                if *max_bytes > 4096 || default.len() > *max_bytes {
                    return Err(invalid());
                }
                let value = raw.unwrap_or(default);
                if value.len() > *max_bytes || value.chars().any(char::is_control) {
                    return Err(invalid());
                }
                SettingValue::String(value.clone())
            }
        })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema_version: u32,
    pub name: String,
    pub version: String,
    pub abi_version: u32,
    pub target: String,
    pub library: PathBuf,
    pub functions: Vec<Function>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub settings: BTreeMap<String, Setting>,
}
impl Manifest {
    pub fn validate(&self) -> NativeResult<()> {
        if self.schema_version != 1
            || self.abi_version != scr_extension_ffi::abi::ABI_VERSION
            || self.target != TARGET
            || !valid_name(&self.name)
            || self.name == "mail"
            || self.version.len() > 128
            || semver::Version::parse(&self.version).is_err()
            || self.functions.is_empty()
            || self.functions.len() > 256
            || self.settings.len() > 64
            || self.capabilities.len() > 64
        {
            return Err(invalid());
        }
        relative(&self.library)?;
        let mut runtime = Runtime::new();
        self.register_signatures(&mut runtime)
            .map_err(|_| invalid())?;
        let mut caps = BTreeSet::new();
        for cap in &self.capabilities {
            if cap.is_empty()
                || cap.len() > 64
                || !cap.split('.').all(|part| {
                    !part.is_empty()
                        && part.as_bytes()[0].is_ascii_alphabetic()
                        && part
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
                })
                || !caps.insert(cap)
            {
                return Err(invalid());
            }
        }
        for (name, setting) in &self.settings {
            if !valid_setting_name(name) {
                return Err(invalid());
            }
            setting.parse(None)?;
        }
        Ok(())
    }
    pub fn register_signatures(&self, runtime: &mut Runtime) -> NativeResult<()> {
        for function in &self.functions {
            if function.name.len() > 256 || function.parameters.len() > 32 {
                return Err(invalid());
            }
            runtime.register(
                &function.name,
                NativeFunction::new(function.signature(), |_, _| Err(invalid())),
            )?;
        }
        Ok(())
    }
}

/// Validated metadata and file identity captured by the parent, not rediscovered
/// by workers. Deserialized snapshots are revalidated before use.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResolvedExtension {
    pub manifest: Manifest,
    pub library: PathBuf,
    pub sha256: String,
    pub settings: BTreeMap<String, SettingValue>,
}
impl ResolvedExtension {
    pub fn resolve(
        directory: &Path,
        entry: &Path,
        name: &str,
        raw: &BTreeMap<String, String>,
    ) -> NativeResult<Self> {
        let root = fs::canonicalize(directory).map_err(|_| invalid())?;
        if fs::symlink_metadata(directory)
            .map_err(|_| invalid())?
            .file_type()
            .is_symlink()
        {
            return Err(invalid());
        }
        let path = contained(&root, entry)?;
        regular(&path)?;
        let mut bytes = Vec::new();
        fs::File::open(&path)
            .map_err(|_| invalid())?
            .take(MAX_MANIFEST_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| invalid())?;
        if bytes.len() > MAX_MANIFEST_BYTES {
            return Err(invalid());
        }
        let manifest: Manifest =
            toml::from_str(std::str::from_utf8(&bytes).map_err(|_| invalid())?)
                .map_err(|_| invalid())?;
        manifest.validate()?;
        if manifest.name != name || raw.keys().any(|key| !manifest.settings.contains_key(key)) {
            return Err(invalid());
        }
        let library = contained(path.parent().ok_or_else(invalid)?, &manifest.library)?;
        let sha256 = digest(&library, &None)?;
        let settings = manifest
            .settings
            .iter()
            .map(|(key, schema)| Ok((key.clone(), schema.parse(raw.get(key))?)))
            .collect::<NativeResult<_>>()?;
        Ok(Self {
            manifest,
            library,
            sha256,
            settings,
        })
    }
    pub fn validate(&self) -> NativeResult<()> {
        self.manifest.validate()?;
        if !self.library.is_absolute()
            || self.sha256.len() != 64
            || !self.sha256.bytes().all(|b| b.is_ascii_hexdigit())
            || self.settings.len() != self.manifest.settings.len()
        {
            return Err(invalid());
        }
        for (name, schema) in &self.manifest.settings {
            let value = self.settings.get(name).ok_or_else(invalid)?;
            let raw = match value {
                SettingValue::Int(v) => v.to_string(),
                SettingValue::Bool(v) => v.to_string(),
                SettingValue::String(v) => v.clone(),
            };
            if std::mem::discriminant(&schema.parse(Some(&raw))?) != std::mem::discriminant(value) {
                return Err(invalid());
            }
        }
        Ok(())
    }
    pub fn verify(&self, flag: &Option<Arc<AtomicBool>>) -> NativeResult<()> {
        self.validate()?;
        if digest(&self.library, flag)? != self.sha256 {
            return Err(NativeError::new(
                "ExtensionError",
                "configured native library changed; restart the host",
            ));
        }
        Ok(())
    }
}

pub fn validate_all(extensions: &[ResolvedExtension]) -> NativeResult<()> {
    if extensions.len() > MAX_EXTENSIONS {
        return Err(invalid());
    }
    let mut names = BTreeSet::new();
    let mut paths = BTreeSet::new();
    let mut registry = Runtime::new();
    for extension in extensions {
        extension.validate()?;
        extension
            .manifest
            .register_signatures(&mut registry)
            .map_err(|_| invalid())?;
        if !names.insert(&extension.manifest.name) || !paths.insert(&extension.library) {
            return Err(invalid());
        }
    }
    // Count serialized bytes before allocating or writing a worker snapshot.
    struct Counter(usize);
    impl Write for Counter {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0 = self
                .0
                .checked_sub(bytes.len())
                .ok_or_else(|| std::io::Error::other("native snapshot exceeds limit"))?;
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    serde_json::to_writer(Counter(MAX_SNAPSHOT_BYTES), extensions).map_err(|_| invalid())?;
    Ok(())
}

/// Loaded once per interpreter process, then instantiated once per runtime.
pub struct LoadedExtensions {
    extensions: Vec<(Extension, Vec<(String, Value)>)>,
}

impl LoadedExtensions {
    pub fn load(
        configured: &[ResolvedExtension],
        flag: &Option<Arc<AtomicBool>>,
    ) -> NativeResult<Self> {
        validate_all(configured)?;
        // Preflight the complete set before any loader initializer can run.
        for extension in configured {
            extension.verify(flag)?;
        }
        let mut extensions = Vec::new();
        for configured in configured {
            checkpoint(flag)?;
            let extension = Extension::load_configured(&configured.library)?;
            let expected = &configured.manifest;
            let signatures = extension.signatures().collect::<BTreeMap<_, _>>();
            if extension.name() != expected.name
                || extension.version() != expected.version
                || signatures.len() != expected.functions.len()
                || expected.functions.iter().any(|function| {
                    !signatures
                        .get(function.name.as_str())
                        .is_some_and(|signature| {
                            signature.parameters == function.signature().parameters
                                && signature.returns == function.returns.native()
                                && signature.optional.is_empty()
                                && signature.variadic.is_none()
                        })
                })
            {
                return Err(invalid());
            }
            let settings = configured
                .settings
                .iter()
                .map(|(name, value)| (name.clone(), value.runtime()))
                .collect();
            extensions.push((extension, settings));
        }
        Ok(Self { extensions })
    }
    pub fn register(&self, runtime: &mut Runtime) -> NativeResult<()> {
        for (extension, settings) in &self.extensions {
            extension.register_with_settings(runtime, settings)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
