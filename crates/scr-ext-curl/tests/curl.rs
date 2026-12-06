use scr_ext_curl::{CurlOptions, register_with_options};
use scr_runtime::{Runtime, RuntimeOptions, Value};
use std::{
    io::{Read, Write},
    net::TcpListener,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
};

struct Server {
    url: String,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}
impl Server {
    fn new(handler: impl Fn(&[u8]) -> Vec<u8> + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let handler = Arc::new(handler);
        let worker = thread::spawn(move || {
            let mut jobs = vec![];
            while !stopped.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let handler = handler.clone();
                        jobs.push(thread::spawn(move || {
                            // Accepted sockets can inherit the listener's
                            // nonblocking mode on BSD-derived platforms.
                            stream.set_nonblocking(false).unwrap();
                            stream
                                .set_read_timeout(Some(Duration::from_secs(2)))
                                .unwrap();
                            let mut data = vec![];
                            let mut buffer = [0; 1024];
                            while data.len() < 32 * 1024 {
                                let count = match stream.read(&mut buffer) {
                                    Ok(0) | Err(_) => return,
                                    Ok(n) => n,
                                };
                                data.extend_from_slice(&buffer[..count]);
                                if let Some(end) = data.windows(4).position(|s| s == b"\r\n\r\n") {
                                    let headers = String::from_utf8_lossy(&data[..end]);
                                    let length = headers
                                        .lines()
                                        .filter_map(|line| line.split_once(':'))
                                        .find(|(name, _)| {
                                            name.eq_ignore_ascii_case("content-length")
                                        })
                                        .map_or(0, |(_, value)| {
                                            value.trim().parse::<usize>().unwrap()
                                        });
                                    if data.len() >= end + 4 + length {
                                        break;
                                    }
                                }
                            }
                            let _ = stream.write_all(&handler(&data));
                        }));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(1))
                    }
                    Err(e) => panic!("fixture accept: {e}"),
                }
            }
            for job in jobs {
                job.join().unwrap();
            }
        });
        Self {
            url,
            stop,
            thread: Some(worker),
        }
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.take().unwrap().join().unwrap();
    }
}
fn response(status: u16, headers: &str, body: &[u8]) -> Vec<u8> {
    let mut output = format!(
        "HTTP/1.1 {status} Fixture\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n",
        body.len()
    )
    .into_bytes();
    output.extend_from_slice(body);
    output
}
fn routes(request: &[u8]) -> Vec<u8> {
    let path = std::str::from_utf8(request.split(|b| *b == b' ').nth(1).unwrap()).unwrap();
    match path {
        "/binary" => response(200, "", b"\0\xff"),
        "/empty" => response(200, "", b""),
        "/error" => response(404, "", b"missing"),
        "/redirect" => response(302, "Location: /one\r\n", b"intermediate"),
        "/file" => response(302, "Location: file:///etc/passwd\r\n", b""),
        "/credentials" => response(302, "Location: http://user:secret@example.invalid\r\n", b""),
        "/loop" => response(302, "Location: /loop\r\n", b""),
        "/post" => response(200, "", request),
        "/four" => response(200, "", b"1234"),
        "/five" => response(200, "", b"12345"),
        "/slow" => {
            thread::sleep(Duration::from_millis(200));
            response(200, "", b"slow")
        }
        _ => response(200, "", b"one"),
    }
}
fn runtime(options: CurlOptions) -> Runtime {
    let mut runtime = Runtime::new();
    scr_stdlib::register(&mut runtime).unwrap();
    register_with_options(&mut runtime, options).unwrap();
    runtime
}
fn run(runtime: &mut Runtime, source: &str) -> Result<Vec<u8>, scr_runtime::RuntimeError> {
    let mut output = vec![];
    runtime.execute_source(source, &mut output)?;
    Ok(output)
}
fn set_url(runtime: &mut Runtime, url: &str) {
    runtime
        .set_global("url", Value::String(url.into()))
        .unwrap();
}

