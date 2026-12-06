use super::*;
use scr_runtime::{MapKey, Runtime, RuntimeOptions};
use std::{
    io::Write,
    net::TcpListener,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

fn parse(dsn: &str, options: Value, policy: &PostgresOptions) -> NativeResult<settings::Config> {
    settings::Config::parse(
        ConnectRequest {
            dsn,
            user: "fixture-user",
            password: "private-fixture-password",
            options: &options,
            database_name: None,
        },
        policy,
    )
}
fn options(entries: &[(&str, Value)]) -> Value {
    Value::Map(
        entries
            .iter()
            .map(|(k, v)| (MapKey::String((*k).into()), v.clone()))
            .collect(),
    )
}
fn setup(policy: PostgresOptions, runtime_options: RuntimeOptions) -> (Runtime, Arc<AtomicUsize>) {
    let count = Arc::new(AtomicUsize::new(0));
    let driver = Rc::new(PostgresDriver {
        options: Arc::new(policy.prepare().unwrap()),
        workers: count.clone(),
    });
    let mut runtime = Runtime::with_options(runtime_options);
    scr_db::register(&mut runtime, vec![driver]).unwrap();
    runtime
        .set_global("user", Value::String("fixture-user".into()))
        .unwrap();
    runtime
        .set_global("password", Value::String("private-fixture-password".into()))
        .unwrap();
    (runtime, count)
}
fn fails(
    runtime: &mut Runtime,
    dsn: &str,
    options: Value,
    kind: &str,
) -> scr_runtime::RuntimeError {
    runtime
        .set_global("dsn", Value::String(dsn.into()))
        .unwrap();
    runtime.set_global("options", options).unwrap();
    let error = runtime
        .execute_source(
            "$db=Db::connect($dsn,$user,$password,$options);",
            &mut Vec::new(),
        )
        .unwrap_err();
    assert!(error.message.starts_with(kind), "{error:?}");
    assert!(!error.message.contains("private-fixture-password"));
    assert!(!error.message.contains("fixture-user"));
    error
}
fn drained(count: &AtomicUsize) {
    let until = Instant::now() + Duration::from_secs(3);
    while count.load(Ordering::Acquire) != 0 && Instant::now() < until {
        thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(count.load(Ordering::Acquire), 0);
}

#[test]
fn dsn_and_options_are_strict_and_do_not_echo_untrusted_input() {
    let policy = PostgresOptions::default();
    for dsn in [
        "pgsql:",
        "pgsql:host=localhost",
        "pgsql:dbname=test",
        "pgsql:host=localhost;dbname=x;host=other",
        "pgsql:host=localhost;dbname=x;port=0",
        "pgsql:host=localhost;dbname=x;port=65536",
        "pgsql:host=localhost;dbname=x;port=+1",
        "pgsql:host=user@host;dbname=x",
        "pgsql:host=localhost;dbname=x;password=private-fixture-password",
        "pgsql:host=localhost;dbname=x;",
        "pgsql:host=localhost;dbname=x\0",
    ] {
        let error = parse(dsn, Value::list(vec![]), &policy).err().unwrap();
        assert_eq!(error.kind, "TypeError", "{dsn}");
        assert!(!error.message.contains("private-fixture-password"));
    }
    let config = parse(
        "pgsql:host=LOCALHOST;dbname=test",
        Value::list(vec![]),
        &policy,
    )
    .unwrap();
    assert_eq!(config.host, "localhost");
    assert_eq!(config.port, 5432);
    assert_eq!(config.attributes.operation_timeout_ms, 30000);
    for (name, value, kind) in [
        ("emulatePrepares", Value::Bool(true), "DbUnsupportedError"),
        ("emulatePrepares", Value::Int(0), "TypeError"),
        (
            "tlsMode",
            Value::String("disabled".into()),
            "DbUnsupportedError",
        ),
        (
            "errorMode",
            Value::String("silent".into()),
            "DbUnsupportedError",
        ),
        (
            "fetchMode",
            Value::String("object".into()),
            "DbUnsupportedError",
        ),
        ("connectTimeoutMs", Value::Int(0), "TypeError"),
        ("connectTimeoutMs", Value::Int(5001), "DbLimitError"),
        ("maxRows", Value::Int(10001), "DbLimitError"),
        ("maxResultBytes", Value::Float(1.0), "TypeError"),
        (
            "private-fixture-password",
            Value::Bool(false),
            "DbUnsupportedError",
        ),
    ] {
        let error = parse(
            "pgsql:host=localhost;dbname=test",
            options(&[(name, value)]),
            &policy,
        )
        .err()
        .unwrap();
        assert_eq!(error.kind, kind);
        assert!(!error.message.contains("private-fixture-password"));
    }
}

#[test]
fn destination_policy_and_host_ceilings_cannot_be_changed_by_scripts() {
    let policy = PostgresOptions {
        destinations: Some(vec![Destination {
            host: "LOCALHOST".into(),
            port: 5432,
        }]),
        max_rows: 20,
        ..Default::default()
    }
    .prepare()
    .unwrap();
    let config = parse(
        "pgsql:host=localhost;dbname=test",
        Value::list(vec![]),
        &policy,
    )
    .unwrap();
    assert_eq!(config.attributes.max_rows, 20);
    for dsn in [
        "pgsql:host=localhost;port=5433;dbname=test",
        "pgsql:host=127.0.0.1;dbname=test",
    ] {
        assert_eq!(
            parse(dsn, Value::list(vec![]), &policy).err().unwrap().kind,
            "PermissionError"
        );
    }
    assert!(
        driver_with_options(PostgresOptions {
            max_workers: 0,
            ..Default::default()
        })
        .is_err()
    );
    let mut attributes = config.attributes;
    attributes
        .set("operationTimeoutMs", &Value::Int(20), &policy, false)
        .unwrap();
    assert_eq!(
        attributes.get("operationTimeoutMs").unwrap(),
        Value::Int(20)
    );
    for (name, value) in [
        ("operationTimeoutMs", Value::Int(30001)),
        ("mysqlFoundRows", Value::Bool(true)),
        ("driverVersion", Value::String("bad".into())),
    ] {
        assert!(attributes.set(name, &value, &policy, false).is_err());
    }
    assert_eq!(
        attributes.get("operationTimeoutMs").unwrap(),
        Value::Int(20)
    );
    assert!(attributes.get("mysqlFoundRows").is_err());
}

struct Peer {
    port: u16,
    stop: Option<mpsc::Sender<()>>,
    task: Option<thread::JoinHandle<()>>,
}
impl Drop for Peer {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(task) = self.task.take() {
            task.join().unwrap();
        }
    }
}
fn peer(packet: Option<Vec<u8>>) -> Peer {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let (stop, stopped) = mpsc::channel();
    let task = thread::spawn(move || {
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            if stopped.try_recv().is_ok() {
                return;
            }
            match listener.accept() {
                Ok((mut stream, _)) => {
                    if let Some(packet) = packet {
                        let _ = stream.write_all(&packet);
                    }
                    let _ = stopped.recv_timeout(Duration::from_secs(5));
                    return;
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(2))
                }
                Err(error) => panic!("{error}"),
            }
        }
    });
    Peer {
        port,
        stop: Some(stop),
        task: Some(task),
    }
}
fn dsn(port: u16) -> String {
    format!("pgsql:host=127.0.0.1;port={port};dbname=fixture")
}

