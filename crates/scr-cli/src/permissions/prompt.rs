//! Host terminal input, entirely separate from script stdin/request transports.
use scr_runtime::{
    NativeError, NativeResult, PermissionPrompt, PermissionPromptChoice as Choice,
    PermissionPromptRequest,
    permissions::{Resource, Scope},
};
use std::{
    fs::{File, OpenOptions},
    io::{IsTerminal, Read, Write},
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};
static BUSY: AtomicBool = AtomicBool::new(false);
struct Permit;
impl Drop for Permit {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::Release);
    }
}
struct Terminal {
    input: File,
    output: File,
    script: String,
    cancellation: Option<Arc<AtomicBool>>,
}
fn escaped(value: &str) -> String {
    let mut result = String::new();
    for c in value.chars() {
        let fragment = c.escape_default().to_string();
        if result.len() + fragment.len() > 1024 {
            result.push_str("...");
            break;
        }
        result.push_str(&fragment);
    }
    result
}
fn exact(value: &str) -> Option<String> {
    (value
        .chars()
        .map(|c| c.escape_default().count())
        .sum::<usize>()
        <= 1024)
        .then(|| escaped(value))
}
fn message(script: &str, request: &PermissionPromptRequest) -> Option<String> {
    let resource = match request.rule.scope() {
        Scope::All => "all resources".into(),
        Scope::Tree(path) => format!("tree {}", exact(path.as_path().to_str()?)?),
        Scope::Endpoint(endpoint) => exact(&endpoint.to_string())?,
        Scope::Exact(Resource::Path(path)) => exact(path.as_path().to_str()?)?,
        Scope::Exact(Resource::Environment(name) | Resource::Database(name)) => exact(name)?,
        Scope::Exact(Resource::Executable(identity)) => exact(identity.path().as_path().to_str()?)?,
        _ => return None,
    };
    Some(format!(
        "\nScripta permission: '{}'\n  {}: {} ({})\n  Resource: '{}'\n[y] allow this scope, [a] allow category for this execution, [n] deny: ",
        escaped(script),
        request.rule.permission(),
        escaped(&request.operation),
        "execution only",
        resource
    ))
}
fn answer(input: &mut impl Read) -> std::io::Result<Choice> {
    let mut bytes = Vec::new();
    let mut invalid = false;
    loop {
        let mut byte = [0];
        match input.read(&mut byte) {
            Ok(0) => return Ok(Choice::Deny),
            Ok(_) if byte[0] == b'\n' => break,
            Ok(_) => {
                if bytes.len() < 64 {
                    bytes.push(byte[0]);
                } else {
                    invalid = true;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    if invalid {
        return Ok(Choice::Deny);
    }
    let Ok(value) = std::str::from_utf8(&bytes) else {
        return Ok(Choice::Deny);
    };
    Ok(match value.trim().to_ascii_lowercase().as_str() {
        "y" => Choice::Resource,
        "a" => Choice::Category,
        _ => Choice::Deny,
    })
}
impl PermissionPrompt for Terminal {
    fn request(&self, request: &PermissionPromptRequest) -> NativeResult<Choice> {
        let cancelled = || {
            self.cancellation
                .as_ref()
                .is_some_and(|flag| flag.load(Ordering::Relaxed))
        };
        if cancelled() {
            return Err(NativeError::new("Interrupted", "execution interrupted"));
        }
        if BUSY
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok(Choice::Deny);
        }
        let permit = Permit;
        let (Ok(mut input), Ok(mut output)) = (self.input.try_clone(), self.output.try_clone())
        else {
            return Ok(Choice::Deny);
        };
        let Some(text) = message(&self.script, request) else {
            return Ok(Choice::Deny);
        };
        let (sender, receiver) = mpsc::sync_channel(1);
        if std::thread::Builder::new()
            .name("scripta-permission-terminal".into())
            .spawn(move || {
                let permit = permit;
                let choice = output
                    .write_all(text.as_bytes())
                    .and_then(|()| output.flush())
                    .and_then(|()| answer(&mut input))
                    .unwrap_or(Choice::Deny);
                drop(permit);
                let _ = sender.send(choice);
            })
            .is_err()
        {
            return Ok(Choice::Deny);
        }
        loop {
            if cancelled() {
                return Err(NativeError::new("Interrupted", "execution interrupted"));
            }
            match receiver.recv_timeout(Duration::from_millis(10)) {
                Ok(choice) => return Ok(choice),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(Choice::Deny),
            }
        }
    }
}
pub(super) fn install(options: &mut scr_runtime::RuntimeOptions, script: &Path, disabled: bool) {
    options.context.permissions = options.context.permissions.clone().without_prompt_service();
    if disabled || !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        return;
    }
    #[cfg(unix)]
    let paths = ("/dev/tty", "/dev/tty");
    #[cfg(windows)]
    let paths = ("CONIN$", "CONOUT$");
    #[cfg(not(any(unix, windows)))]
    {
        let _ = script;
        return;
    }
    #[cfg(any(unix, windows))]
    {
        let (Ok(input), Ok(output)) = (
            OpenOptions::new().read(true).open(paths.0),
            OpenOptions::new().write(true).open(paths.1),
        ) else {
            return;
        };
        if !input.is_terminal() || !output.is_terminal() {
            return;
        }
        let cancellation = options.interrupt_flag.clone();
        let service = Terminal {
            input,
            output,
            script: script
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("[script]")
                .into(),
            cancellation: cancellation.clone(),
        };
        options.context.permissions = options
            .context
            .permissions
            .clone()
            .with_prompt_service(Arc::new(service), cancellation);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn terminal_answers_are_bounded_explicit_and_handle_lf_crlf_eof() {
        for (mut bytes, expected) in [
            (b"y\n".as_slice(), Choice::Resource),
            (b"A\r\n", Choice::Category),
            (b"n\n", Choice::Deny),
            (b"yes\n", Choice::Deny),
            (b"y", Choice::Deny),
            (b"\x1by\n", Choice::Deny),
        ] {
            assert_eq!(answer(&mut bytes).unwrap(), expected);
        }
        assert_eq!(
            answer(
                &mut [b' '; 65]
                    .into_iter()
                    .chain(*b"\n")
                    .collect::<Vec<_>>()
                    .as_slice()
            )
            .unwrap(),
            Choice::Deny
        );
        assert_eq!(
            escaped("safe\x1b[31m\n\u{202e}"),
            "safe\\u{1b}[31m\\n\\u{202e}"
        );
        assert!(escaped(&"é".repeat(2000)).len() <= 1027);
        let request = PermissionPromptRequest {
            rule: scr_runtime::permissions::Rule::new(
                scr_runtime::permissions::Permission::Env,
                Scope::Exact(Resource::environment(&"X".repeat(1100)).unwrap()),
            )
            .unwrap(),
            operation: "permission_request".into(),
        };
        assert!(message("script", &request).is_none());
    }
}
