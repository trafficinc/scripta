//! Optional machine configuration, separate from project manifests and web TOML.
use scr_stdlib::{
    ini::{self, Event},
    mail::{MailConfig, TlsMode, Transport},
};
use std::{
    collections::BTreeMap,
    ffi::OsString,
    fs,
    io::Read,
    path::{Path, PathBuf},
};
const MAX_CONFIG: usize = 65536;
pub(crate) const MAX_SNAPSHOT: u64 = 2 * 1024 * 1024;
pub(crate) struct Config {
    pub path: Option<PathBuf>,
    pub exists: bool,
    pub mail: MailConfig,
    pub extensions: Vec<scr_extension_host::ResolvedExtension>,
    pub schema_version: u32,
}
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NativeSettings {
    pub mail: MailConfig,
    #[serde(default)]
    pub extensions: Vec<scr_extension_host::ResolvedExtension>,
}
impl NativeSettings {
    pub fn validate(&self) -> Result<(), String> {
        self.mail.validate().map_err(|_| fail())?;
        scr_extension_host::validate_all(&self.extensions).map_err(|e| e.to_string())
    }
}
fn fail() -> String {
    "ConfigError: invalid global configuration".into()
}
/// Only a leading global prefix is consumed. Script arguments and serve's existing
/// post-entry --config TOML option retain their exact original interpretation.
pub(crate) fn prefix(mut args: Vec<OsString>) -> Result<(Option<PathBuf>, Vec<OsString>), String> {
    let mut selected = None;
    while args
        .first()
        .is_some_and(|a| a.to_string_lossy().starts_with("--config="))
    {
        let raw = args.remove(0);
        let text = raw.to_str().ok_or_else(fail)?;
        let value = text.strip_prefix("--config=").unwrap();
        if value.is_empty() || selected.is_some() {
            return Err(fail());
        }
        selected = Some(PathBuf::from(value));
    }
    Ok((selected, args))
}
fn default_path() -> Result<Option<PathBuf>, String> {
    #[cfg(windows)]
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .map(|p| p.join("Scripta"));
    #[cfg(target_os = "macos")]
    let base = std::env::var_os("HOME")
        .map(PathBuf::from)
        .map(|p| p.join("Library/Application Support/Scripta"));
    #[cfg(all(unix, not(target_os = "macos")))]
    let base = match std::env::var_os("XDG_CONFIG_HOME") {
        Some(s) => Some(PathBuf::from(s).join("scripta")),
        None => std::env::var_os("HOME")
            .map(PathBuf::from)
            .map(|p| p.join(".config/scripta")),
    };
    match base {
        Some(base) if !base.is_absolute() => Err(fail()),
        Some(base) => Ok(Some(base.join("scripta.ini"))),
        None => Ok(None),
    }
}
fn read(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    let metadata = fs::symlink_metadata(path).map_err(|_| fail())?;
    if !metadata.is_file() || metadata.len() > limit as u64 {
        return Err(fail());
    }
    let mut file = fs::File::open(path).map_err(|_| fail())?;
    if !file.metadata().map_err(|_| fail())?.is_file() {
        return Err(fail());
    }
    let mut bytes = vec![];
    let mut buffer = [0; 8192];
    loop {
        let n = file.read(&mut buffer).map_err(|_| fail())?;
        if n == 0 {
            break;
        }
        if n > limit.saturating_sub(bytes.len()) {
            return Err(fail());
        }
        bytes.extend_from_slice(&buffer[..n]);
    }
    Ok(bytes)
}
fn number(s: &str) -> Result<usize, String> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return Err(fail());
    }
    s.parse().map_err(|_| fail())
}
fn path(base: &Path, value: &str) -> Result<PathBuf, String> {
    if value.is_empty()
        || value.starts_with('~')
        || value.contains(['$', '%'])
        || value.chars().any(char::is_control)
    {
        return Err(fail());
    }
    let p = Path::new(value);
    if !p.is_absolute()
        && (p.has_root()
            || p.components()
                .any(|c| matches!(c, std::path::Component::Prefix(_))))
    {
        return Err(fail());
    }
    let resolved = if p.is_absolute() {
        p.to_owned()
    } else {
        base.join(p)
    };
    if !resolved.is_absolute() {
        return Err(fail());
    }
    Ok(resolved)
}
fn parse(
    text: &str,
    base: &Path,
) -> Result<(MailConfig, Vec<scr_extension_host::ResolvedExtension>, u32), String> {
    let mut mail = MailConfig::default();
    let mut section = String::new();
    let mut version = None;
    let mut directory = None;
    let mut extension_section = false;
    let mut loads = BTreeMap::new();
    let mut settings: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
    ini::visit(text, |event| {
        let bad = || scr_runtime::NativeError::new("ConfigError", "invalid global configuration");
        let result = (|| -> Result<(), String> {
            match event {
                Event::Line => {}
                Event::Section(name) => {
                    if !matches!(name, "scripta" | "extension.mail" | "extensions")
                        && !name
                            .strip_prefix("extension.")
                            .is_some_and(scr_extension_host::valid_name)
                    {
                        return Err(fail());
                    }
                    if name == "extensions" {
                        extension_section = true;
                    }
                    if let Some(name) = name
                        .strip_prefix("extension.")
                        .filter(|name| *name != "mail")
                    {
                        settings.entry(name.to_owned()).or_default();
                    }
                    section = name.into();
                }
                Event::Entry(key, value) => {
                    // Native code is enabled only by explicit schema-2 load entries.
                    if value.contains("${") || value.contains('\0') {
                        return Err(fail());
                    }
                    match (section.as_str(), key) {
                        ("scripta", "schema_version") => {
                            version = Some(match value {
                                "1" => 1,
                                "2" => 2,
                                _ => return Err(fail()),
                            });
                        }
                        ("extension.mail", "transport") => {
                            mail.transport = match value {
                                "disabled" => Transport::Disabled,
                                "sendmail" => Transport::Sendmail,
                                "smtp" => Transport::Smtp,
                                _ => return Err(fail()),
                            }
                        }
                        ("extension.mail", "sendmail_executable") => {
                            mail.sendmail_executable = Some(path(base, value)?)
                        }
                        ("extension.mail", "sendmail_verbose") => {
                            mail.sendmail_arguments = match value {
                                "true" => vec!["-v".into()],
                                "false" => vec![],
                                _ => return Err(fail()),
                            };
                        }
                        ("extension.mail", "smtp_host") => mail.smtp_host = Some(value.into()),
                        ("extension.mail", "smtp_port") => {
                            mail.smtp_port = u16::try_from(number(value)?).map_err(|_| fail())?
                        }
                        ("extension.mail", "smtp_tls") => {
                            mail.smtp_tls = match value {
                                "plain" => TlsMode::Plain,
                                "starttls" => TlsMode::Starttls,
                                "tls" => TlsMode::Tls,
                                _ => return Err(fail()),
                            }
                        }
                        ("extension.mail", "smtp_ca_file") => {
                            mail.trusted_ca_pem = Some(
                                String::from_utf8(read(&path(base, value)?, 262144)?)
                                    .map_err(|_| fail())?,
                            )
                        }
                        ("extension.mail", "default_sender") => {
                            mail.default_sender = Some(value.into())
                        }
                        ("extension.mail", "timeout_ms") => mail.timeout_ms = number(value)? as u64,
                        ("extension.mail", "max_recipients") => {
                            mail.max_recipients = number(value)?
                        }
                        ("extension.mail", "max_attachments") => {
                            mail.max_attachments = number(value)?
                        }
                        ("extension.mail", "max_header_bytes") => {
                            mail.max_header_bytes = number(value)?
                        }
                        ("extension.mail", "max_attachment_bytes") => {
                            mail.max_attachment_bytes = number(value)?
                        }
                        ("extension.mail", "max_message_bytes") => {
                            mail.max_message_bytes = number(value)?
                        }
                        ("extension.mail", "max_output_bytes") => {
                            mail.max_output_bytes = number(value)?
                        }
                        ("extensions", "directory") => directory = Some(path(base, value)?),
                        ("extensions", key) if key.starts_with("load.") => {
                            let name = key.strip_prefix("load.").unwrap();
                            if !scr_extension_host::valid_name(name)
                                || name == "mail"
                                || loads.len() >= scr_extension_host::MAX_EXTENSIONS
                            {
                                return Err(fail());
                            }
                            loads.insert(name.to_owned(), std::path::PathBuf::from(value));
                        }
                        (section, key)
                            if section.starts_with("extension.") && section != "extension.mail" =>
                        {
                            if !scr_extension_host::valid_setting_name(key) || value.len() > 4096 {
                                return Err(fail());
                            }
                            settings
                                .entry(section[10..].to_owned())
                                .or_default()
                                .insert(key.to_owned(), value.to_owned());
                        }
                        _ => return Err(fail()),
                    }
                }
            }
            Ok(())
        })();
        result.map_err(|_| bad())
    })
    .map_err(|_| fail())?;
    let version = version.ok_or_else(fail)?;
    if (version == 1
        && (extension_section || directory.is_some() || !loads.is_empty() || !settings.is_empty()))
        || settings.keys().any(|name| !loads.contains_key(name))
        || (!loads.is_empty() && directory.is_none())
    {
        return Err(fail());
    }
    let mut extensions = Vec::new();
    for (name, entry) in loads {
        extensions.push(
            scr_extension_host::ResolvedExtension::resolve(
                directory.as_ref().unwrap(),
                &entry,
                &name,
                settings.get(&name).unwrap_or(&BTreeMap::new()),
            )
            .map_err(|e| e.to_string())?,
        );
    }
    scr_extension_host::validate_all(&extensions).map_err(|e| e.to_string())?;
    mail.validate().map_err(|_| fail())?;
    Ok((mail, extensions, version))
}
pub(crate) fn load(explicit: Option<PathBuf>) -> Result<Config, String> {
    let selected = explicit.or_else(|| std::env::var_os("SCR_CONFIG").map(PathBuf::from));
    let required = selected.is_some();
    let selected = match selected {
        Some(p) if p.as_os_str().is_empty() => return Err(fail()),
        Some(p) => Some(p),
        None => default_path()?,
    };
    let selected = selected
        .map(|p| {
            if p.is_absolute() {
                Ok(p)
            } else {
                std::env::current_dir()
                    .map(|cwd| cwd.join(p))
                    .map_err(|_| fail())
            }
        })
        .transpose()?;
    let Some(path) = selected else {
        return Ok(Config {
            path: None,
            exists: false,
            mail: MailConfig::default(),
            extensions: Vec::new(),
            schema_version: 1,
        });
    };
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !required => {
            return Ok(Config {
                path: Some(path),
                exists: false,
                mail: MailConfig::default(),
                extensions: Vec::new(),
                schema_version: 1,
            });
        }
        Err(_) => return Err(fail()),
        Ok(_) => {}
    }
    let bytes = read(&path, MAX_CONFIG)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| fail())?;
    let (mail, extensions, schema_version) = parse(text, path.parent().ok_or_else(fail)?)?;
    Ok(Config {
        path: Some(path),
        exists: true,
        mail,
        extensions,
        schema_version,
    })
}
impl Config {
    pub fn native(&self) -> NativeSettings {
        NativeSettings {
            mail: self.mail.clone(),
            extensions: self.extensions.clone(),
        }
    }
    pub fn inspect(&self) -> String {
        let m = &self.mail;
        serde_json::to_string_pretty(&serde_json::json!({"schema_version":self.schema_version,"extensions":self.extensions.iter().map(|e|serde_json::json!({"name":e.manifest.name,"version":e.manifest.version,"target":e.manifest.target,"settings_configured":!e.settings.is_empty()})).collect::<Vec<_>>(),"selected_path":self.path.as_ref().map(|p|p.to_string_lossy().into_owned()),"file_present":self.exists,"extension.mail":{"transport":m.transport,"sendmail_executable_configured":m.sendmail_executable.is_some(),"sendmail_verbose":!m.sendmail_arguments.is_empty(),"smtp_host_configured":m.smtp_host.is_some(),"smtp_port":m.smtp_port,"smtp_tls":m.smtp_tls,"trusted_ca_configured":m.trusted_ca_pem.is_some(),"default_sender_configured":m.default_sender.is_some(),"timeout_ms":m.timeout_ms,"max_recipients":m.max_recipients,"max_attachments":m.max_attachments,"max_header_bytes":m.max_header_bytes,"max_attachment_bytes":m.max_attachment_bytes,"max_message_bytes":m.max_message_bytes,"max_output_bytes":m.max_output_bytes}})).unwrap()+"\n"
    }
}
/// Read a parent-created snapshot, never discover or re-read INI/CA files in workers.
pub(crate) fn snapshot(path: &Path) -> Result<NativeSettings, String> {
    let bytes = read(path, MAX_SNAPSHOT as usize)?;
    let settings: NativeSettings = serde_json::from_slice(&bytes).map_err(|_| fail())?;
    settings.validate()?;
    Ok(settings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use scr_extension_host::SettingValue;

    #[test]
    fn camel_case_settings_preserve_defaults_overrides_and_snapshot_spelling() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("library.bin"), b"metadata only").unwrap();
        let manifest = format!(
            r#"schema_version=1
name="limits"
version="1.0.0"
abi_version=2
target="{}"
library="library.bin"
[[functions]]
name="Limits::check"
parameters=[]
returns="null"
[settings.maxInputBytes]
type="int"
min=0
max=1024
default=64
[settings.maxOutputBytes]
type="int"
min=0
max=2048
default=128
"#,
            scr_extension_host::TARGET
        );
        let ini = "[scripta]\nschema_version=2\n[extensions]\ndirectory=.\nload.limits=extension.toml\n[extension.limits]\nmaxInputBytes=512\n";
        for newline in ["\n", "\r\n"] {
            fs::write(
                root.path().join("extension.toml"),
                manifest.replace('\n', newline),
            )
            .unwrap();
            let ini = ini.replace('\n', newline);
            let (mail, extensions, _) = parse(&ini, root.path()).unwrap();
            let settings = NativeSettings { mail, extensions };
            let snapshot_path = root.path().join("snapshot.json");
            fs::write(&snapshot_path, serde_json::to_vec(&settings).unwrap()).unwrap();
            let restored = snapshot(&snapshot_path).unwrap();
            for settings in [&settings, &restored] {
                let values = &settings.extensions[0].settings;
                assert!(matches!(values["maxInputBytes"], SettingValue::Int(512)));
                assert!(matches!(values["maxOutputBytes"], SettingValue::Int(128)));
            }
            let overridden = ini.replace(
                "maxInputBytes=512",
                &format!("maxInputBytes=512{newline}maxOutputBytes=2048"),
            );
            let (_, extensions, _) = parse(&overridden, root.path()).unwrap();
            assert!(matches!(
                extensions[0].settings["maxOutputBytes"],
                SettingValue::Int(2048)
            ));
            for bad in [
                ini.replace("maxInputBytes=512", "maxinputbytes=512"),
                ini.replace("maxInputBytes=512", "maxInputBytes=1025"),
                ini.replace("maxInputBytes=512", "max-InputBytes=512"),
                ini.replace(
                    "maxInputBytes=512",
                    &format!("maxInputBytes=512{newline}maxInputBytes=1"),
                ),
                ini.replace("load.limits=", "load.Limits="),
                ini.replace("extension.limits", "extension.Limits"),
            ] {
                assert!(parse(&bad, root.path()).is_err());
            }
            fs::write(
                root.path().join("extension.toml"),
                manifest
                    .replace("name=\"limits\"", "name=\"Limits\"")
                    .replace('\n', newline),
            )
            .unwrap();
            assert!(parse(&ini, root.path()).is_err());
        }
    }
}
