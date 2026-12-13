use crate::uploads::{MultipartMeta, WirePath};
use scr_runtime::{ExecutionCleanupStatus, NativeResult, Runtime, RuntimeOptions, SourceFile};
use serde::{Deserialize, Serialize};
use std::{cell::RefCell, rc::Rc};
use std::{
    io::{self, Read, Write},
    path::PathBuf,
    sync::Arc,
};

pub(crate) const CHUNK_LIMIT: usize = 64 * 1024;
pub(crate) const HEADER_LIMIT: usize = 32 * 1024;
pub(crate) const META_LIMIT: usize = 4 * 1024 * 1024;
pub(crate) const BODY_CEILING: usize = 64 * 1024 * 1024;
#[derive(Serialize, Deserialize)]
pub(crate) struct RequestMeta {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: Vec<(String, String)>,
    pub multipart: Option<MultipartMeta>,
    pub connection: scr_stdlib::web::ConnectionInfo,
    pub request_id: String,
}
#[derive(Serialize, Deserialize)]
pub(crate) struct ResponseMeta {
    pub status: u16,
    pub headers: Vec<(String, String)>,
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind")]
pub(crate) enum ParentMessage {
    Request { metadata: Box<RequestMeta> },
    StageReply { path: Option<WirePath> },
    TemporaryReply { result: Result<WirePath, String> },
    FlushAck,
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind")]
pub(crate) enum ChildMessage {
    Diagnostic {
        code: String,
        start: usize,
        end: usize,
        category: String,
    },
    ApplicationLog {
        message: String,
        truncated: bool,
    },
    Response {
        metadata: ResponseMeta,
    },
    StageRequest {
        index: usize,
        parent: WirePath,
    },
    TemporaryRequest {
        parent: WirePath,
        directory: bool,
    },
    Start {
        metadata: ResponseMeta,
    },
    Chunk,
    Flush,
    Done {
        success: bool,
    },
}
pub(crate) fn read_frame(input: &mut impl Read, limit: usize) -> io::Result<Option<Vec<u8>>> {
    let mut size = [0; 4];
    if input.read(&mut size[..1])? == 0 {
        return Ok(None);
    }
    input.read_exact(&mut size[1..])?;
    let size = u32::from_be_bytes(size) as usize;
    if size > limit {
        return Err(io::Error::other("worker frame exceeds limit"));
    }
    let mut bytes = vec![0; size];
    input.read_exact(&mut bytes)?;
    Ok(Some(bytes))
}
fn write_frame(output: &mut impl Write, bytes: &[u8]) -> io::Result<()> {
    let size = u32::try_from(bytes.len()).map_err(io::Error::other)?;
    output.write_all(&size.to_be_bytes())?;
    output.write_all(bytes)?;
    output.flush()
}
fn finish_runtime(runtime: Runtime, status: &ExecutionCleanupStatus) -> io::Result<()> {
    drop(runtime);
    if status.failed() {
        Err(io::Error::other("native worker cleanup failed"))
    } else {
        Ok(())
    }
}
struct Output {
    bytes: Vec<u8>,
    limit: usize,
    total: usize,
    exceeded: bool,
    started: bool,
    protocol: Rc<RefCell<io::Stdout>>,
    acknowledgements: Rc<std::sync::mpsc::Receiver<()>>,
    response: Rc<RefCell<scr_stdlib::web::Response>>,
    session: scr_stdlib::web::session::Session,
}
impl Output {
    fn message(&self, message: &ChildMessage) -> io::Result<()> {
        write_frame(
            &mut *self.protocol.borrow_mut(),
            &serde_json::to_vec(message)?,
        )
    }
    fn chunks(&mut self) -> io::Result<()> {
        let bytes = std::mem::take(&mut self.bytes);
        for chunk in bytes.chunks(CHUNK_LIMIT) {
            self.message(&ChildMessage::Chunk)?;
            write_frame(&mut *self.protocol.borrow_mut(), chunk)?;
        }
        Ok(())
    }
}
impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if self.exceeded || bytes.len() > self.limit.saturating_sub(self.total) {
            self.exceeded = true;
            return Err(io::Error::other("web response body limit exceeded"));
        }
        self.bytes
            .try_reserve(bytes.len())
            .map_err(io::Error::other)?;
        self.bytes.extend_from_slice(bytes);
        self.total += bytes.len();
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        if !self.started {
            self.session.seal().map_err(io::Error::other)?;
            let metadata = {
                let mut response = self.response.borrow_mut();
                response.commit().map_err(io::Error::other)?;
                ResponseMeta {
                    status: response.status,
                    headers: response.headers.clone(),
                }
            };
            self.started = true;
            self.message(&ChildMessage::Start { metadata })?;
        }
        self.chunks()?;
        self.message(&ChildMessage::Flush)?;
        self.acknowledgements.recv().map_err(io::Error::other)
    }
}
/// Internal persistent-worker entry. Protocol uses framed metadata and raw bodies;
/// script stdout is captured separately and never becomes protocol metadata.
pub fn run_worker(
    path: PathBuf,
    max_output: usize,
    options: RuntimeOptions,
    session_config: scr_stdlib::web::session::Config,
    upload_root: PathBuf,
    register: impl Fn(&mut Runtime) -> NativeResult<()>,
) -> Result<(), Box<dyn std::error::Error>> {
    run_worker_with_temporary_allocator(
        path,
        max_output,
        options,
        session_config,
        upload_root,
        |runtime, _| register(runtime),
    )
}

