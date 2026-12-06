use scr_runtime::{
    PermissionConfig, Runtime, RuntimeOptions, Value,
    permissions::{Endpoint, Limits, Permission, PermissionManager, Policy, Rule, Scope},
};
use std::{
    io::{Read, Write},
    net::TcpListener,
    thread,
    time::Duration,
};
fn rule(host: &str, port: Option<u16>) -> Rule {
    Rule::new(
        Permission::Net,
        Scope::Endpoint(Endpoint::new(host, port).unwrap()),
    )
    .unwrap()
}
fn runtime(grants: Vec<Rule>, denies: Vec<Rule>) -> (Runtime, PermissionManager) {
    let mut options = RuntimeOptions::default();
    let manager = PermissionManager::new(
        Policy::restricted(grants, denies, Limits::default()).unwrap(),
        Policy::unrestricted(),
    )
    .unwrap();
    options.context.permissions = PermissionConfig::from_manager(manager.clone());
    let mut rt = Runtime::with_options(options);
    scr_stdlib::register(&mut rt).unwrap();
    (rt, manager)
}
fn server(reply: String) -> (u16, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut buf = [0; 4096];
        assert!(socket.read(&mut buf).unwrap() > 0);
        socket.write_all(reply.as_bytes()).unwrap();
    });
    (port, handle)
}
#[test]
fn http_name_and_peer_checks_prevent_redirect_and_ip_alias_bypasses() {
    let denied = TcpListener::bind("127.0.0.1:0").unwrap();
    denied.set_nonblocking(true).unwrap();
    let blocked = denied.local_addr().unwrap().port();
    let (port, job) = server(format!(
        "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{blocked}/secret\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    ));
    let (mut rt, _) = runtime(vec![rule("127.0.0.1", Some(port))], vec![]);
    rt.set_global("url", Value::String(format!("http://127.0.0.1:{port}/")))
        .unwrap();
    let mut output = Vec::new();
    let error=rt.execute_source("$saved='unchanged'; try { $saved=Http::get($url); } catch (PermissionError $e) { echo 'denied'; }",&mut output);
    error.unwrap();
    assert_eq!(
        rt.get_global("saved"),
        Some(&Value::String("unchanged".into()))
    );
    assert_eq!(output, b"denied");
    job.join().unwrap();
    assert_eq!(
        denied.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    let (mut rt, _) = runtime(
        vec![rule("localhost", Some(blocked))],
        vec![rule("127.0.0.1", None), rule("::1", None)],
    );
    rt.set_global("url", Value::String(format!("http://localhost:{blocked}/")))
        .unwrap();
    let error = rt
        .execute_source("Http::get($url);", &mut Vec::new())
        .unwrap_err();
    assert!(error.message.starts_with("PermissionError:"), "{error}");
    assert_eq!(
        denied.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}
#[test]
fn scoped_http_succeeds_and_denies_custom_host_before_connecting() {
    let (port, job) =
        server("HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello".into());
    let (mut rt, _) = runtime(vec![rule("127.0.0.1", Some(port))], vec![]);
    rt.set_global("url", Value::String(format!("http://127.0.0.1:{port}/")))
        .unwrap();
    rt.execute_source(
        "$response=Http::get($url); $text=$response->text();",
        &mut Vec::new(),
    )
    .unwrap();
    assert_eq!(rt.get_global("text"), Some(&Value::String("hello".into())));
    job.join().unwrap();
    let denied = TcpListener::bind("127.0.0.1:0").unwrap();
    denied.set_nonblocking(true).unwrap();
    let port = denied.local_addr().unwrap().port();
    rt.set_global("url", Value::String(format!("http://127.0.0.1:{port}/")))
        .unwrap();
    let error = rt
        .execute_source(
            "Http::get($url,['headers'=>['Host'=>'other.invalid']]);",
            &mut Vec::new(),
        )
        .unwrap_err();
    assert!(error.message.starts_with("TypeError:"), "{error}");
    assert!(denied.accept().is_err());
}
#[test]
fn connected_handles_recheck_revocation_and_scoped_listeners_fail_closed() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (mut rt, manager) = runtime(vec![rule("127.0.0.1", Some(port))], vec![]);
    rt.set_global("port", Value::Int(port.into())).unwrap();
    rt.execute_source(
        "$socket=Socket::connect('127.0.0.1',$port);",
        &mut Vec::new(),
    )
    .unwrap();
    let (peer, _) = listener.accept().unwrap();
    peer.set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    manager.revoke(rule("127.0.0.1", Some(port))).unwrap();
    let error = rt
        .execute_source(
            "Stream::write($socket,Bytes::encodeUtf8('secret'));",
            &mut Vec::new(),
        )
        .unwrap_err();
    assert!(error.message.starts_with("PermissionError:"), "{error}");
    rt.execute_source("Stream::close($socket);", &mut Vec::new())
        .unwrap();
    let mut peer = peer;
    let mut buf = [0; 32];
    assert_eq!(peer.read(&mut buf).unwrap(), 0);
    let error = rt
        .execute_source("Socket::listen('127.0.0.1',$port);", &mut Vec::new())
        .unwrap_err();
    assert!(error.message.starts_with("PermissionError:"));
}
