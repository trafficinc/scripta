//! Disposable local SMTP/TLS fixtures only. No public endpoints or real email.
use scr_runtime::{ContextOptions, Runtime, RuntimeOptions};
use scr_stdlib::mail::{MailConfig, TlsMode, Transport};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};
#[derive(Clone, Copy)]
enum Mode {
    Plain,
    Starttls,
    Tls,
    Reject,
    Uncertain,
    NoStarttls,
    Wait,
}
trait Io: Read + Write {}
impl<T: Read + Write> Io for T {}
struct Server {
    addr: SocketAddr,
    pem: String,
    worker: thread::JoinHandle<(Vec<String>, Vec<u8>)>,
}
impl Server {
    fn new(mode: Mode) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let rcgen::CertifiedKey { cert, key_pair } =
            rcgen::generate_simple_self_signed(vec!["localhost".into(), "127.0.0.1".into()])
                .unwrap();
        let pem = cert.pem();
        let tls = Arc::new(
            rustls::ServerConfig::builder()
                .with_no_client_auth()
                .with_single_cert(
                    vec![cert.der().clone()],
                    rustls::pki_types::PrivatePkcs8KeyDer::from(key_pair.serialize_der()).into(),
                )
                .unwrap(),
        );
        let worker = thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            socket
                .set_write_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            if matches!(mode, Mode::Wait) {
                thread::sleep(Duration::from_millis(350));
                return (vec![], vec![]);
            }
            let mut io: Box<dyn Io> = if matches!(mode, Mode::Tls) {
                Box::new(rustls::StreamOwned::new(
                    rustls::ServerConnection::new(tls.clone()).unwrap(),
                    socket,
                ))
            } else {
                Box::new(socket)
            };
            // Untrusted-certificate tests close during the handshake.
            if io.write_all(b"220 local fixture\r\n").is_err() {
                return (vec![], vec![]);
            }
            let _ = io.flush();
            let mut commands = vec![];
            let mut data = vec![];
            let mut count = 0;
            loop {
                let mut line = String::new();
                if BufReader::new(&mut io).read_line(&mut line).unwrap_or(0) == 0 {
                    break;
                }
                commands.push(line.clone());
                if line.starts_with("EHLO") {
                    let response = if matches!(mode, Mode::Starttls) {
                        b"250-local fixture\r\n250 STARTTLS\r\n".as_slice()
                    } else {
                        b"250 local fixture\r\n".as_slice()
                    };
                    if io.write_all(response).is_err() {
                        break;
                    }
                } else if line.starts_with("STARTTLS") {
                    io.write_all(b"220 ready\r\n").unwrap();
                    io.flush().unwrap();
                    // The TLS wrapper owns the prior socket abstraction, with no buffering of
                    // subsequent bytes. SMTP client waits for 220 before starting its handshake.
                    io = Box::new(rustls::StreamOwned::new(
                        rustls::ServerConnection::new(tls.clone()).unwrap(),
                        io,
                    ));
                } else if line.starts_with("MAIL FROM") {
                    let _ = io.write_all(b"250 sender accepted\r\n");
                } else if line.starts_with("RCPT TO") {
                    count += 1;
                    let _ = io.write_all(if matches!(mode, Mode::Reject) && count == 2 {
                        b"550 PRIVATE_RESPONSE rejected\r\n"
                    } else {
                        b"250 recipient accepted\r\n"
                    });
                } else if line == "DATA\r\n" {
                    io.write_all(b"354 message\r\n").unwrap();
                    io.flush().unwrap();
                    let mut input = BufReader::new(&mut io);
                    loop {
                        let mut line = vec![];
                        if input.read_until(b'\n', &mut line).unwrap_or(0) == 0 {
                            break;
                        }
                        if line == b".\r\n" {
                            break;
                        }
                        data.extend(line);
                    }
                    if matches!(mode, Mode::Uncertain) {
                        break;
                    }
                    let _ = io.write_all(b"250 accepted locally\r\n");
                } else {
                    break;
                }
                if io.flush().is_err() {
                    break;
                }
            }
            drop(io);
            listener.set_nonblocking(true).unwrap();
            assert!(
                matches!(listener.accept(),Err(e) if e.kind()==std::io::ErrorKind::WouldBlock),
                "submission was retried"
            );
            (commands, data)
        });
        Self { addr, pem, worker }
    }
    fn config(&self, tls: TlsMode, trust: bool) -> MailConfig {
        MailConfig {
            transport: Transport::Smtp,
            smtp_host: Some(self.addr.ip().to_string()),
            smtp_port: self.addr.port(),
            smtp_tls: tls,
            trusted_ca_pem: trust.then(|| self.pem.clone()),
            default_sender: Some("sender@example.test".into()),
            timeout_ms: 2000,
            ..Default::default()
        }
    }
}
fn runtime(config: MailConfig, cancel: Option<Arc<AtomicBool>>) -> Runtime {
    let mut rt = Runtime::with_options(RuntimeOptions {
        context: ContextOptions::default(),
        interrupt_flag: cancel,
        ..Default::default()
    });
    scr_stdlib::register_with_options(
        &mut rt,
        scr_stdlib::StdlibOptions {
            mail: config,
            ..Default::default()
        },
    )
    .unwrap();
    rt
}
const MESSAGE: &str = "Mail::send(['to'=>['first@example.test','second@example.test'],'bcc'=>'hidden@example.test','text'=>\"first\\n.\\nlast\"]);";
#[test]
fn smtp_accepts_only_after_all_recipients_and_data_and_hides_bcc() {
    let server = Server::new(Mode::Plain);
    let mut rt = runtime(server.config(TlsMode::Plain, false), None);
    rt.execute_source(MESSAGE, &mut vec![]).unwrap();
    let (commands, data) = server.worker.join().unwrap();
    assert_eq!(
        commands.iter().filter(|s| s.starts_with("RCPT TO")).count(),
        3
    );
    assert!(commands.iter().any(|s| s.contains("hidden@example.test")));
    assert!(!String::from_utf8_lossy(&data).contains("hidden@example.test"));
    assert!(data.windows(4).any(|s| s == b"..\r\n"));
}
#[test]
fn any_rejected_recipient_aborts_before_data_and_transport_responses_are_sanitized() {
    let server = Server::new(Mode::Reject);
    let mut rt = runtime(server.config(TlsMode::Plain, false), None);
    let e = rt.execute_source(MESSAGE, &mut vec![]).unwrap_err();
    assert!(e.message.contains("MAIL_REJECTED"), "{e:?}");
    assert!(!e.message.contains("PRIVATE_RESPONSE"));
    let (commands, data) = server.worker.join().unwrap();
    assert!(data.is_empty());
    assert!(!commands.iter().any(|s| s.starts_with("DATA")));
}
#[test]
fn connection_loss_after_data_is_uncertain_and_never_retried() {
    let server = Server::new(Mode::Uncertain);
    let mut rt = runtime(server.config(TlsMode::Plain, false), None);
    let e = rt.execute_source(MESSAGE, &mut vec![]).unwrap_err();
    assert!(e.message.contains("MAIL_UNCERTAIN"), "{e:?}");
    assert!(!server.worker.join().unwrap().1.is_empty());
}
#[test]
fn verified_tls_and_required_starttls_accept_private_ca_without_downgrades() {
    for mode in [Mode::Tls, Mode::Starttls] {
        let server = Server::new(mode);
        let tls = if matches!(mode, Mode::Tls) {
            TlsMode::Tls
        } else {
            TlsMode::Starttls
        };
        let mut rt = runtime(server.config(tls, true), None);
        rt.execute_source(MESSAGE, &mut vec![]).unwrap();
        assert!(!server.worker.join().unwrap().1.is_empty());
    }
}
#[test]
fn untrusted_certificate_and_missing_starttls_fail_before_message_data() {
    for mode in [Mode::Tls, Mode::NoStarttls] {
        let server = Server::new(mode);
        let tls = if matches!(mode, Mode::Tls) {
            TlsMode::Tls
        } else {
            TlsMode::Starttls
        };
        let mut rt = runtime(server.config(tls, false), None);
        let e = rt.execute_source(MESSAGE, &mut vec![]).unwrap_err();
        assert!(e.message.contains("MAIL_TLS"), "{e:?}");
        assert!(server.worker.join().unwrap().1.is_empty());
    }
}
#[test]
fn smtp_deadline_cancellation_and_response_limits_close_owned_connections() {
    for cancel in [false, true] {
        let server = Server::new(Mode::Wait);
        let mut config = server.config(TlsMode::Plain, false);
        config.timeout_ms = if cancel { 2000 } else { 50 };
        let flag = Arc::new(AtomicBool::new(false));
        let trigger = flag.clone();
        let t = thread::spawn(move || {
            thread::sleep(Duration::from_millis(80));
            if cancel {
                trigger.store(true, Ordering::Relaxed);
            }
        });
        let mut rt = runtime(config, Some(flag));
        let e = rt.execute_source(MESSAGE, &mut vec![]).unwrap_err();
        assert!(
            e.message.contains(if cancel {
                "Interrupted"
            } else {
                "MAIL_TIMEOUT"
            }),
            "{e:?}"
        );
        t.join().unwrap();
        server.worker.join().unwrap();
    }
    let server = Server::new(Mode::Plain);
    let mut config = server.config(TlsMode::Plain, false);
    config.max_output_bytes = 1;
    let mut rt = runtime(config, None);
    assert!(rt.execute_source(MESSAGE, &mut vec![]).is_err());
    let (_, data) = server.worker.join().unwrap();
    assert!(data.is_empty());
}