#[test]
fn deadline_bounds_a_server_that_never_sends_a_handshake_and_resources_are_reaped() {
    let peer = peer(None);
    let (mut runtime, count) = setup(
        PostgresOptions {
            max_connect_timeout_ms: 200,
            ..Default::default()
        },
        RuntimeOptions::default(),
    );
    let start = Instant::now();
    fails(
        &mut runtime,
        &dsn(peer.port),
        options(&[("connectTimeoutMs", Value::Int(40))]),
        "DbTimeoutError",
    );
    assert!(start.elapsed() < Duration::from_secs(2));
    assert!(runtime.get_global("db").is_none());
    drop(peer);
    drained(&count);
}

#[test]
fn cancelled_connections_keep_worker_slots_until_the_blocking_work_finishes() {
    let peer = peer(None);
    let flag = Arc::new(AtomicBool::new(false));
    let (mut runtime, count) = setup(
        PostgresOptions {
            max_workers: 1,
            max_connect_timeout_ms: 1000,
            ..Default::default()
        },
        RuntimeOptions {
            interrupt_flag: Some(flag.clone()),
            ..Default::default()
        },
    );
    let interrupt = flag.clone();
    let timer = thread::spawn(move || {
        thread::sleep(Duration::from_millis(40));
        interrupt.store(true, Ordering::Release);
    });
    let error = fails(
        &mut runtime,
        &dsn(peer.port),
        Value::list(vec![]),
        "Interrupted",
    );
    assert!(error.message.contains("interrupted"));
    timer.join().unwrap();
    flag.store(false, Ordering::Release);
    assert_eq!(count.load(Ordering::Acquire), 1);
    fails(
        &mut runtime,
        &dsn(peer.port),
        Value::list(vec![]),
        "DbLimitError",
    );
    drop(peer);
    drained(&count);
}

#[test]
fn malformed_and_denied_requests_never_start_workers() {
    let (mut runtime, count) = setup(
        PostgresOptions {
            destinations: Some(vec![]),
            ..Default::default()
        },
        RuntimeOptions::default(),
    );
    fails(
        &mut runtime,
        "pgsql:host=localhost;dbname=x",
        Value::list(vec![]),
        "PermissionError",
    );
    fails(
        &mut runtime,
        "pgsql:host=localhost;dbname=x;port=0",
        Value::list(vec![]),
        "TypeError",
    );
    assert_eq!(count.load(Ordering::Acquire), 0);
}