#[test]
fn blocking_binary_empty_status_info_and_output_share_the_bounded_sink() {
    let server = Server::new(routes);
    let mut runtime = runtime(CurlOptions::default());
    set_url(&mut runtime, &server.url);
    for _ in 0..32 {
        let output = run(&mut runtime, r#"
        $ch = curl_init($url . '/binary');
        curl_setopt($ch, CURLOPT_RETURNTRANSFER, true);
        $binary = curl_exec($ch); $info = curl_getinfo($ch);
        $status = curl_getinfo($ch, CURLINFO_RESPONSE_CODE); $error = curl_error($ch);
        curl_setopt($ch, CURLOPT_URL, $url . '/empty'); $empty = curl_exec($ch);
        curl_setopt($ch, CURLOPT_URL, $url . '/error'); $missing = curl_exec($ch);
        curl_setopt($ch, CURLOPT_FAILONERROR, true); $failed = curl_exec($ch); $errno = curl_errno($ch);
        curl_setopt_array($ch, [CURLOPT_URL => $url . '/binary', CURLOPT_FAILONERROR => false, CURLOPT_RETURNTRANSFER => false]);
        $written = curl_exec($ch); $finalCode=curl_errno($ch);$finalError=curl_error($ch);$finalInfo=curl_getinfo($ch); curl_close($ch); curl_close($ch);
    "#).unwrap();
        assert_eq!(
            output,
            b"\0\xff",
            "result={:?}, code={:?}, error={:?}, info={:?}",
            runtime.get_global("written"),
            runtime.get_global("finalCode"),
            runtime.get_global("finalError"),
            runtime.get_global("finalInfo")
        );
        assert_eq!(
            runtime.get_global("binary"),
            Some(&Value::Bytes(Rc::from(&b"\0\xff"[..])))
        );
        assert_eq!(
            runtime.get_global("empty"),
            Some(&Value::Bytes(Rc::from(&b""[..])))
        );
        assert_eq!(
            runtime.get_global("missing"),
            Some(&Value::Bytes(Rc::from(&b"missing"[..])))
        );
        assert_eq!(runtime.get_global("status"), Some(&Value::Int(200)));
        assert_eq!(
            runtime.get_global("error"),
            Some(&Value::String(String::new()))
        );
        assert_eq!(runtime.get_global("failed"), Some(&Value::Bool(false)));
        assert_eq!(runtime.get_global("errno"), Some(&Value::Int(22)));
        assert_eq!(runtime.get_global("written"), Some(&Value::Bool(true)));
    }
}

#[test]
fn multi_transfers_overlap_and_report_each_completion_once() {
    let arrivals = Arc::new(AtomicUsize::new(0));
    let count = arrivals.clone();
    let server = Server::new(move |_| {
        count.fetch_add(1, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(2);
        while count.load(Ordering::SeqCst) < 3 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(1));
        }
        response(
            200,
            "",
            if count.load(Ordering::SeqCst) == 3 {
                b"overlap"
            } else {
                b"sequential"
            },
        )
    });
    let mut runtime = runtime(CurlOptions::default());
    set_url(&mut runtime, &server.url);
    let output = run(&mut runtime, r#"
        $mh = curl_multi_init(); $handles = [];
        foreach ([$url, $url, $url] as $url) {
            $ch = curl_init($url); curl_setopt($ch, CURLOPT_RETURNTRANSFER, true);
            curl_setopt($ch, CURLOPT_TIMEOUT, 10); curl_multi_add_handle($mh, $ch); $handles[] = $ch;
        }
        while (true) { $running = curl_multi_exec($mh); if ($running === 0) { break; } curl_multi_select($mh, 1.0); }
        $completed = 0;
        while (true) { $message = curl_multi_info_read($mh); if ($message === false) { break; }
            if ($message['msg'] === CURLMSG_DONE && $message['result'] === CURLE_OK) { $completed += 1; }
        }
        foreach ($handles as $ch) { echo Bytes::decodeUtf8(curl_multi_getcontent($ch)); curl_multi_remove_handle($mh, $ch); curl_close($ch); }
        $empty = curl_multi_exec($mh); $wait = curl_multi_select($mh, 0.0); curl_multi_close($mh); curl_multi_close($mh);
    "#).unwrap();
    assert_eq!(output, b"overlapoverlapoverlap");
    assert_eq!(runtime.get_global("completed"), Some(&Value::Int(3)));
    assert_eq!(runtime.get_global("empty"), Some(&Value::Int(0)));
    assert_eq!(runtime.get_global("wait"), Some(&Value::Int(0)));
}

#[test]
fn posts_headers_redirect_methods_and_redirect_policy_are_explicit() {
    let server = Server::new(routes);
    let mut runtime = runtime(CurlOptions::default());
    set_url(&mut runtime, &server.url);
    run(&mut runtime, r#"
        $ch = curl_init($url . '/post'); curl_setopt_array($ch, [
            CURLOPT_RETURNTRANSFER => true, CURLOPT_POSTFIELDS => Bytes::encodeUtf8('hello'),
            CURLOPT_CUSTOMREQUEST => 'PATCH', CURLOPT_HTTPHEADER => ['X-Example: yes']]);
        $body = Bytes::decodeUtf8(curl_exec($ch));
        curl_setopt_array($ch, [CURLOPT_HTTPGET => true, CURLOPT_URL => $url . '/redirect', CURLOPT_FOLLOWLOCATION => true]);
        $redirected = curl_exec($ch); $count = curl_getinfo($ch, CURLINFO_REDIRECT_COUNT);
        curl_setopt($ch, CURLOPT_URL, $url . '/loop'); $loop = curl_exec($ch); $loopError = curl_errno($ch);
        curl_close($ch);
    "#).unwrap();
    let Some(Value::String(body)) = runtime.get_global("body") else {
        panic!()
    };
    assert!(body.starts_with("PATCH /post HTTP/1.1\r\n"), "{body}");
    assert!(body.contains("X-Example: yes"));
    assert!(body.ends_with("hello"));
    assert_eq!(
        runtime.get_global("redirected"),
        Some(&Value::Bytes(Rc::from(&b"one"[..])))
    );
    assert_eq!(runtime.get_global("count"), Some(&Value::Int(1)));
    assert_eq!(runtime.get_global("loop"), Some(&Value::Bool(false)));
    assert_eq!(runtime.get_global("loopError"), Some(&Value::Int(47)));
    for path in ["/file", "/credentials"] {
        set_url(&mut runtime, &format!("{}{path}", server.url));
        let error = run(
            &mut runtime,
            "$ch=curl_init($url);curl_setopt($ch,CURLOPT_FOLLOWLOCATION,true);curl_exec($ch);",
        )
        .unwrap_err();
        assert!(error.message.contains("TypeError"), "{error}");
        assert!(!error.to_string().contains("secret"));
    }
}

#[test]
fn cross_origin_redirects_drop_custom_authorization_and_cookie_headers() {
    let destination = Server::new(|request| response(200, "", request));
    let location = format!("Location: {}/post\r\n", destination.url);
    let origin = Server::new(move |_| response(302, &location, b""));
    let mut runtime = runtime(CurlOptions::default());
    set_url(&mut runtime, &origin.url);
    run(&mut runtime, "$ch=curl_init($url);curl_setopt_array($ch,[CURLOPT_RETURNTRANSFER=>true,CURLOPT_FOLLOWLOCATION=>true,CURLOPT_HTTPHEADER=>['Authorization: Bearer secret','Cookie: secret=yes']]);$body=Bytes::decodeUtf8(curl_exec($ch));").unwrap();
    let Some(Value::String(body)) = runtime.get_global("body") else {
        panic!()
    };
    assert!(!body.to_ascii_lowercase().contains("authorization:"));
    assert!(!body.to_ascii_lowercase().contains("cookie:"));
    assert!(!body.contains("secret"));
}

#[test]
fn exact_body_and_retained_limits_fail_without_partial_success() {
    let server = Server::new(routes);
    let mut runtime = runtime(CurlOptions {
        max_body_bytes: 4,
        max_buffered_bytes: 4,
        ..Default::default()
    });
    set_url(&mut runtime, &server.url);
    run(&mut runtime, "$ch=curl_init($url.'/four');curl_setopt($ch,CURLOPT_RETURNTRANSFER,true);$exact=curl_exec($ch);curl_setopt($ch,CURLOPT_URL,$url.'/five');$preserved='unchanged';$limited=false;try{$preserved=curl_exec($ch);}catch(CurlLimitError $e){$limited=true;}").unwrap();
    assert_eq!(
        runtime.get_global("exact"),
        Some(&Value::Bytes(Rc::from(&b"1234"[..])))
    );
    assert_eq!(
        runtime.get_global("preserved"),
        Some(&Value::String("unchanged".into()))
    );
    assert_eq!(runtime.get_global("limited"), Some(&Value::Bool(true)));
    // Completed retained handles share a budget, and close releases that budget.
    run(&mut runtime, "$a=curl_init($url.'/four');curl_setopt($a,CURLOPT_RETURNTRANSFER,true);curl_exec($a);$b=curl_init($url.'/one');$aggregate=false;try{curl_exec($b);}catch(CurlLimitError $e){$aggregate=true;}curl_close($a);$released=curl_exec($b);").unwrap();
    assert_eq!(runtime.get_global("aggregate"), Some(&Value::Bool(true)));
    assert_eq!(runtime.get_global("released"), Some(&Value::Bool(true)));
}

#[test]
fn timeout_is_a_transfer_failure_and_cancellation_remains_fatal() {
    let server = Server::new(routes);
    let mut runtime = runtime(CurlOptions::default());
    set_url(&mut runtime, &server.url);
    run(&mut runtime, "$ch=curl_init($url.'/slow');curl_setopt($ch,CURLOPT_TIMEOUT_MS,30);$failed=curl_exec($ch);$code=curl_errno($ch);").unwrap();
    assert_eq!(runtime.get_global("failed"), Some(&Value::Bool(false)));
    assert_eq!(runtime.get_global("code"), Some(&Value::Int(28)));
    let flag = Arc::new(AtomicBool::new(false));
    let mut runtime = Runtime::with_options(RuntimeOptions {
        interrupt_flag: Some(flag.clone()),
        ..Default::default()
    });
    scr_ext_curl::register(&mut runtime).unwrap();
    set_url(&mut runtime, &format!("{}/slow", server.url));
    let interrupt = thread::spawn(move || {
        thread::sleep(Duration::from_millis(30));
        flag.store(true, Ordering::Relaxed);
    });
    let error = run(
        &mut runtime,
        "$ch=curl_init($url);$caught=false;try{curl_exec($ch);}catch(Error $e){$caught=true;}",
    )
    .unwrap_err();
    interrupt.join().unwrap();
    assert!(error.message.contains("interrupted"), "{error}");
    assert_eq!(runtime.get_global("caught"), Some(&Value::Bool(false)));
    let Some(Value::NativeObject(handle)) = runtime.get_global("ch") else {
        panic!()
    };
    assert_eq!(handle.get_property("closed").unwrap(), Value::Bool(true));
}

#[test]
fn types_options_membership_close_ownership_and_execution_cleanup_are_checked() {
    let mut runtime = runtime(CurlOptions::default());
    for expression in [
        "curl_init('file:///etc/passwd');",
        "curl_init('http://user:secret@example.invalid');",
        "curl_init('http://@example.invalid');",
        "curl_setopt($ch,CURLOPT_TIMEOUT,'10');",
        "curl_setopt($ch,CURLOPT_TIMEOUT,-1);",
        "curl_setopt($ch,CURLOPT_TIMEOUT,31);",
        "curl_setopt($ch,CURLOPT_SSL_VERIFYPEER,false);",
        "curl_setopt($ch,CURLOPT_SSL_VERIFYHOST,0);",
        "curl_setopt($ch,'CURLOPT_PROXY','http://example.invalid');",
        "curl_setopt($ch,CURLOPT_HTTPHEADER,['X: a\\r\\nb']);",
        "curl_setopt($ch,CURLOPT_CUSTOMREQUEST,'CONNECT');",
        "curl_exec($ch);",
    ] {
        let source = format!("$ch=curl_init();{expression}");
        let error = run(&mut runtime, &source).unwrap_err();
        assert!(!error.message.contains("secret"), "{error}");
    }
    run(&mut runtime, "$duplicate=false;$mutate=false;$execute=false;$a=curl_init('http://127.0.0.1:1');$m=curl_multi_init();$n=curl_multi_init();curl_multi_add_handle($m,$a);try{curl_multi_add_handle($n,$a);}catch(CurlStateError $e){$duplicate=true;}try{curl_setopt($a,CURLOPT_TIMEOUT,1);}catch(CurlStateError $e){$mutate=true;}try{curl_exec($a);}catch(CurlStateError $e){$execute=true;}curl_multi_close($m);curl_setopt($a,CURLOPT_TIMEOUT,1);curl_multi_add_handle($n,$a);curl_close($a);$remaining=curl_multi_exec($n);").unwrap();
    for name in ["duplicate", "mutate", "execute"] {
        assert_eq!(runtime.get_global(name), Some(&Value::Bool(true)));
    }
    assert_eq!(runtime.get_global("remaining"), Some(&Value::Int(0)));
    let foreign = runtime.get_global("a").unwrap().clone();
    let mut other = Runtime::new();
    scr_ext_curl::register(&mut other).unwrap();
    other.set_global("foreign", foreign).unwrap();
    let error = run(&mut other, "curl_close($foreign);").unwrap_err();
    assert!(error.message.contains("another runtime"), "{error}");
    run(&mut runtime, "$a=curl_init();$m=curl_multi_init();").unwrap();
    for name in ["a", "m"] {
        let Some(Value::NativeObject(handle)) = runtime.get_global(name) else {
            panic!()
        };
        assert_eq!(handle.get_property("closed").unwrap(), Value::Bool(true));
    }
}

#[test]
fn host_handle_limits_and_option_updates_are_atomic() {
    let mut runtime = runtime(CurlOptions {
        max_handles: 1,
        max_multi_handles: 1,
        ..Default::default()
    });
    run(&mut runtime, "$easy=false;$multi=false;$ch=curl_init();try{curl_init();}catch(CurlLimitError $e){$easy=true;}curl_close($ch);$ch=curl_init();$mh=curl_multi_init();try{curl_multi_init();}catch(CurlLimitError $e){$multi=true;}curl_multi_close($mh);$mh=curl_multi_init();").unwrap();
    assert_eq!(runtime.get_global("easy"), Some(&Value::Bool(true)));
    assert_eq!(runtime.get_global("multi"), Some(&Value::Bool(true)));
    let server = Server::new(routes);
    set_url(&mut runtime, &server.url);
    run(&mut runtime, "$ch=curl_init($url.'/one');try{curl_setopt_array($ch,[CURLOPT_URL=>$url.'/error',CURLOPT_TIMEOUT=>'bad']);}catch(TypeError $e){}curl_setopt($ch,CURLOPT_RETURNTRANSFER,true);$body=curl_exec($ch);").unwrap();
    assert_eq!(
        runtime.get_global("body"),
        Some(&Value::Bytes(Rc::from(&b"one"[..])))
    );
}

#[test]
fn untrusted_tls_certificates_are_rejected() {
    let certificate = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
    let config = rustls::ServerConfig::builder()
        .with_no_client_auth()
        .with_single_cert(
            vec![certificate.cert.der().clone()],
            rustls::pki_types::PrivateKeyDer::Pkcs8(certificate.key_pair.serialize_der().into()),
        )
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let worker = thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let connection = rustls::ServerConnection::new(Arc::new(config)).unwrap();
        let mut stream = rustls::StreamOwned::new(connection, socket);
        let mut data = [0; 1024];
        let _ = stream.read(&mut data);
    });
    let mut runtime = runtime(CurlOptions::default());
    set_url(
        &mut runtime,
        &format!("https://localhost:{}", address.port()),
    );
    run(
        &mut runtime,
        "$ch=curl_init($url);$failed=curl_exec($ch);$code=curl_errno($ch);",
    )
    .unwrap();
    worker.join().unwrap();
    assert_eq!(runtime.get_global("failed"), Some(&Value::Bool(false)));
    assert_eq!(runtime.get_global("code"), Some(&Value::Int(60)));
}

