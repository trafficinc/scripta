//! Bounded host-configured mail submission. No project configuration or retry queue.
use crate::{FilesystemPolicy, process::ProcessConfig};
use scr_runtime::{
    MapKey, NativeError, NativeFunction, NativeResult, NativeSignature, NativeType, Runtime,
    RuntimeContext, Value,
};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, Read, Write},
    path::PathBuf,
    time::{Duration, Instant},
};
mod smtp;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Transport {
    #[default]
    Disabled,
    Sendmail,
    Smtp,
}
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TlsMode {
    Plain,
    #[default]
    Starttls,
    Tls,
}
/// Immutable host settings. Scripts may only lower the operation timeout.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MailConfig {
    pub transport: Transport,
    pub sendmail_executable: Option<PathBuf>,
    pub sendmail_arguments: Vec<String>,
    pub smtp_host: Option<String>,
    pub smtp_port: u16,
    pub smtp_tls: TlsMode,
    /// Captured by the host at startup, never re-read by interpreter workers.
    pub trusted_ca_pem: Option<String>,
    pub default_sender: Option<String>,
    pub timeout_ms: u64,
    pub max_recipients: usize,
    pub max_attachments: usize,
    pub max_header_bytes: usize,
    pub max_attachment_bytes: usize,
    pub max_message_bytes: usize,
    pub max_output_bytes: usize,
}
impl std::fmt::Debug for MailConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MailConfig")
            .field("transport", &self.transport)
            .finish_non_exhaustive()
    }
}
impl Default for MailConfig {
    fn default() -> Self {
        Self {
            transport: Transport::Disabled,
            sendmail_executable: None,
            sendmail_arguments: vec![],
            smtp_host: None,
            smtp_port: 25,
            smtp_tls: TlsMode::Starttls,
            trusted_ca_pem: None,
            default_sender: None,
            timeout_ms: 30_000,
            max_recipients: 100,
            max_attachments: 16,
            max_header_bytes: 8192,
            max_attachment_bytes: 4 * 1024 * 1024,
            max_message_bytes: 8 * 1024 * 1024,
            max_output_bytes: 65536,
        }
    }
}
pub(crate) fn error(code: &str) -> NativeError {
    NativeError::new("MailError", format!("{code}: mail submission failed"))
}
fn sanitized(e: NativeError, code: &str) -> NativeError {
    match e.kind.as_str() {
        "Interrupted" | "ResourceLimitError" => e,
        "PermissionError" => {
            NativeError::new("PermissionError", "mail operation denied by host policy")
        }
        _ => error(code),
    }
}
fn header(s: &str) -> NativeResult<()> {
    if s.chars().any(char::is_control) {
        Err(error("MAIL_INVALID_MESSAGE"))
    } else {
        Ok(())
    }
}
fn address(s: &str) -> NativeResult<String> {
    if s.len() > 254 {
        return Err(error("MAIL_INVALID_ADDRESS"));
    }
    header(s)?;
    if s.len() > 254 || !s.is_ascii() || s.parse::<email_address::EmailAddress>().is_err() {
        return Err(error("MAIL_INVALID_ADDRESS"));
    }
    Ok(s.to_owned())
}
impl MailConfig {
    pub fn validate(&self) -> NativeResult<()> {
        if !(1..=300_000).contains(&self.timeout_ms)
            || !(1..=1000).contains(&self.max_recipients)
            || self.max_attachments > 128
            || !(1..=65536).contains(&self.max_header_bytes)
            || self.max_attachment_bytes > 64 * 1024 * 1024
            || !(1..=128 * 1024 * 1024).contains(&self.max_message_bytes)
            || self.max_output_bytes > 1024 * 1024
            || self.smtp_port == 0
        {
            return Err(error("MAIL_CONFIG"));
        }
        if let Some(s) = &self.default_sender {
            address(s).map_err(|_| error("MAIL_CONFIG"))?;
        }
        if self.sendmail_arguments.len() > 1 || self.sendmail_arguments.iter().any(|s| s != "-v") {
            return Err(error("MAIL_CONFIG"));
        }
        if let Some(path) = &self.sendmail_executable
            && (!path.is_absolute() || path.to_string_lossy().chars().any(char::is_control))
        {
            return Err(error("MAIL_CONFIG"));
        }
        if let Some(host) = &self.smtp_host
            && (host.is_empty()
                || host.len() > 253
                || !host.is_ascii()
                || host
                    .bytes()
                    .any(|b| !b.is_ascii_alphanumeric() && !b".-:".contains(&b)))
        {
            return Err(error("MAIL_CONFIG"));
        }
        if self.transport == Transport::Smtp
            && self.smtp_tls == TlsMode::Plain
            && self.smtp_host.as_ref().is_some_and(|h| {
                h != "localhost"
                    && !h
                        .parse::<std::net::IpAddr>()
                        .is_ok_and(|ip| ip.is_loopback())
            })
        {
            return Err(error("MAIL_CONFIG"));
        }
        if let Some(host) = &self.smtp_host
            && host.parse::<std::net::IpAddr>().is_err()
            && host.trim_end_matches('.').split('.').any(|label| {
                label.is_empty()
                    || label.len() > 63
                    || !label.starts_with(|c: char| c.is_ascii_alphanumeric())
                    || !label.ends_with(|c: char| c.is_ascii_alphanumeric())
                    || !label
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            return Err(error("MAIL_CONFIG"));
        }
        if let Some(pem) = &self.trusted_ca_pem {
            if pem.len() > 262144 {
                return Err(error("MAIL_CONFIG"));
            }
            smtp::roots(Some(pem))?;
        }
        match self.transport {
            Transport::Sendmail => {
                if cfg!(windows) || self.sendmail_executable.is_none() {
                    return Err(error("MAIL_CONFIG"));
                }
            }
            Transport::Smtp => {
                if self.smtp_host.is_none() {
                    return Err(error("MAIL_CONFIG"));
                }
            }
            Transport::Disabled => {}
        }
        Ok(())
    }
}
struct Check<'a, 'b> {
    context: &'a RuntimeContext<'b>,
    deadline: Instant,
}
impl Check<'_, '_> {
    fn run(&self) -> NativeResult<()> {
        self.context.check_cancelled()?;
        if Instant::now() >= self.deadline {
            return Err(error("MAIL_TIMEOUT"));
        }
        Ok(())
    }
}
fn fields<'a>(value: &'a Value, allowed: &[&str]) -> NativeResult<Vec<(&'a str, &'a Value)>> {
    if matches!(value,Value::List(items) if items.is_empty()) {
        return Ok(vec![]);
    }
    let Value::Map(items) = value else {
        return Err(error("MAIL_INVALID_MESSAGE"));
    };
    let mut result = Vec::new();
    for (key, value) in items.iter() {
        let MapKey::String(key) = key else {
            return Err(error("MAIL_INVALID_MESSAGE"));
        };
        if !allowed.contains(&key.as_str()) || result.iter().any(|(k, _)| *k == key.as_str()) {
            return Err(error("MAIL_INVALID_MESSAGE"));
        }
        result.push((key.as_str(), value));
    }
    Ok(result)
}
fn string(value: &Value) -> NativeResult<&str> {
    if let Value::String(s) = value {
        Ok(s)
    } else {
        Err(error("MAIL_INVALID_MESSAGE"))
    }
}
fn get<'a>(fields: &[(&str, &'a Value)], key: &str) -> Option<&'a Value> {
    fields.iter().find_map(|(k, v)| (*k == key).then_some(*v))
}
fn recipient_list(value: Option<&Value>, limit: usize) -> NativeResult<Vec<String>> {
    let mut result = vec![];
    match value {
        None => {}
        Some(Value::String(s)) => {
            if limit == 0 {
                return Err(error("MAIL_LIMIT"));
            }
            result.push(address(s)?);
        }
        Some(Value::List(items)) => {
            if items.len() > limit {
                return Err(error("MAIL_LIMIT"));
            }
            for item in items.iter() {
                result.push(address(string(item)?)?);
            }
        }
        _ => return Err(error("MAIL_INVALID_MESSAGE")),
    }
    Ok(result)
}
struct Encoded {
    bytes: Vec<u8>,
    id: String,
    sender: String,
    recipients: Vec<String>,
}
struct Sink<'a, 'b, 'c> {
    bytes: Vec<u8>,
    check: &'a Check<'b, 'c>,
    limit: usize,
    failed: Option<NativeError>,
    in_headers: bool,
    header_bytes: usize,
    separator: u32,
    header_limit: usize,
}
impl Write for Sink<'_, '_, '_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let status = self.check.run().and_then(|()| {
            if bytes.len() > self.limit.saturating_sub(self.bytes.len()) {
                Err(error("MAIL_LIMIT"))
            } else {
                Ok(())
            }
        });
        if let Err(e) = status {
            self.failed = Some(e);
            return Err(io::Error::other("mail encoding stopped"));
        }
        if self.in_headers {
            for byte in bytes {
                self.header_bytes += 1;
                self.separator = (self.separator << 8) | u32::from(*byte);
                if self.header_bytes > self.header_limit {
                    self.failed = Some(error("MAIL_LIMIT"));
                    return Err(io::Error::other("mail header limit"));
                }
                if self.separator == 0x0d0a0d0a {
                    self.in_headers = false;
                    break;
                }
            }
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn encode(
    message: &Value,
    config: &MailConfig,
    filesystem: &FilesystemPolicy,
    check: &Check<'_, '_>,
) -> NativeResult<Encoded> {
    check.run()?;
    let f = fields(
        message,
        &[
            "from",
            "to",
            "cc",
            "bcc",
            "replyTo",
            "subject",
            "text",
            "html",
            "attachments",
        ],
    )?;
    let sender = address(match get(&f, "from") {
        Some(v) => string(v)?,
        None => config
            .default_sender
            .as_deref()
            .ok_or_else(|| error("MAIL_INVALID_ADDRESS"))?,
    })?;
    let mut recipients = vec![];
    let to = recipient_list(get(&f, "to"), config.max_recipients)?;
    recipients.extend(to.iter().cloned());
    let cc = recipient_list(get(&f, "cc"), config.max_recipients - recipients.len())?;
    recipients.extend(cc.iter().cloned());
    let bcc = recipient_list(get(&f, "bcc"), config.max_recipients - recipients.len())?;
    recipients.extend(bcc);
    if recipients.is_empty() {
        return Err(error("MAIL_INVALID_ADDRESS"));
    }
    let reply = recipient_list(get(&f, "replyTo"), config.max_recipients)?;
    let subject = get(&f, "subject").map(string).transpose()?.unwrap_or("");
    if subject.len() > config.max_header_bytes {
        return Err(error("MAIL_LIMIT"));
    }
    header(subject)?;
    let mut headers = sender.len()
        + subject.len()
        + recipients.iter().map(String::len).sum::<usize>()
        + reply.iter().map(String::len).sum::<usize>();
    if headers > config.max_header_bytes {
        return Err(error("MAIL_LIMIT"));
    }
    let mut random = [0; 16];
    getrandom::fill(&mut random).map_err(|_| error("MAIL_ENCODING"))?;
    let id = format!("{:032x}@scripta.invalid", u128::from_be_bytes(random));
    let mut builder = mail_builder::MessageBuilder::new()
        .message_id(id.as_str())
        .from(sender.as_str())
        .subject(subject);
    if !to.is_empty() {
        builder = builder.to(to.iter().map(String::as_str).collect::<Vec<_>>());
    }
    if !cc.is_empty() {
        builder = builder.cc(cc.iter().map(String::as_str).collect::<Vec<_>>());
    }
    if !reply.is_empty() {
        builder = builder.reply_to(reply.iter().map(String::as_str).collect::<Vec<_>>());
    }
    let text = get(&f, "text").map(string).transpose()?;
    let html = get(&f, "html").map(string).transpose()?;
    if text.is_none() && html.is_none() {
        return Err(error("MAIL_INVALID_MESSAGE"));
    }
    let mut raw = 0usize;
    for (kind, body) in [(false, text), (true, html)] {
        if let Some(body) = body {
            // At least the raw body must fit before MIME allocation; actual transfer expansion
            // and final serialization are guarded by Sink on every library write.
            raw = raw
                .checked_add(body.len())
                .filter(|n| *n <= config.max_message_bytes)
                .ok_or_else(|| error("MAIL_LIMIT"))?;
            check.run()?;
            builder = if kind {
                builder.html_body(body)
            } else {
                builder.text_body(body)
            };
        }
    }
    let mut attachment_bytes = 0usize;
    let mut encoded_min = raw;
    let mut owned = vec![];
    if let Some(value) = get(&f, "attachments") {
        let Value::List(items) = value else {
            return Err(error("MAIL_INVALID_MESSAGE"));
        };
        if items.len() > config.max_attachments {
            return Err(error("MAIL_LIMIT"));
        }
        for item in items.iter() {
            check.run()?;
            let a = fields(item, &["path", "data", "filename", "contentType"])?;
            let name = string(get(&a, "filename").ok_or_else(|| error("MAIL_INVALID_MESSAGE"))?)?;
            let content =
                string(get(&a, "contentType").ok_or_else(|| error("MAIL_INVALID_MESSAGE"))?)?;
            if name.len() > config.max_header_bytes || content.len() > config.max_header_bytes {
                return Err(error("MAIL_LIMIT"));
            }
            header(name)?;
            header(content)?;
            let media = content
                .parse::<mime::Mime>()
                .map_err(|_| error("MAIL_INVALID_MESSAGE"))?;
            if matches!(media.type_().as_str(), "multipart" | "message") {
                return Err(error("MAIL_INVALID_MESSAGE"));
            }
            if name.is_empty() || name.contains(['/', '\\']) {
                return Err(error("MAIL_INVALID_MESSAGE"));
            }
            headers = headers
                .checked_add(name.len() + content.len())
                .filter(|n| *n <= config.max_header_bytes)
                .ok_or_else(|| error("MAIL_LIMIT"))?;
            let remaining = config.max_attachment_bytes.saturating_sub(attachment_bytes);
            let data = match (get(&a, "path"), get(&a, "data")) {
                (Some(path), None) => {
                    let mut input = filesystem
                        .open_read(check.context, string(path)?)
                        .map_err(|e| sanitized(e, "MAIL_ATTACHMENT"))?;
                    let length = usize::try_from(
                        input
                            .metadata()
                            .map_err(|_| error("MAIL_ATTACHMENT"))?
                            .len(),
                    )
                    .map_err(|_| error("MAIL_LIMIT"))?;
                    if length > remaining
                        || encoded_min.saturating_add(length.saturating_add(2) / 3 * 4)
                            > config.max_message_bytes
                    {
                        return Err(error("MAIL_LIMIT"));
                    }
                    let mut data = vec![];
                    let mut buffer = [0u8; 8192];
                    loop {
                        check.run()?;
                        let count = input
                            .read(&mut buffer)
                            .map_err(|_| error("MAIL_ATTACHMENT"))?;
                        if count == 0 {
                            break;
                        }
                        if count > remaining.saturating_sub(data.len()) {
                            return Err(error("MAIL_LIMIT"));
                        }
                        data.extend_from_slice(&buffer[..count]);
                    }
                    data
                }
                (None, Some(Value::Bytes(bytes))) => {
                    if bytes.len() > remaining
                        || encoded_min.saturating_add(bytes.len().saturating_add(2) / 3 * 4)
                            > config.max_message_bytes
                    {
                        return Err(error("MAIL_LIMIT"));
                    }
                    bytes.to_vec()
                }
                _ => return Err(error("MAIL_INVALID_MESSAGE")),
            };
            encoded_min = encoded_min.saturating_add(data.len().saturating_add(2) / 3 * 4);
            if encoded_min > config.max_message_bytes {
                return Err(error("MAIL_LIMIT"));
            }
            attachment_bytes += data.len();
            owned.push((content, name, data));
        }
    }
    for (content, name, data) in &owned {
        check.run()?;
        builder = builder.attachment(*content, *name, data.as_slice());
    }
    let limit = config
        .max_message_bytes
        .min(check.context.max_value_bytes.unwrap_or(usize::MAX));
    let mut sink = Sink {
        bytes: vec![],
        check,
        limit,
        failed: None,
        in_headers: true,
        header_bytes: 0,
        separator: 0,
        header_limit: config.max_header_bytes,
    };
    if builder.write_to(&mut sink).is_err() {
        return Err(sink.failed.take().unwrap_or_else(|| error("MAIL_ENCODING")));
    }
    check.run()?;
    // Bound the actual encoded top-level headers as well as input metadata.
    let header_end = sink
        .bytes
        .windows(4)
        .position(|b| b == b"\r\n\r\n")
        .ok_or_else(|| error("MAIL_ENCODING"))?
        + 4;
    if header_end > config.max_header_bytes {
        return Err(error("MAIL_LIMIT"));
    }
    Ok(Encoded {
        bytes: sink.bytes,
        id: format!("<{id}>"),
        sender,
        recipients,
    })
}
/// Mail is always registered; disabled hosts get a deterministic MailError.
pub fn register(
    runtime: &mut Runtime,
    config: MailConfig,
    filesystem: FilesystemPolicy,
    process: ProcessConfig,
) -> NativeResult<()> {
    config.validate()?;
    register_prepared(
        runtime,
        config,
        crate::filesystem::PreparedFilesystemPolicy::new(filesystem)?,
        process,
    )
}

pub(crate) fn register_prepared(
    runtime: &mut Runtime,
    config: MailConfig,
    filesystem: crate::filesystem::PreparedFilesystemPolicy,
    process: ProcessConfig,
) -> NativeResult<()> {
    config.validate()?;
    let filesystem = filesystem.into_policy();
    runtime.register(
        "Mail::send",
        NativeFunction::new(
            NativeSignature::new(vec![NativeType::Map], NativeType::Map)
                .with_optional(vec![NativeType::Map]),
            move |context, args| {
                context.check_cancelled()?;
                if config.transport == Transport::Disabled {
                    return Err(error("MAIL_NOT_CONFIGURED"));
                }
                match config.transport {
                    Transport::Sendmail => context.permissions.require("process.execute")?,
                    Transport::Smtp => context.permissions.require("network.connect")?,
                    Transport::Disabled => unreachable!(),
                };
                let mut timeout = config.timeout_ms;
                if let Some(options) = args.get(1) {
                    for (_, value) in fields(options, &["timeoutMs"])
                        .map_err(|_| error("MAIL_INVALID_OPTIONS"))?
                    {
                        let Value::Int(n) = value else {
                            return Err(error("MAIL_INVALID_OPTIONS"));
                        };
                        timeout = u64::try_from(*n)
                            .ok()
                            .filter(|n| *n > 0 && *n <= config.timeout_ms)
                            .ok_or_else(|| error("MAIL_INVALID_OPTIONS"))?;
                    }
                }
                let check = Check {
                    context,
                    deadline: Instant::now() + Duration::from_millis(timeout),
                };
                let encoded = encode(&args[0], &config, &filesystem, &check)?;
                check.run()?;
                let result_bytes = 4 * std::mem::size_of::<Value>()
                    + 3 * MapKey::LOGICAL_BYTES
                    + 9
                    + 9
                    + 8
                    + encoded.id.len()
                    + 8;
                if context
                    .max_value_bytes
                    .is_some_and(|max| result_bytes > max)
                {
                    return Err(crate::bytes::resource(
                        "mail result exceeds execution value byte limit",
                    ));
                }
                let duration = check.deadline.saturating_duration_since(Instant::now());
                match config.transport {
                    Transport::Sendmail => {
                        let mut arguments = config.sendmail_arguments.clone();
                        arguments.extend([
                            "-i".into(),
                            "-f".into(),
                            encoded.sender.clone(),
                            "--".into(),
                        ]);
                        arguments.extend(encoded.recipients.iter().cloned());
                        crate::process::submit_mail(
                            context,
                            config.sendmail_executable.as_ref().unwrap(),
                            &arguments,
                            &encoded.bytes,
                            duration,
                            config.max_output_bytes,
                            &process,
                        )?;
                    }
                    Transport::Smtp => {
                        smtp::submit(&config, &encoded, &check)?;
                    }
                    Transport::Disabled => unreachable!(),
                }
                Ok(Value::map(vec![
                    (
                        MapKey::String("messageId".into()),
                        Value::String(encoded.id),
                    ),
                    (
                        MapKey::String("transport".into()),
                        Value::String(
                            if config.transport == Transport::Sendmail {
                                "sendmail"
                            } else {
                                "smtp"
                            }
                            .into(),
                        ),
                    ),
                    (MapKey::String("accepted".into()), Value::Bool(true)),
                ]))
            },
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use scr_runtime::{ContextOptions, RuntimeOptions};
    use std::sync::{Arc, atomic::AtomicBool};
    #[cfg(unix)]
    use std::{sync::atomic::Ordering, thread};
    #[cfg(unix)]
    fn fixture() -> (tempfile::TempDir, MailConfig) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sendmail-fixture");
        std::fs::write(
            &path,
            include_bytes!("../../../tests/fixtures/fake-sendmail.py"),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let config = MailConfig {
            transport: Transport::Sendmail,
            sendmail_executable: Some(path),
            default_sender: Some("sender@example.test".into()),
            ..Default::default()
        };
        (dir, config)
    }
    fn runtime(
        dir: &std::path::Path,
        config: MailConfig,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Runtime {
        let mut runtime = Runtime::with_options(RuntimeOptions {
            interrupt_flag: cancel,
            context: ContextOptions {
                working_directory: dir.to_owned(),
                ..Default::default()
            },
            ..Default::default()
        });
        crate::register_with_options(
            &mut runtime,
            crate::StdlibOptions {
                mail: config,
                ..Default::default()
            },
        )
        .unwrap();
        runtime
    }
    #[cfg(unix)]
    const MESSAGE: &str = "['to'=>['to@example.test'],'bcc'=>['hidden@example.test'],'subject'=>'café 世界','text'=>\"hello\\n.\\nbye\",'html'=>'<b>hello</b>','attachments'=>[['data'=>Hex::decode('00ff1020'),'filename'=>'résumé.txt','contentType'=>'application/octet-stream']]]";
    #[test]
    #[cfg(unix)]
    fn mime_unicode_bcc_envelope_attachments_and_literal_sendmail_arguments() {
        let _guard = crate::DESCRIPTOR_LIFECYCLE_TEST
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        use mailparse::MailHeaderMap;
        let (dir, config) = fixture();
        let mut rt = runtime(dir.path(), config, None);
        rt.execute_source(
            &format!("$r=Mail::send({MESSAGE});echo str($r['accepted']);"),
            &mut vec![],
        )
        .unwrap();
        let args: Vec<String> =
            serde_json::from_slice(&std::fs::read(dir.path().join("mail-arguments.json")).unwrap())
                .unwrap();
        assert_eq!(
            args,
            [
                "-i",
                "-f",
                "sender@example.test",
                "--",
                "to@example.test",
                "hidden@example.test"
            ]
        );
        let bytes = std::fs::read(dir.path().join("message.eml")).unwrap();
        let parsed = mailparse::parse_mail(&bytes).unwrap();
        assert_eq!(
            parsed.headers.get_first_value("Subject").as_deref(),
            Some("café 世界")
        );
        assert!(parsed.headers.get_first_value("Bcc").is_none());
        assert!(!String::from_utf8_lossy(&bytes).contains("hidden@example.test"));
        assert!(parsed.headers.get_first_value("Date").is_some());
        assert!(
            parsed
                .headers
                .get_first_value("Message-ID")
                .unwrap()
                .ends_with("@scripta.invalid>")
        );
        assert_eq!(parsed.ctype.mimetype, "multipart/mixed");
        assert_eq!(parsed.subparts[0].ctype.mimetype, "multipart/alternative");
        assert_eq!(
            parsed.subparts[0].subparts[0].get_body().unwrap(),
            "hello\r\n.\r\nbye"
        );
        assert_eq!(parsed.subparts[1].get_body_raw().unwrap(), [0, 255, 16, 32]);
        assert_eq!(
            parsed.subparts[1]
                .get_content_disposition()
                .params
                .get("filename")
                .map(String::as_str),
            Some("résumé.txt")
        );
    }
    #[test]
    #[cfg(unix)]
    fn regular_file_attachment_and_failures_preserve_assignment_and_do_not_submit() {
        let _guard = crate::DESCRIPTOR_LIFECYCLE_TEST
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (dir, config) = fixture();
        std::fs::write(dir.path().join("input.bin"), [0, 1, 255]).unwrap();
        let mut rt = runtime(dir.path(), config, None);
        rt.execute_source("Mail::send(['to'=>'to@example.test','text'=>'ok','attachments'=>[['path'=>'input.bin','filename'=>'file.bin','contentType'=>'application/octet-stream']]]);",&mut vec![]).unwrap();
        let bytes = std::fs::read(dir.path().join("message.eml")).unwrap();
        assert_eq!(
            mailparse::parse_mail(&bytes).unwrap().subparts[1]
                .get_body_raw()
                .unwrap(),
            [0, 1, 255]
        );
        std::fs::remove_file(dir.path().join("mail-pid")).unwrap();
        for fields in [
            "'subject'=>\"bad\\r\\nBcc: steal@example.test\",'text'=>'ok'",
            "'from'=>'bad address','text'=>'ok'",
            "'headers'=>['X-Test'=>'bad'],'text'=>'ok'",
            "'text'=>'ok','attachments'=>[['path'=>'missing','filename'=>'x','contentType'=>'text/plain']]",
            "'text'=>'ok','attachments'=>[['path'=>'.','filename'=>'x','contentType'=>'text/plain']]",
            "'text'=>'ok','attachments'=>[['data'=>'not bytes','filename'=>'x','contentType'=>'text/plain']]",
            "'text'=>'ok','attachments'=>[['data'=>Bytes::encodeUtf8('nested'),'filename'=>'x','contentType'=>'multipart/mixed']]",
        ] {
            let e = rt
                .execute_source(
                    &format!(
                        "$saved='unchanged';$saved=Mail::send(['to'=>'to@example.test',{fields}]);"
                    ),
                    &mut vec![],
                )
                .unwrap_err();
            assert!(e.message.starts_with("MailError:"), "{e:?}");
            assert_eq!(
                rt.get_global("saved"),
                Some(&Value::String("unchanged".into()))
            );
            assert!(!dir.path().join("mail-pid").exists());
        }
    }
    #[test]
    #[cfg(unix)]
    fn owned_process_rejection_output_timeout_cancellation_and_cleanup() {
        let _guard = crate::DESCRIPTOR_LIFECYCLE_TEST
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (dir, mut config) = fixture();
        for (mode, code) in [
            ("reject", "MAIL_REJECTED"),
            ("output", "MAIL_OUTPUT_LIMIT"),
            ("wait", "MAIL_UNCERTAIN"),
        ] {
            std::fs::write(dir.path().join("mail-mode"), mode).unwrap();
            config.timeout_ms = if mode == "wait" { 200 } else { 2000 };
            config.max_output_bytes = 1024;
            let mut rt = runtime(dir.path(), config.clone(), None);
            let e = rt
                .execute_source(
                    "Mail::send(['to'=>'to@example.test','text'=>'x']);",
                    &mut vec![],
                )
                .unwrap_err();
            assert!(e.message.contains(code), "{e:?}");
            assert!(!e.message.contains("PRIVATE_TRANSPORT_RESPONSE"));
            let pid = std::fs::read_to_string(dir.path().join("mail-pid")).unwrap();
            assert!(
                !std::process::Command::new("kill")
                    .args(["-0", pid.trim()])
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .unwrap()
                    .success()
            );
        }
        config.timeout_ms = 3000;
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let path = dir.path().join("mail-pid");
        std::fs::remove_file(&path).unwrap();
        let trigger = thread::spawn(move || {
            for _ in 0..400 {
                if path.exists() {
                    flag.store(true, Ordering::Relaxed);
                    return;
                }
                thread::sleep(Duration::from_millis(5));
            }
            panic!("child did not start");
        });
        let mut rt = runtime(dir.path(), config, Some(cancel));
        let e = rt
            .execute_source(
                "Mail::send(['to'=>'to@example.test','text'=>'x']);",
                &mut vec![],
            )
            .unwrap_err();
        trigger.join().unwrap();
        assert!(e.message.contains("Interrupted"), "{e:?}");
        let pid = std::fs::read_to_string(dir.path().join("mail-pid")).unwrap();
        assert!(
            !std::process::Command::new("kill")
                .args(["-0", pid.trim()])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap()
                .success()
        );
    }
    #[test]
    #[cfg(unix)]
    fn exact_and_plus_one_attachment_recipient_and_message_limits() {
        let _guard = crate::DESCRIPTOR_LIFECYCLE_TEST
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let (dir, mut config) = fixture();
        config.max_attachment_bytes = 4;
        config.max_attachments = 1;
        config.max_recipients = 2;
        let mut rt = runtime(dir.path(), config.clone(), None);
        rt.execute_source(&format!("Mail::send({MESSAGE});"), &mut vec![])
            .unwrap();
        const PLAIN: &str = "['to'=>'to@example.test','text'=>'x']";
        rt.execute_source(&format!("Mail::send({PLAIN});"), &mut vec![])
            .unwrap();
        let serialized = std::fs::read(dir.path().join("message.eml")).unwrap();
        let len = serialized.len();
        let header_len = serialized
            .windows(4)
            .position(|b| b == b"\r\n\r\n")
            .unwrap()
            + 4;
        let mut exact_headers = config.clone();
        exact_headers.max_header_bytes = header_len;
        runtime(dir.path(), exact_headers, None)
            .execute_source(&format!("Mail::send({PLAIN});"), &mut vec![])
            .unwrap();
        // Single-part serialization has no random MIME boundary; Message-ID is
        // fixed-width. This measures the actual encoded exact/plus-one limit.
        let mut exact = config.clone();
        exact.max_message_bytes = len;
        let mut rt = runtime(dir.path(), exact, None);
        rt.execute_source(&format!("Mail::send({PLAIN});"), &mut vec![])
            .unwrap();
        for (field, value) in [
            ("bytes", 3),
            ("attachments", 0),
            ("recipients", 1),
            ("message", len - 1),
            ("headers", header_len - 1),
        ] {
            let mut c = config.clone();
            match field {
                "bytes" => c.max_attachment_bytes = value,
                "attachments" => c.max_attachments = value,
                "recipients" => c.max_recipients = value,
                "headers" => c.max_header_bytes = value,
                _ => c.max_message_bytes = value,
            };
            let mut rt = runtime(dir.path(), c, None);
            assert!(
                rt.execute_source(
                    &format!(
                        "Mail::send({});",
                        if matches!(field, "message" | "headers") {
                            PLAIN
                        } else {
                            MESSAGE
                        }
                    ),
                    &mut vec![]
                )
                .unwrap_err()
                .message
                .contains("MAIL_LIMIT")
            );
        }
    }
    #[test]
    fn disabled_mail_is_explicit() {
        let dir = tempfile::tempdir().unwrap();
        let mut rt = runtime(dir.path(), MailConfig::default(), None);
        assert!(
            rt.execute_source(
                "Mail::send(['to'=>'x@example.test','text'=>'x']);",
                &mut vec![]
            )
            .unwrap_err()
            .message
            .contains("MAIL_NOT_CONFIGURED")
        );
    }
}

#[cfg(test)]
mod boundary_tests {
    use super::*;
    use scr_runtime::RuntimeOptions;
    fn smtp_runtime(
        cancel: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    ) -> (Runtime, std::net::TcpListener) {
        // Even a regression in early rejection can only reach this owned listener,
        // never an existing local mail service.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut runtime = Runtime::with_options(RuntimeOptions {
            interrupt_flag: cancel,
            ..Default::default()
        });
        crate::register_with_options(
            &mut runtime,
            crate::StdlibOptions {
                mail: MailConfig {
                    transport: Transport::Smtp,
                    smtp_host: Some("127.0.0.1".into()),
                    smtp_tls: TlsMode::Plain,
                    smtp_port: listener.local_addr().unwrap().port(),
                    default_sender: Some("sender@example.test".into()),
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .unwrap();
        (runtime, listener)
    }
    #[test]
    fn script_options_cannot_select_transports_stream_or_raise_host_limits() {
        let (mut rt, _listener) = smtp_runtime(None);
        for options in [
            "['timeoutMs'=>0]",
            "['timeoutMs'=>30001]",
            "['transport'=>'smtp']",
            "['stream'=>true]",
            "['timeoutMs'=>'100']",
        ] {
            let e = rt
                .execute_source(
                    &format!("Mail::send(['to'=>'to@example.test','text'=>'x'],{options});"),
                    &mut vec![],
                )
                .unwrap_err();
            assert!(e.message.contains("MAIL_INVALID_OPTIONS"), "{e:?}");
        }
    }
    #[test]
    fn synchronous_smtp_rejects_nested_async_execution_without_starting_io() {
        let (mut rt, _listener) = smtp_runtime(None);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let error = runtime.block_on(async {
            rt.execute_source(
                "Mail::send(['to'=>'to@example.test','text'=>'x']);",
                &mut vec![],
            )
            .unwrap_err()
        });
        assert!(error.message.contains("MAIL_ASYNC_CONTEXT"));
    }
    #[test]
    fn existing_host_network_ban_is_preserved() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut options = RuntimeOptions::default();
        options
            .context
            .permissions
            .allowed
            .remove("network.connect");
        let mut rt = Runtime::with_options(options);
        crate::register_with_options(
            &mut rt,
            crate::StdlibOptions {
                mail: MailConfig {
                    transport: Transport::Smtp,
                    smtp_host: Some("127.0.0.1".into()),
                    smtp_tls: TlsMode::Plain,
                    smtp_port: listener.local_addr().unwrap().port(),
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .unwrap();
        let e = rt
            .execute_source(
                "Mail::send(['to'=>'to@example.test','text'=>'x']);",
                &mut vec![],
            )
            .unwrap_err();
        assert!(e.message.starts_with("PermissionError:"));
    }
    #[test]
    fn cancellation_during_mime_encoding_preserves_fatal_interruption() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        let flag = Arc::new(AtomicBool::new(false));
        let ready = Arc::new(AtomicBool::new(false));
        let (mut rt, _listener) = smtp_runtime(Some(flag.clone()));
        rt.set_global("body", Value::String("é".repeat(2 * 1024 * 1024)))
            .unwrap();
        let signal = ready.clone();
        rt.register(
            "Signal::ready",
            NativeFunction::new(
                NativeSignature::new(vec![], NativeType::Null),
                move |_, _| {
                    signal.store(true, Ordering::Relaxed);
                    Ok(Value::Null)
                },
            ),
        )
        .unwrap();
        let trigger = std::thread::spawn(move || {
            while !ready.load(Ordering::Relaxed) {
                std::thread::yield_now();
            }
            std::thread::sleep(Duration::from_millis(2));
            flag.store(true, Ordering::Relaxed);
        });
        let e = rt
            .execute_source(
                "Signal::ready();Mail::send(['to'=>'to@example.test','text'=>$body]);",
                &mut vec![],
            )
            .unwrap_err();
        trigger.join().unwrap();
        assert!(e.message.contains("Interrupted"), "{e:?}");
    }
    #[test]
    fn reference_and_signature_are_available_without_configuration() {
        assert!(include_str!("../../../docs/standard-library.md").contains("Mail::send(message:"));
        let mut rt = Runtime::new();
        crate::register(&mut rt).unwrap();
        for source in ["Mail::send();", "Mail::send(42);"] {
            assert!(
                rt.execute_source(source, &mut vec![])
                    .unwrap_err()
                    .message
                    .starts_with("TypeError:")
            );
        }
    }
}