#[test]
fn ca_reads_reuse_filesystem_policy_and_are_bounded_before_starting_workers() {
    let dir = tempfile::tempdir().unwrap();
    let ca = dir.path().join("test-ca.crt");
    std::fs::write(&ca, b"abcde").unwrap();
    let path = Value::String(ca.to_str().unwrap().into());
    let (mut runtime, count) = setup(
        PostgresOptions {
            max_ca_bytes: 4,
            ..Default::default()
        },
        RuntimeOptions::default(),
    );
    fails(
        &mut runtime,
        "pgsql:host=localhost;dbname=x",
        options(&[("tlsCaFile", path.clone())]),
        "DbLimitError",
    );
    assert_eq!(count.load(Ordering::Acquire), 0);
    let (mut runtime, count) = setup(
        PostgresOptions {
            filesystem: scr_stdlib::FilesystemPolicy {
                roots: Some(vec![]),
                ..Default::default()
            },
            ..Default::default()
        },
        RuntimeOptions::default(),
    );
    fails(
        &mut runtime,
        "pgsql:host=localhost;dbname=x",
        options(&[("tlsCaFile", path)]),
        "PermissionError",
    );
    assert_eq!(count.load(Ordering::Acquire), 0);
    assert_eq!(std::fs::read(&ca).unwrap(), b"abcde");
}

#[test]
fn denied_filesystem_capability_and_connection_payload_fail_before_worker_allocation() {
    let dir = tempfile::tempdir().unwrap();
    let ca = dir.path().join("test-ca.crt");
    std::fs::write(&ca, b"fixture").unwrap();
    let mut runtime_options = RuntimeOptions::default();
    runtime_options
        .context
        .permissions
        .deny_legacy("filesystem.read");
    let (mut runtime, count) = setup(PostgresOptions::default(), runtime_options);
    fails(
        &mut runtime,
        "pgsql:host=localhost;dbname=x",
        options(&[("tlsCaFile", Value::String(ca.to_str().unwrap().into()))]),
        "PermissionError",
    );
    assert_eq!(count.load(Ordering::Acquire), 0);

    let (mut runtime, count) = setup(
        PostgresOptions::default(),
        RuntimeOptions {
            max_value_bytes: Some(std::mem::size_of::<Value>() + 51),
            ..Default::default()
        },
    );
    // Payload is host(9) + database(7) + user(12) + password(24) = 52 bytes.
    fails(
        &mut runtime,
        "pgsql:host=127.0.0.1;dbname=fixture",
        Value::list(vec![]),
        "DbLimitError",
    );
    assert_eq!(count.load(Ordering::Acquire), 0);
}

#[test]
fn refused_tcp_connections_report_safe_errors_and_release_worker_slots() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let (mut runtime, count) = setup(PostgresOptions::default(), RuntimeOptions::default());
    fails(&mut runtime, &dsn(port), Value::list(vec![]), "DbError");
    drained(&count);
}

#[test]
fn scoped_postgres_dials_only_approved_numeric_peer_and_still_requires_tls() {
    use scr_runtime::{
        PermissionConfig,
        permissions::{Endpoint, Limits, Permission, PermissionManager, Policy, Rule, Scope},
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let peer = thread::spawn(move || {
        use std::io::Read;
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut request = [0; 8];
        socket.read_exact(&mut request).unwrap();
        assert_eq!(request, [0, 0, 0, 8, 4, 210, 22, 47]);
        socket.write_all(b"N").unwrap();
    });
    let mut runtime_options = RuntimeOptions::default();
    runtime_options.context.permissions = PermissionConfig::from_manager(
        PermissionManager::new(
            Policy::restricted(
                vec![
                    Rule::new(Permission::Db, Scope::All).unwrap(),
                    Rule::new(
                        Permission::Net,
                        Scope::Endpoint(Endpoint::new("127.0.0.1", Some(port)).unwrap()),
                    )
                    .unwrap(),
                ],
                vec![],
                Limits::default(),
            )
            .unwrap(),
            Policy::unrestricted(),
        )
        .unwrap(),
    );
    let (mut runtime, count) = setup(PostgresOptions::default(), runtime_options);
    let denied = TcpListener::bind("127.0.0.1:0").unwrap();
    denied.set_nonblocking(true).unwrap();
    fails(
        &mut runtime,
        &format!(
            "pgsql:host=127.0.0.1;port={};dbname=fixture",
            denied.local_addr().unwrap().port()
        ),
        Value::list(vec![]),
        "PermissionError",
    );
    assert_eq!(count.load(Ordering::Acquire), 0);
    assert_eq!(
        denied.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    fails(
        &mut runtime,
        &format!("pgsql:host=127.0.0.1;port={port};dbname=fixture"),
        Value::list(vec![]),
        "DbError",
    );
    peer.join().unwrap();
    drained(&count);
}