#[test]
fn permission_and_output_limits_are_not_normal_transfer_failures() {
    let server = Server::new(routes);
    let mut options = RuntimeOptions::default();
    options.context.permissions.deny_legacy("http.request");
    let mut runtime = Runtime::with_options(options);
    scr_ext_curl::register(&mut runtime).unwrap();
    set_url(&mut runtime, &server.url);
    let error = run(&mut runtime, "$ch=curl_init($url);curl_exec($ch);").unwrap_err();
    assert!(error.message.contains("PermissionError"));
    let mut runtime = Runtime::with_options(RuntimeOptions {
        max_output_bytes: Some(2),
        ..Default::default()
    });
    scr_ext_curl::register(&mut runtime).unwrap();
    set_url(&mut runtime, &server.url);
    assert!(run(&mut runtime, "$ch=curl_init($url);curl_exec($ch);").is_err());
}

#[test]
fn registration_is_pure_and_constants_reject_duplicate_registration() {
    let mut runtime = Runtime::new();
    scr_ext_curl::register(&mut runtime).unwrap();
    assert_eq!(
        runtime.get_constant("CURLOPT_TIMEOUT"),
        Some(&Value::String("CURLOPT_TIMEOUT".into()))
    );
    assert!(scr_ext_curl::register(&mut runtime).is_err());
}