/// Worker entry for hosts that register the supplied temporary allocator.
/// The supervisor owns each allocated path before the worker receives its name.
pub fn run_worker_with_temporary_allocator(
    path: PathBuf,
    max_output: usize,
    options: RuntimeOptions,
    session_config: scr_stdlib::web::session::Config,
    upload_root: PathBuf,
    register: impl Fn(
        &mut Runtime,
        Option<scr_stdlib::filesystem::TemporaryAllocator>,
    ) -> NativeResult<()>,
) -> Result<(), Box<dyn std::error::Error>> {
    run_worker_with_storage(
        path,
        max_output,
        options,
        session_config,
        upload_root,
        None,
        |runtime, allocator, _| register(runtime, allocator),
    )
}

/// Managed-storage entry. Retain an independently joined lease for this entire
/// process lifetime and apply the supplied policy to every registered I/O backend.
pub fn run_worker_with_storage(
    path: PathBuf,
    max_output: usize,
    mut options: RuntimeOptions,
    mut session_config: scr_stdlib::web::session::Config,
    upload_root: PathBuf,
    storage: Option<crate::WorkerStorage>,
    register: impl Fn(
        &mut Runtime,
        Option<scr_stdlib::filesystem::TemporaryAllocator>,
        scr_stdlib::FilesystemPolicy,
    ) -> NativeResult<()>,
) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(storage) = &storage {
        storage.check_root(&upload_root)?;
    }
    let filesystem = storage
        .as_ref()
        .map_or_else(Default::default, crate::WorkerStorage::filesystem);
    let _storage = storage;
    if max_output == 0 || max_output > BODY_CEILING {
        return Err("invalid worker output limit".into());
    }
    session_config.prepare()?;
    options.max_output_bytes = Some(max_output);
    let mut input = io::stdin().lock();
    let protocol = Rc::new(RefCell::new(io::stdout()));
    let source =
        read_frame(&mut input, options.max_source_bytes)?.ok_or("missing worker source")?;
    let text = String::from_utf8(source)?;
    let tokens = scr_lexer::lex(&text).map_err(|e| e.to_string())?;
    let program = scr_parser::parse(&tokens).map_err(|e| e.to_string())?;
    let source = Arc::new(SourceFile {
        path: path.clone(),
        text,
    });
    options.context.script_path = Some(path);
    options.instruction_limit = Some(options.instruction_limit.unwrap_or(1_000_000));
    options.max_value_bytes = Some(options.max_value_bytes.unwrap_or(16 * 1024 * 1024));
    options.max_scopes = Some(options.max_scopes.unwrap_or(4096));
    options
        .context
        .permissions
        .allowed
        .insert("web.session".into());
    // Interactive input and child spawning are unsuitable defaults for request workers.
    // Other permissions retain the existing host's filesystem/network policy.
    for permission in [
        "network.bind",
        "network.listen",
        "cli.read",
        "cli.prompt",
        "process.execute",
        "process.inspect",
        "environment.write",
    ] {
        options.context.permissions.allowed.remove(permission);
    }
    // Validate host registration and initialization before reporting readiness.
    let mut startup = Runtime::with_options(options.clone());
    let startup_cleanup = startup.execution_cleanup_status();
    register(&mut startup, None, filesystem.clone())?;
    finish_runtime(startup, &startup_cleanup)?;
    write_frame(&mut *protocol.borrow_mut(), b"ready")?;
    drop(input);
    // A separate pipe reader observes parent death even while script/native code
    // is blocked. Worker processes must not outlive their supervisor.
    let (send, receive) = std::sync::mpsc::sync_channel(1);
    let (stage_send, stage_receive) = std::sync::mpsc::sync_channel(1);
    let stage_receive = Rc::new(stage_receive);
    let (temporary_send, temporary_receive) = std::sync::mpsc::sync_channel(1);
    let temporary_receive = Rc::new(temporary_receive);
    let (flush_send, flush_receive) = std::sync::mpsc::sync_channel(1);
    let flush_receive = Rc::new(flush_receive);
    std::thread::spawn(move || {
        let result = (|| -> io::Result<()> {
            let mut input = io::stdin().lock();
            while let Some(metadata) = read_frame(&mut input, META_LIMIT)? {
                match serde_json::from_slice::<ParentMessage>(&metadata)? {
                    ParentMessage::Request { metadata } => {
                        let body = read_frame(&mut input, BODY_CEILING)?
                            .ok_or_else(|| io::Error::other("missing request body"))?;
                        if send.send((*metadata, body)).is_err() {
                            return Ok(());
                        }
                    }
                    ParentMessage::FlushAck => {
                        if flush_send.send(()).is_err() {
                            return Ok(());
                        }
                    }
                    ParentMessage::StageReply { path } => {
                        if stage_send.send(path).is_err() {
                            return Ok(());
                        }
                    }
                    ParentMessage::TemporaryReply { result } => {
                        if temporary_send.send(result).is_err() {
                            return Ok(());
                        }
                    }
                }
            }
            Ok(())
        })();
        let _ = result;
        std::process::exit(0);
    });
    while let Ok((metadata, body)) = receive.recv() {
        let mut runtime = Runtime::with_options(options.clone());
        let cleanup = runtime.execution_cleanup_status();
        runtime.set_input_stream(io::empty());
        // Script error output belongs to the server log, never its response body.
        runtime.set_error_stream(ApplicationWriter::new(protocol.clone()));
        let temporary_protocol = protocol.clone();
        let temporary_replies = temporary_receive.clone();
        let allocator =
            scr_stdlib::filesystem::TemporaryAllocator::new(move |parent, directory| {
                write_frame(
                    &mut *temporary_protocol.borrow_mut(),
                    &serde_json::to_vec(&ChildMessage::TemporaryRequest {
                        parent: WirePath::new(parent),
                        directory,
                    })
                    .map_err(|_| {
                        scr_runtime::NativeError::new(
                            "TempError",
                            "cannot request supervised temporary path",
                        )
                    })?,
                )?;
                temporary_replies
                    .recv()
                    .map_err(|_| {
                        scr_runtime::NativeError::new(
                            "TempError",
                            "temporary supervisor disconnected",
                        )
                    })?
                    .map_err(|kind| {
                        let kind = match kind.as_str() {
                            "FileNotFoundError" | "AlreadyExistsError" | "PermissionError"
                            | "FilesystemError" | "ResourceLimitError" | "PathError" => {
                                kind.as_str()
                            }
                            _ => "TempError",
                        };
                        scr_runtime::NativeError::new(
                            kind,
                            "supervisor could not allocate temporary path",
                        )
                    })?
                    .path()
                    .map_err(Into::into)
            });
        register(&mut runtime, Some(allocator), filesystem.clone())?;
        let headers = metadata.headers;
        let request = scr_stdlib::web::Request {
            method: metadata.method,
            path: metadata.path,
            query_string: metadata.query,
            headers: headers.clone(),
            body,
            connection: metadata.connection,
            request_id: Some(metadata.request_id),
        };
        let (state, uploads) = if let Some(metadata) = metadata.multipart {
            if !metadata.spool.starts_with("request-")
                || metadata.spool.len() > 128
                || !metadata
                    .spool
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            {
                return Err("invalid upload spool".into());
            }
            let directory = upload_root.join(metadata.spool);
            let mut files = vec![];
            for file in metadata.uploads {
                if !file.file.starts_with("file-")
                    || !file.file[5..].bytes().all(|b| b.is_ascii_digit())
                {
                    return Err("invalid upload file".into());
                }
                files.push(scr_stdlib::web::uploads::File {
                    field_name: file.field_name,
                    filename: file.filename,
                    media_type: file.media_type,
                    size: file.size,
                    path: directory.join(file.file),
                });
            }
            let data = scr_stdlib::web::uploads::Multipart {
                is_multipart: metadata.parsed,
                body: directory.join("body"),
                body_size: metadata.raw_size,
                fields: metadata.fields,
                files,
            };
            let protocol = protocol.clone();
            let receive = stage_receive.clone();
            let stage = scr_stdlib::web::uploads::Stage::from(Rc::new(
                move |index, parent: &std::path::Path| {
                    let message = serde_json::to_vec(&ChildMessage::StageRequest {
                        index,
                        parent: WirePath::new(parent),
                    })
                    .map_err(|_| {
                        scr_runtime::NativeError::new(
                            "UploadError",
                            "cannot request upload staging",
                        )
                    })?;
                    write_frame(&mut *protocol.borrow_mut(), &message)?;
                    receive
                        .recv()
                        .map_err(|_| {
                            scr_runtime::NativeError::new(
                                "UploadError",
                                "upload supervisor disconnected",
                            )
                        })?
                        .ok_or_else(|| {
                            scr_runtime::NativeError::new(
                                "UploadError",
                                "cannot allocate upload staging file",
                            )
                        })?
                        .path()
                        .map_err(Into::into)
                },
            )
                as Rc<dyn Fn(usize, &std::path::Path) -> scr_runtime::NativeResult<PathBuf>>);
            let (state, guard) = scr_stdlib::web::register_multipart(
                &mut runtime,
                request,
                data,
                filesystem.clone(),
                stage,
                HEADER_LIMIT,
            )?;
            (state, Some(guard))
        } else {
            (
                scr_stdlib::web::register(&mut runtime, request, HEADER_LIMIT)?,
                None,
            )
        };
        let session = scr_stdlib::web::session::register(
            &mut runtime,
            session_config.clone(),
            &headers,
            state.clone(),
        )?;
        let mut output = Output {
            bytes: vec![],
            limit: max_output,
            exceeded: false,
            total: 0,
            started: false,
            protocol: protocol.clone(),
            acknowledgements: flush_receive.clone(),
            response: state.clone(),
            session: session.clone(),
        };
        let result = runtime.execute_program_with_source(&program, source.clone(), &mut output);
        let committed = if matches!(&result, Ok(0)) && !output.exceeded {
            session.finish()
        } else {
            Ok(())
        };
        let success = matches!((&result, &committed), (Ok(0), Ok(()))) && !output.exceeded;
        let diagnostic = if let Err(error) = &result {
            Some(ChildMessage::Diagnostic {
                code: error.code.into(),
                start: error.span.start,
                end: error.span.end,
                category: "script".into(),
            })
        } else if committed.is_err() {
            Some(ChildMessage::Diagnostic {
                code: "SESSION".into(),
                start: 0,
                end: 0,
                category: "session".into(),
            })
        } else if !success {
            Some(ChildMessage::Diagnostic {
                code: if output.exceeded { "OUTPUT" } else { "EXIT" }.into(),
                start: 0,
                end: 0,
                category: if output.exceeded { "output" } else { "exit" }.into(),
            })
        } else {
            None
        };
        if let Some(diagnostic) = diagnostic {
            write_frame(
                &mut *protocol.borrow_mut(),
                &serde_json::to_vec(&diagnostic)?,
            )?;
        }
        let transmitted = output.started;
        let final_output = if transmitted && success {
            output.chunks()
        } else {
            Ok(())
        };
        let (metadata, body) = if success {
            let response = state.borrow();
            (
                ResponseMeta {
                    status: response.status,
                    headers: response.headers.clone(),
                },
                std::mem::take(&mut output.bytes),
            )
        } else {
            (
                ResponseMeta {
                    status: 500,
                    headers: vec![("content-type".into(), "text/plain; charset=utf-8".into())],
                },
                b"Internal Server Error\n".to_vec(),
            )
        };
        drop(output);
        drop(session);
        let cleaned = finish_runtime(runtime, &cleanup);
        drop(uploads);
        drop(state);
        if let Err(error) = cleaned {
            write_frame(
                &mut *protocol.borrow_mut(),
                &serde_json::to_vec(&ChildMessage::Diagnostic {
                    code: "CLEANUP".into(),
                    start: 0,
                    end: 0,
                    category: "cleanup".into(),
                })?,
            )?;
            // Do not send a completed exchange or accept another request after
            // incomplete cleanup, even if a later teardown retry succeeded.
            return Err(error.into());
        }
        final_output?;
        if transmitted {
            write_frame(
                &mut *protocol.borrow_mut(),
                &serde_json::to_vec(&ChildMessage::Done { success })?,
            )?;
        } else {
            write_frame(
                &mut *protocol.borrow_mut(),
                &serde_json::to_vec(&ChildMessage::Response { metadata })?,
            )?;
            write_frame(&mut *protocol.borrow_mut(), &body)?;
        }
        // Runtime and native resources are dropped before accepting the next request.
    }
    Ok(())
}

