//! Optional machine configuration, separate from project manifests and web TOML.
use scr_stdlib::{
    ini::{self, Event},
    mail::{MailConfig, TlsMode, Transport},
};
use std::{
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
fn parse(text: &str, base: &Path) -> Result<MailConfig, String> {
    let mut mail = MailConfig::default();
    let mut section = String::new();
    let mut version = false;
    ini::visit(text, |event| {
        let bad = || scr_runtime::NativeError::new("ConfigError", "invalid global configuration");
        let result = (|| -> Result<(), String> {
            match event {
                Event::Line => {}
                Event::Section(name) => {
                    if !matches!(name, "scripta" | "extension.mail") {
                        return Err(fail());
                    }
                    section = name.into();
                }
                Event::Entry(key, value) => {
                    // No implicit environment expansion, credentials, include directives or code loading.
                    if value.contains("${") || value.contains('\0') {
                        return Err(fail());
                    }
                    match (section.as_str(), key) {
                        ("scripta", "schema_version") => {
                            if value != "1" {
                                return Err(fail());
                            }
                            version = true;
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
                        _ => return Err(fail()),
                    }
                }
            }
            Ok(())
        })();
        result.map_err(|_| bad())
    })
    .map_err(|_| fail())?;
    if !version {
        return Err(fail());
    }
    mail.validate().map_err(|_| fail())?;
    Ok(mail)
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
        });
    };
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && !required => {
            return Ok(Config {
                path: Some(path),
                exists: false,
                mail: MailConfig::default(),
            });
        }
        Err(_) => return Err(fail()),
        Ok(_) => {}
    }
    let bytes = read(&path, MAX_CONFIG)?;
    let text = std::str::from_utf8(&bytes).map_err(|_| fail())?;
    let mail = parse(text, path.parent().ok_or_else(fail)?)?;
    Ok(Config {
        path: Some(path),
        exists: true,
        mail,
    })
}
impl Config {
    pub fn inspect(&self) -> String {
        let m = &self.mail;
        serde_json::to_string_pretty(&serde_json::json!({"schema_version":1,"selected_path":self.path.as_ref().map(|p|p.to_string_lossy().into_owned()),"file_present":self.exists,"extension.mail":{"transport":m.transport,"sendmail_executable_configured":m.sendmail_executable.is_some(),"sendmail_verbose":!m.sendmail_arguments.is_empty(),"smtp_host_configured":m.smtp_host.is_some(),"smtp_port":m.smtp_port,"smtp_tls":m.smtp_tls,"trusted_ca_configured":m.trusted_ca_pem.is_some(),"default_sender_configured":m.default_sender.is_some(),"timeout_ms":m.timeout_ms,"max_recipients":m.max_recipients,"max_attachments":m.max_attachments,"max_header_bytes":m.max_header_bytes,"max_attachment_bytes":m.max_attachment_bytes,"max_message_bytes":m.max_message_bytes,"max_output_bytes":m.max_output_bytes}})).unwrap()+"\n"
    }
}
/// Read a parent-created snapshot, never discover or re-read INI/CA files in workers.
pub(crate) fn snapshot(path: &Path) -> Result<MailConfig, String> {
    let bytes = read(path, MAX_SNAPSHOT as usize)?;
    let mail: MailConfig = serde_json::from_slice(&bytes).map_err(|_| fail())?;
    mail.validate().map_err(|_| fail())?;
    Ok(mail)
}
