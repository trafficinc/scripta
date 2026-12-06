//! Parent-owned, opt-in diagnostic output. No resource text crosses this boundary.
use scr_runtime::{NativeError, NativeResult, PermissionAudit, PermissionAuditEvent};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, Write},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};
pub const MAX_RECORDS: usize = 4096;
pub const MAX_BYTES: usize = 1024 * 1024;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Text,
    Json,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Record {
    category: String,
    operation: String,
    allowed: bool,
    source: String,
    resource_kind: String,
    resource_id: Option<u64>,
}
impl Record {
    pub fn new(event: &PermissionAuditEvent) -> NativeResult<Self> {
        if [event.operation, event.source, event.resource_kind]
            .iter()
            .any(|value| value.len() > 64)
        {
            return Err(error());
        }
        let record = Self {
            category: event.category.to_string(),
            operation: event.operation.into(),
            allowed: event.allowed,
            source: event.source.into(),
            resource_kind: event.resource_kind.into(),
            resource_id: event.resource_id,
        };
        if !record.valid() {
            return Err(error());
        }
        Ok(record)
    }
    fn valid(&self) -> bool {
        self.category
            .parse::<scr_runtime::permissions::Permission>()
            .is_ok()
            && scr_runtime::permission_audit_operation(&self.operation)
            && matches!(
                self.source.as_str(),
                "policy"
                    | "missing"
                    | "explicit_deny"
                    | "host_ceiling"
                    | "revoked"
                    | "unsupported"
                    | "unavailable"
                    | "host_switch"
                    | "request"
                    | "reduction"
                    | "host_request"
            )
            && matches!(
                self.resource_kind.as_str(),
                "category"
                    | "path"
                    | "environment"
                    | "database"
                    | "executable"
                    | "network"
                    | "endpoint"
            )
            && (self.resource_kind == "category") == self.resource_id.is_none()
    }
}
struct State {
    writer: Box<dyn Write + Send>,
    records: usize,
    bytes: usize,
    failed: bool,
    stop: Option<Arc<AtomicBool>>,
}
pub(crate) struct Sink {
    state: Mutex<State>,
    format: Format,
}
impl std::fmt::Debug for Sink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ParentPermissionAudit")
    }
}
pub(super) fn error() -> NativeError {
    NativeError::new(
        "AuditError",
        "permission audit output failed or exceeded its limit",
    )
}
impl Sink {
    pub fn open(format: Format, path: Option<&Path>) -> Result<Arc<Self>, String> {
        let writer: Box<dyn Write + Send> = match path {
            None => Box::new(io::stderr()),
            Some(path) => {
                if path.as_os_str().is_empty() || path == Path::new("-") {
                    return Err(
                        "permission audit requires a new diagnostic file, never stdout".into(),
                    );
                }
                let mut options = std::fs::OpenOptions::new();
                options.write(true).create_new(true);
                #[cfg(unix)]
                {
                    use std::os::unix::fs::OpenOptionsExt;
                    options.mode(0o600);
                }
                Box::new(options.open(path).map_err(|_| "cannot create permission audit file (existing destinations are never replaced)")?)
            }
        };
        Ok(Arc::new(Self::new(format, writer)))
    }
    fn new(format: Format, writer: Box<dyn Write + Send>) -> Self {
        Self {
            state: Mutex::new(State {
                writer,
                records: 0,
                bytes: 0,
                failed: false,
                stop: None,
            }),
            format,
        }
    }
    pub fn cancel_on_failure(&self, stop: Arc<AtomicBool>) -> NativeResult<()> {
        self.state.lock().map_err(|_| error())?.stop = Some(stop);
        Ok(())
    }
    pub fn record_for(&self, execution: &str, record: &Record) -> NativeResult<()> {
        if !record.valid()
            || !(execution == "foreground"
                || execution.len() == 32 && execution.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(error());
        }
        let mut state = self.state.lock().map_err(|_| error())?;
        if state.failed {
            return Err(error());
        }
        #[derive(Serialize)]
        struct Line<'a> {
            version: u8,
            event: &'static str,
            execution: &'a str,
            sequence: usize,
            #[serde(flatten)]
            record: &'a Record,
        }
        let bytes = match self.format {
            Format::Json => { let mut bytes = serde_json::to_vec(&Line { version: 1, event: "permission", execution, sequence: state.records+1, record }).map_err(|_| error())?; bytes.push(b'\n'); bytes },
            Format::Text => format!("permission-audit v1 execution={} sequence={} category={} operation={} decision={} source={} resource={}:{}\n", execution, state.records+1, record.category, record.operation, if record.allowed { "allow" } else { "deny" }, record.source, record.resource_kind, record.resource_id.map(|id| format!("{id:016x}")).unwrap_or_else(|| "all".into())).into_bytes(),
        };
        let result = if bytes.len() > 1024
            || state.records >= MAX_RECORDS
            || bytes.len() > MAX_BYTES.saturating_sub(state.bytes)
        {
            Err(io::Error::other("audit limit"))
        } else {
            state
                .writer
                .write_all(&bytes)
                .and_then(|()| state.writer.flush())
        };
        if result.is_err() {
            state.failed = true;
            if let Some(stop) = &state.stop {
                stop.store(true, Ordering::Release);
            }
            return Err(error());
        }
        state.records += 1;
        state.bytes += bytes.len();
        Ok(())
    }
    pub fn finish(&self) -> Result<(), String> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| "permission audit state unavailable")?;
        if state.failed || state.writer.flush().is_err() {
            state.failed = true;
            return Err(error().to_string());
        }
        Ok(())
    }
}
impl PermissionAudit for Sink {
    fn record(&self, event: &PermissionAuditEvent) -> NativeResult<()> {
        self.record_for("foreground", &Record::new(event)?)
    }
}
pub(crate) fn finish(sink: &Option<Arc<Sink>>) -> Result<(), String> {
    sink.as_ref()
        .map(|sink| sink.finish())
        .transpose()
        .map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[derive(Clone, Default)]
    struct Capture(Arc<Mutex<Vec<u8>>>);
    impl Write for Capture {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    fn event() -> PermissionAuditEvent {
        PermissionAuditEvent {
            category: scr_runtime::permissions::Permission::Env,
            operation: "environment.read",
            allowed: true,
            source: "policy",
            resource_kind: "environment",
            resource_id: Some(42),
        }
    }
    #[test]
    fn record_and_byte_limits_are_exact_and_failure_is_sticky() {
        let output = Capture::default();
        let sink = Sink::new(Format::Text, Box::new(output.clone()));
        for _ in 0..MAX_RECORDS {
            sink.record(&event()).unwrap();
        }
        assert_eq!(
            output
                .0
                .lock()
                .unwrap()
                .iter()
                .filter(|b| **b == b'\n')
                .count(),
            MAX_RECORDS
        );
        let before = output.0.lock().unwrap().len();
        assert!(sink.record(&event()).is_err());
        assert_eq!(output.0.lock().unwrap().len(), before);
        assert!(sink.finish().is_err());
        let output = Capture::default();
        let sink = Sink::new(Format::Json, Box::new(output.clone()));
        sink.record(&event()).unwrap();
        let first = output.0.lock().unwrap().clone();
        let record: serde_json::Value = serde_json::from_slice(&first).unwrap();
        assert_eq!(record["version"], 1);
        assert_eq!(record["event"], "permission");
        // Same-width sequence number gives the same encoded length.
        sink.state.lock().unwrap().bytes = MAX_BYTES - first.len();
        sink.record(&event()).unwrap();
        assert_eq!(sink.state.lock().unwrap().bytes, MAX_BYTES);
        assert!(sink.record(&event()).is_err());
    }
    #[test]
    fn write_and_flush_failures_cancel_the_host_and_fail_finish() {
        struct Broken(bool);
        impl Write for Broken {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                if self.0 {
                    Err(io::Error::other("PRIVATE_WRITE_DETAIL"))
                } else {
                    Ok(bytes.len())
                }
            }
            fn flush(&mut self) -> io::Result<()> {
                Err(io::Error::other("PRIVATE_FLUSH_DETAIL"))
            }
        }
        for write in [true, false] {
            let sink = Sink::new(Format::Json, Box::new(Broken(write)));
            let flag = Arc::new(AtomicBool::new(false));
            sink.cancel_on_failure(flag.clone()).unwrap();
            let error = sink.record(&event()).unwrap_err();
            assert!(!error.to_string().contains("PRIVATE_"));
            assert!(flag.load(Ordering::Acquire));
            assert!(sink.finish().is_err());
        }
    }
    #[test]
    fn arbitrary_worker_labels_are_rejected_without_emitting_text() {
        let output = Capture::default();
        let sink = Sink::new(Format::Json, Box::new(output.clone()));
        let mut record = Record::new(&event()).unwrap();
        record.operation = "SECRET\\nINJECTED".into();
        assert!(sink.record_for("foreground", &record).is_err());
        assert!(output.0.lock().unwrap().is_empty());
    }
}

#[cfg(test)]
mod worker_tests {
    use super::*;
    #[test]
    fn failed_parent_write_is_not_acknowledged_and_worker_authority_is_invalidated() {
        struct Broken;
        impl Write for Broken {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::other("private host detail"))
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let sink = Arc::new(Sink::new(Format::Json, Box::new(Broken)));
        let mut prepared = super::super::Prepared::legacy();
        prepared.audit = Some(sink.clone());
        let factory =
            super::super::control::Factory::new(&prepared, Path::new("audit.scripta"), false)
                .unwrap();
        let _lease = factory.begin_for(Path::new("audit.scripta")).unwrap();
        let mut options = scr_runtime::RuntimeOptions::default();
        super::super::control::install(&_lease.startup, &mut options).unwrap();
        assert_eq!(
            options
                .context
                .permissions
                .require("environment.read")
                .unwrap_err()
                .kind,
            "AuditError"
        );
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while !options
            .interrupt_flag
            .as_ref()
            .unwrap()
            .load(Ordering::Acquire)
        {
            assert!(std::time::Instant::now() < deadline);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(options.context.permissions.manager().generation().is_none());
        assert!(sink.finish().is_err());
    }
}