// Explicit application stderr is forwarded as bounded, escaped events. Host
// diagnostics never include arbitrary error text, source, or request content.
struct ApplicationWriter<W: Write> {
    protocol: Rc<RefCell<W>>,
    bytes: Vec<u8>,
    truncated: bool,
    emitted: usize,
}
impl<W: Write> ApplicationWriter<W> {
    fn new(protocol: Rc<RefCell<W>>) -> Self {
        Self {
            protocol,
            bytes: vec![],
            truncated: false,
            emitted: 0,
        }
    }
    fn emit(&mut self) -> io::Result<()> {
        if self.emitted >= 16 || self.bytes.is_empty() && !self.truncated {
            return Ok(());
        }
        let message = String::from_utf8_lossy(&self.bytes).into_owned();
        write_frame(
            &mut *self.protocol.borrow_mut(),
            &serde_json::to_vec(&ChildMessage::ApplicationLog {
                message,
                truncated: self.truncated,
            })?,
        )?;
        self.emitted += 1;
        self.bytes.clear();
        self.truncated = false;
        Ok(())
    }
}
impl<W: Write> Write for ApplicationWriter<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.emitted >= 16 {
            return Ok(data.len());
        }
        for byte in data {
            if *byte == b'\n' {
                self.emit()?;
                if self.emitted >= 16 {
                    break;
                }
            } else if self.bytes.len() < 4096 {
                self.bytes.push(*byte);
            } else {
                self.truncated = true;
            }
        }
        Ok(data.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.emit()
    }
}
impl<W: Write> Drop for ApplicationWriter<W> {
    fn drop(&mut self) {
        let _ = self.emit();
    }
}