#[test]
fn batch_overlaps_bounds_admission_preserves_order_and_http_response_methods() {
    let current = Arc::new(AtomicUsize::new(0));
    let peak = Arc::new(AtomicUsize::new(0));
    let active = current.clone();
    let maximum = peak.clone();
    let server = Server::new(move |request| {
        let count = active.fetch_add(1, Ordering::SeqCst) + 1;
        maximum.fetch_max(count, Ordering::SeqCst);
        thread::sleep(Duration::from_millis(25));
        active.fetch_sub(1, Ordering::SeqCst);
        if request.starts_with(b"GET /missing ") {
            response(404, "X-Repeat: a\r\nX-Repeat: b\r\n", b"missing")
        } else {
            response(200, "Content-Type: application/json\r\n", b"{\"value\":42}")
        }
    });
    let mut runtime = runtime(CurlOptions::default());
    set_url(&mut runtime, &server.url);
    let output = run(&mut runtime, r#"
        $results=Http::batch([$url,$url.'/missing',$url,$url,$url],['concurrency'=>2]);
        $first=$results[0]['response'];$json=$first->json();echo str($json['value']);
        $status=$results[1]['response']->status;$ok=$results[1]['ok'];$httpOk=$results[1]['response']->ok();
        $repeat=$results[1]['response']->headers['x-repeat'];$last=$results[4]['response']->text();
    "#).unwrap();
    assert_eq!(output, b"42");
    assert_eq!(runtime.get_global("status"), Some(&Value::Int(404)));
    assert_eq!(runtime.get_global("ok"), Some(&Value::Bool(true)));
    assert_eq!(runtime.get_global("httpOk"), Some(&Value::Bool(false)));
    assert_eq!(
        runtime.get_global("repeat"),
        Some(&Value::list(vec![
            Value::String("a".into()),
            Value::String("b".into())
        ]))
    );
    assert_eq!(peak.load(Ordering::SeqCst), 2);
}

#[test]
fn batch_mixed_requests_errors_and_retry_policy_match_http() {
    let retries = Arc::new(AtomicUsize::new(0));
    let attempts = retries.clone();
    let server = Server::new(move |request| {
        if request.starts_with(b"GET /retry ") && attempts.fetch_add(1, Ordering::SeqCst) == 0 {
            response(503, "Retry-After: 0\r\n", b"retry")
        } else if request.starts_with(b"GET /binary ") {
            response(200, "", b"\xff")
        } else if request.starts_with(b"GET /disconnect ") {
            vec![]
        } else {
            response(200, "", request)
        }
    });
    let mut runtime = runtime(CurlOptions::default());
    set_url(&mut runtime, &server.url);
    run(&mut runtime, r#"
        $results=Http::batch([
            ['url'=>$url.'/retry','retry'=>['maxRetries'=>2,'backoffMs'=>0]],
            ['url'=>$url.'/echo','method'=>'POST','body'=>'payload','headers'=>['X-Example'=>'yes']],
            $url.'/disconnect',$url.'/binary',
            ['url'=>$url.'/binary','responseType'=>'bytes']
        ],['concurrency'=>2]);
        $attempts=$results[0]['attempts'];$body=$results[1]['response']->text();
        $connection=$results[2]['error']['kind'];$encoding=$results[3]['error']['kind'];
        $binary=$results[4]['response']->bytes();
    "#).unwrap();
    assert_eq!(runtime.get_global("attempts"), Some(&Value::Int(2)));
    let Some(Value::String(body)) = runtime.get_global("body") else {
        panic!()
    };
    assert!(body.starts_with("POST /echo HTTP/1.1"));
    assert!(body.ends_with("payload"));
    assert!(body.contains("X-Example: yes"));
    assert_eq!(
        runtime.get_global("connection"),
        Some(&Value::String("ConnectionError".into()))
    );
    assert_eq!(
        runtime.get_global("encoding"),
        Some(&Value::String("EncodingError".into()))
    );
    assert_eq!(
        runtime.get_global("binary"),
        Some(&Value::Bytes(Rc::from(&b"\xff"[..])))
    );
    let error = run(
        &mut runtime,
        "Http::batch([['url'=>$url,'method'=>'POST']],['retry'=>['maxRetries'=>1]]);",
    )
    .unwrap_err();
    assert!(error.message.contains("positive retries"));
}

#[test]
fn batch_timeouts_fail_fast_and_resource_limits_preserve_assignments() {
    let server = Server::new(routes);
    let mut runtime = runtime(CurlOptions::default());
    set_url(&mut runtime, &server.url);
    run(&mut runtime, "$results=Http::batch([$url.'/slow',$url],['timeoutMs'=>20]);$error=$results[0]['error']['kind'];$other=$results[1]['ok'];").unwrap();
    assert_eq!(
        runtime.get_global("error"),
        Some(&Value::String("TimeoutError".into()))
    );
    assert_eq!(runtime.get_global("other"), Some(&Value::Bool(true)));
    let error=run(&mut runtime,"$preserved='old';$preserved=Http::batch([$url.'/slow',$url],['timeoutMs'=>10,'failFast'=>true]);").unwrap_err();
    assert!(error.message.contains("TimeoutError"));
    assert_eq!(
        runtime.get_global("preserved"),
        Some(&Value::String("old".into()))
    );
    let error = run(
        &mut runtime,
        "Http::batch([$url.'/five'],['maxBodyBytes'=>4]);",
    )
    .unwrap_err();
    assert!(error.message.contains("CurlLimitError"));
    for source in [
        "Http::batch([$url],['concurrency'=>0]);",
        "Http::batch([$url],['retries'=>1]);",
        "Http::batch([$url],['follow_redirects'=>true]);",
        "Http::batch([$url,['url'=>'file:///bad']]);",
    ] {
        assert!(run(&mut runtime, source).is_err(), "{source}");
    }
    run(&mut runtime, "$empty=Http::batch([]);").unwrap();
    assert_eq!(runtime.get_global("empty"), Some(&Value::list(vec![])));
}

#[test]
fn batch_downloads_publish_binary_files_and_preflight_all_destinations() {
    let server = Server::new(routes);
    let directory = tempfile::tempdir().unwrap();
    let mut runtime = runtime(CurlOptions::default());
    set_url(&mut runtime, &server.url);
    runtime
        .set_global(
            "directory",
            Value::String(directory.path().to_str().unwrap().replace('\\', "/")),
        )
        .unwrap();
    run(
        &mut runtime,
        r#"
        $results=Http::downloadBatch([
            ['url'=>$url.'/binary','destination'=>$directory.'/a.bin'],
            ['url'=>$url.'/error','destination'=>$directory.'/bad.bin'],
            ['url'=>$url.'/one','destination'=>$directory.'/b.bin']
        ],['concurrency'=>2]);
        $bytes=$results[0]['response']['bytesWritten'];$bad=$results[1]['error']['kind'];
    "#,
    )
    .unwrap();
    assert_eq!(
        std::fs::read(directory.path().join("a.bin")).unwrap(),
        b"\0\xff"
    );
    assert_eq!(
        std::fs::read(directory.path().join("b.bin")).unwrap(),
        b"one"
    );
    assert!(!directory.path().join("bad.bin").exists());
    assert_eq!(runtime.get_global("bytes"), Some(&Value::Int(2)));
    assert_eq!(
        runtime.get_global("bad"),
        Some(&Value::String("HttpStatusError".into()))
    );
    for jobs in [
        "[['url'=>$url,'destination'=>$directory.'/new'],['url'=>$url,'destination'=>$directory.'/a.bin']]",
        "[['url'=>$url,'destination'=>$directory.'/same'],['url'=>$url,'destination'=>$directory.'/./same']]",
    ] {
        assert!(run(&mut runtime, &format!("Http::downloadBatch({jobs});")).is_err());
        assert!(!directory.path().join("new").exists());
        assert!(!directory.path().join("same").exists());
    }
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 2);
}

#[test]
fn batch_download_policies_aggregate_limits_and_cancellation_leave_no_files() {
    use scr_stdlib::FilesystemPolicy;
    let server = Server::new(routes);
    let directory = tempfile::tempdir().unwrap();
    let options = RuntimeOptions {
        context: scr_runtime::ContextOptions {
            working_directory: directory.path().to_owned(),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut runtime = Runtime::with_options(options.clone());
    scr_ext_curl::register_with_batch_config(
        &mut runtime,
        CurlOptions::default(),
        scr_ext_curl::BatchConfig {
            filesystem: FilesystemPolicy {
                roots: Some(vec![directory.path().to_owned()]),
                ..Default::default()
            },
            ..Default::default()
        },
    )
    .unwrap();
    set_url(&mut runtime, &server.url);
    assert!(
        run(
            &mut runtime,
            "Http::downloadBatch([['url'=>$url,'destination'=>'../outside-batch.bin']]);"
        )
        .unwrap_err()
        .message
        .contains("PermissionError")
    );
    assert!(
        run(
            &mut runtime,
            "Http::downloadBatch([['url'=>$url,'destination'=>'a.bin']],['maxTotalBytes'=>64]);"
        )
        .unwrap_err()
        .message
        .contains("HttpBatchLimitError")
    );
    assert!(run(&mut runtime,"Http::downloadBatch([['url'=>$url.'/five','destination'=>'a.bin']],['maxBodyBytes'=>4]);").is_err());
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(
            directory.path().join("target"),
            directory.path().join("link"),
        )
        .unwrap();
        assert!(
            run(
                &mut runtime,
                "Http::downloadBatch([['url'=>$url,'destination'=>'link']]);"
            )
            .is_err()
        );
        assert!(!directory.path().join("target").exists());
        std::fs::remove_file(directory.path().join("link")).unwrap();
    }
    let flag = Arc::new(AtomicBool::new(false));
    let mut runtime = Runtime::with_options(RuntimeOptions {
        interrupt_flag: Some(flag.clone()),
        ..options
    });
    scr_ext_curl::register(&mut runtime).unwrap();
    set_url(&mut runtime, &server.url);
    let interrupt = thread::spawn(move || {
        thread::sleep(Duration::from_millis(40));
        flag.store(true, Ordering::Relaxed);
    });
    assert!(run(&mut runtime,"Http::downloadBatch([['url'=>$url.'/slow','destination'=>'a.bin'],['url'=>$url,'destination'=>'b.bin']]);").unwrap_err().message.contains("interrupted"));
    interrupt.join().unwrap();
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 0);
}

#[test]
fn batch_exact_result_budget_item_limit_and_native_permits_are_enforced() {
    use scr_runtime::MapKey;
    let server = Server::new(routes);
    let mut runtime = runtime(CurlOptions {
        max_handles: 1,
        ..Default::default()
    });
    set_url(&mut runtime, &server.url);
    let slot = std::mem::size_of::<Value>();
    let key = MapKey::LOGICAL_BYTES;
    let headers = slot + 2 * (key + 2 * slot) + "content-length".len() + 1 + "connection".len() + 5;
    let envelope = slot + 4 * (key + slot) + "okresponseerrorattempts".len();
    let exact = slot + envelope + headers + 4;
    runtime
        .set_global("exact", Value::Int(exact as i64))
        .unwrap();
    run(
        &mut runtime,
        "$results=Http::batch([$url.'/four'],['maxTotalBytes'=>$exact]);",
    )
    .unwrap();
    let error = run(
        &mut runtime,
        "Http::batch([$url.'/four'],['maxTotalBytes'=>$exact-1]);",
    )
    .unwrap_err();
    assert!(error.message.contains("HttpBatchLimitError"), "{error}");
    run(&mut runtime,"$held=curl_init();$limited=false;try{Http::batch([$url]);}catch(CurlLimitError $e){$limited=true;}curl_close($held);$results=Http::batch([$url,$url,$url]);$count=len($results);").unwrap();
    assert_eq!(runtime.get_global("limited"), Some(&Value::Bool(true)));
    assert_eq!(runtime.get_global("count"), Some(&Value::Int(3)));
    let mut runtime = Runtime::new();
    scr_ext_curl::register_with_batch_config(
        &mut runtime,
        CurlOptions::default(),
        scr_ext_curl::BatchConfig {
            max_items: 2,
            ..Default::default()
        },
    )
    .unwrap();
    set_url(&mut runtime, &server.url);
    run(&mut runtime, "$results=Http::batch([$url,$url]);").unwrap();
    assert!(
        run(&mut runtime, "Http::batch([$url,$url,$url]);")
            .unwrap_err()
            .message
            .contains("HttpBatchLimitError")
    );
}

#[test]
fn batch_retries_share_deadlines_redirect_limits_and_respect_retry_after() {
    let count = Arc::new(AtomicUsize::new(0));
    let requests = count.clone();
    let server = Server::new(move |request| {
        if request.starts_with(b"GET /start ") {
            response(302, "Location: /retry\r\n", b"")
        } else if request.starts_with(b"GET /long ") {
            requests.fetch_add(1, Ordering::SeqCst);
            response(503, "Retry-After: 31\r\n", b"busy")
        } else {
            requests.fetch_add(1, Ordering::SeqCst);
            response(503, "Retry-After: 1\r\n", b"busy")
        }
    });
    let mut runtime = runtime(CurlOptions::default());
    set_url(&mut runtime, &server.url);
    run(&mut runtime,"$results=Http::batch([$url.'/start'],['maxRedirects'=>1,'retry'=>['maxRetries'=>2,'backoffMs'=>0],'timeoutMs'=>1500]);$kind=$results[0]['error']['kind'];$attempts=$results[0]['attempts'];").unwrap();
    assert_eq!(
        runtime.get_global("kind"),
        Some(&Value::String("RedirectError".into()))
    );
    assert_eq!(runtime.get_global("attempts"), Some(&Value::Int(2)));
    run(&mut runtime,"$results=Http::batch([$url.'/long'],['retry'=>['maxRetries'=>2,'backoffMs'=>0]]);$attempts=$results[0]['attempts'];$status=$results[0]['response']->status;").unwrap();
    assert_eq!(runtime.get_global("attempts"), Some(&Value::Int(1)));
    assert_eq!(runtime.get_global("status"), Some(&Value::Int(503)));
}

#[test]
fn batch_download_race_preserves_existing_file_and_reports_publication_failure() {
    let directory = tempfile::tempdir().unwrap();
    let destination = directory.path().join("race.bin");
    let target = destination.clone();
    let server = Server::new(move |_| {
        std::fs::write(&target, b"existing").unwrap();
        response(200, "", b"new")
    });
    let mut runtime = runtime(CurlOptions::default());
    set_url(&mut runtime, &server.url);
    runtime
        .set_global(
            "destination",
            Value::String(destination.to_str().unwrap().replace('\\', "/")),
        )
        .unwrap();
    run(&mut runtime,"$results=Http::downloadBatch([['url'=>$url,'destination'=>$destination]]);$kind=$results[0]['error']['kind'];").unwrap();
    assert_eq!(
        runtime.get_global("kind"),
        Some(&Value::String("AlreadyExistsError".into()))
    );
    assert_eq!(std::fs::read(destination).unwrap(), b"existing");
    assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
}

#[test]
fn exact_header_request_and_logical_value_limits_include_payloads() {
    let empty = response(200, "", b"");
    let header_size = empty.len();
    let server = Server::new(move |_| empty.clone());
    for (max_header_bytes, success) in [(header_size, true), (header_size - 1, false)] {
        let mut runtime = runtime(CurlOptions {
            max_header_bytes,
            ..Default::default()
        });
        set_url(&mut runtime, &server.url);
        let result = run(&mut runtime, "$ch=curl_init($url);curl_exec($ch);");
        assert_eq!(result.is_ok(), success, "{result:?}");
        if let Err(error) = result {
            assert!(error.message.contains("CurlLimitError"), "{error}");
        }
    }
    let echo = Server::new(routes);
    let url = format!("{}/post", echo.url);
    let mut runtime = runtime(CurlOptions {
        max_request_bytes: url.len() + 4 + 4,
        ..Default::default()
    });
    set_url(&mut runtime, &url);
    run(&mut runtime, "$ch=curl_init($url);curl_setopt($ch,CURLOPT_RETURNTRANSFER,true);curl_setopt($ch,CURLOPT_POSTFIELDS,'1234');$limited=false;try{curl_setopt($ch,CURLOPT_POSTFIELDS,'12345');}catch(CurlLimitError $e){$limited=true;}$body=Bytes::decodeUtf8(curl_exec($ch));").unwrap();
    assert_eq!(runtime.get_global("limited"), Some(&Value::Bool(true)));
    let Some(Value::String(body)) = runtime.get_global("body") else {
        panic!()
    };
    assert!(body.ends_with("1234"));

    let server = Server::new(routes);
    let url = format!("{}/four", server.url);
    let exact = std::mem::size_of::<Value>() + url.len() * 2 + 3 + 4;
    for (max, success) in [(exact, true), (exact - 1, false)] {
        let mut runtime = Runtime::with_options(RuntimeOptions {
            max_value_bytes: Some(max),
            ..Default::default()
        });
        scr_ext_curl::register(&mut runtime).unwrap();
        set_url(&mut runtime, &url);
        let result = run(
            &mut runtime,
            "$ch=curl_init($url);curl_setopt($ch,CURLOPT_RETURNTRANSFER,true);$body=curl_exec($ch);",
        );
        assert_eq!(result.is_ok(), success, "{max}: {result:?}");
    }
}

#[test]
fn multi_mixed_failures_and_limit_recovery_do_not_lose_sibling_completions() {
    let good = Server::new(routes);
    let bad = Server::new(|_| vec![]);
    let mut runtime = runtime(CurlOptions {
        max_body_bytes: 4,
        ..Default::default()
    });
    set_url(&mut runtime, &good.url);
    runtime
        .set_global("bad", Value::String(bad.url.clone()))
        .unwrap();
    run(&mut runtime, r#"
        $mh=curl_multi_init();$handles=[];$limited=false;$running=1;$ticks=0;
        foreach ([$url.'/one',$url.'/five',$bad] as $url) {
            $ch=curl_init($url);curl_setopt($ch,CURLOPT_RETURNTRANSFER,true);curl_multi_add_handle($mh,$ch);$handles[]=$ch;
        }
        while ($running>0 && $ticks<100) {
            try {$running=curl_multi_exec($mh);} catch(CurlLimitError $e) {$limited=true;}
            curl_multi_select($mh,0.01);$ticks+=1;
        }
        $messages=0;while(true){$message=curl_multi_info_read($mh);if($message===false){break;}$messages+=1;}
        $good=curl_multi_getcontent($handles[0]);$large=curl_multi_getcontent($handles[1]);$bad=curl_multi_getcontent($handles[2]);
    "#).unwrap();
    assert_eq!(runtime.get_global("running"), Some(&Value::Int(0)));
    assert_eq!(runtime.get_global("messages"), Some(&Value::Int(3)));
    assert_eq!(runtime.get_global("limited"), Some(&Value::Bool(true)));
    assert_eq!(
        runtime.get_global("good"),
        Some(&Value::Bytes(Rc::from(&b"one"[..])))
    );
    assert_eq!(runtime.get_global("large"), Some(&Value::Bool(false)));
    assert_eq!(runtime.get_global("bad"), Some(&Value::Bool(false)));
}

#[test]
fn scoped_curl_checks_redirect_destination_before_dialing() {
    use scr_runtime::{
        PermissionConfig,
        permissions::{Endpoint, Limits, Permission, PermissionManager, Policy, Rule, Scope},
    };
    let hits = Arc::new(AtomicUsize::new(0));
    let observed = hits.clone();
    let denied = Server::new(move |_| {
        observed.fetch_add(1, Ordering::SeqCst);
        response(200, "", b"secret")
    });
    let destination = denied.url.clone();
    let allowed =
        Server::new(move |_| response(302, &format!("Location: {destination}/secret\r\n"), b""));
    let port = allowed.url.rsplit(':').next().unwrap().parse().unwrap();
    let grant = Rule::new(
        Permission::Net,
        Scope::Endpoint(Endpoint::new("127.0.0.1", Some(port)).unwrap()),
    )
    .unwrap();
    let mut options = RuntimeOptions::default();
    options.context.permissions = PermissionConfig::from_manager(
        PermissionManager::new(
            Policy::restricted(vec![grant], vec![], Limits::default()).unwrap(),
            Policy::unrestricted(),
        )
        .unwrap(),
    );
    let mut rt = Runtime::with_options(options);
    scr_stdlib::register(&mut rt).unwrap();
    register_with_options(&mut rt, CurlOptions::default()).unwrap();
    set_url(&mut rt, &allowed.url);
    run(
        &mut rt,
        "$ch=curl_init($url); curl_setopt($ch,CURLOPT_RETURNTRANSFER,true); $body=curl_exec($ch);",
    )
    .unwrap();
    assert_eq!(
        rt.get_global("body"),
        Some(&Value::Bytes(Vec::new().into()))
    );
    let error = run(&mut rt, "$ch=curl_init($url); curl_setopt($ch,CURLOPT_RETURNTRANSFER,true); curl_setopt($ch,CURLOPT_FOLLOWLOCATION,true); curl_exec($ch);").unwrap_err();
    assert!(error.message.starts_with("PermissionError:"), "{error}");
    assert_eq!(hits.load(Ordering::SeqCst), 0);
}