#[cfg(test)]
mod log_tests {
    use super::*;
    #[test]
    fn runtime_teardown_failure_retires_worker_even_after_successful_execution() {
        let mut runtime = Runtime::new();
        let cleanup = runtime.execution_cleanup_status();
        let calls = Rc::new(std::cell::Cell::new(0));
        let count = calls.clone();
        runtime.add_execution_cleanup(move || {
            count.set(count.get() + 1);
            if count.get() == 2 {
                Err(scr_runtime::NativeError::new(
                    "CleanupError",
                    "teardown failed",
                ))
            } else {
                Ok(())
            }
        });
        runtime.execute_source("echo 'ok';", &mut vec![]).unwrap();
        assert!(!cleanup.failed());
        assert!(finish_runtime(runtime, &cleanup).is_err());
        assert!(cleanup.failed());
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn ordinary_script_failure_keeps_a_clean_worker_reusable() {
        let mut runtime = Runtime::new();
        let cleanup = runtime.execution_cleanup_status();
        runtime
            .execute_source("missing();", &mut vec![])
            .unwrap_err();
        assert!(finish_runtime(runtime, &cleanup).is_ok());
    }

    #[test]
    fn application_records_are_bounded_utf8_safe_and_framed() {
        let protocol = Rc::new(RefCell::new(vec![]));
        let mut writer = ApplicationWriter::new(protocol.clone());
        writer
            .write_all(format!("{}é\n", "x".repeat(4095)).as_bytes())
            .unwrap();
        for _ in 0..30 {
            writer.write_all(b"quoted\"\\value\n").unwrap();
        }
        drop(writer);
        let bytes = protocol.borrow();
        let mut input = bytes.as_slice();
        let mut count = 0;
        while let Some(frame) = read_frame(&mut input, META_LIMIT).unwrap() {
            let ChildMessage::ApplicationLog { message, truncated } =
                serde_json::from_slice(&frame).unwrap()
            else {
                panic!()
            };
            assert!(message.len() <= 4100);
            assert_eq!(truncated, count == 0);
            count += 1;
        }
        assert_eq!(count, 16);
    }
}
