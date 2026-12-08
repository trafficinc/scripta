//! Loopback-only diagnostic adapter/driver. No production HTTP or scheduler API.
use super::*;
use crate::NativeResult;
use serde_json::{Value as Json, json};
use std::{
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    time::{Duration, Instant},
};

const REQUESTS: usize = 32;
const POLL: Duration = Duration::from_micros(200);
const CEILING: usize = 16_384;
const CPU_SOURCE: &str =
    "function task($id){$sum=0;for($i=0;$i<10000;$i=$i+1){$sum+=$i;}return $sum;}";
const HTTP_SOURCE: &str = "function task($id){return Bench::request($id);}";

fn error(message: impl Into<String>) -> NativeError {
    NativeError::new("BenchHttpError", message)
}
fn response(bytes: &[u8], id: usize) -> NativeResult<()> {
    let split = bytes
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| error("missing HTTP headers"))?;
    let headers =
        std::str::from_utf8(&bytes[..split]).map_err(|_| error("invalid HTTP headers"))?;
    let expected = format!("id={id}\n");
    let mut lines = headers.split("\r\n");
    if lines.next() != Some("HTTP/1.1 200 OK") {
        return Err(error("unexpected HTTP status"));
    }
    let lengths: Vec<_> = lines
        .filter_map(|line| line.split_once(':'))
        .filter(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .map(|(_, value)| value.trim().parse::<usize>())
        .collect();
    if lengths.len() != 1
        || lengths[0].as_ref().ok() != Some(&expected.len())
        || bytes[split + 4..] != *expected.as_bytes()
    {
        return Err(error("unexpected HTTP length or body"));
    }
    Ok(())
}
struct Connection {
    stream: TcpStream,
    request: Vec<u8>,
    sent: usize,
    received: Vec<u8>,
}
impl Connection {
    fn new(
        address: SocketAddr,
        id: usize,
        delay: usize,
        fault: &str,
        asynchronous: bool,
    ) -> NativeResult<Self> {
        let stream = TcpStream::connect_timeout(&address, Duration::from_secs(2))
            .map_err(|_| error("loopback connect failed"))?;
        stream
            .set_nodelay(true)
            .map_err(|_| error("socket configuration failed"))?;
        stream
            .set_read_timeout(Some(Duration::from_millis(500)))
            .map_err(|_| error("socket timeout failed"))?;
        stream
            .set_write_timeout(Some(Duration::from_millis(500)))
            .map_err(|_| error("socket timeout failed"))?;
        stream
            .set_nonblocking(asynchronous)
            .map_err(|_| error("nonblocking configuration failed"))?;
        Ok(Self {
            stream,
            request: format!(
                "GET /{id}/{delay}/{fault} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
            )
            .into_bytes(),
            sent: 0,
            received: Vec::new(),
        })
    }
    fn step(&mut self, id: usize) -> NativeResult<bool> {
        while self.sent < self.request.len() {
            match self.stream.write(&self.request[self.sent..]) {
                Ok(0) => return Err(error("zero socket write")),
                Ok(n) => self.sent += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(error("socket write failed or timed out")),
            }
        }
        let mut bytes = [0u8; 1024];
        loop {
            match self.stream.read(&mut bytes) {
                Ok(0) => {
                    response(&self.received, id)?;
                    return Ok(true);
                }
                Ok(n) => {
                    if n > CEILING.saturating_sub(self.received.len()) {
                        return Err(error("HTTP response ceiling exceeded"));
                    }
                    self.received.extend_from_slice(&bytes[..n]);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => return Err(error("socket read failed or timed out")),
            }
        }
    }
}

pub(super) fn measure(config: &str) -> Json {
    // Address is provided by the local fixture launcher, never by script code.
    let fields: Vec<_> = config.split(',').collect();
    assert_eq!(fields.len(), 6);
    let mode = fields[0];
    assert!(matches!(mode, "sync" | "fiber_blocking" | "fiber"));
    let selected = mode != "sync";
    let asynchronous = mode == "fiber";
    let workload = fields[1];
    assert!(matches!(workload, "http" | "cpu"));
    let concurrency: usize = fields[2].parse().unwrap();
    assert!(matches!(concurrency, 1 | 4 | 8 | 16));
    let delay: usize = fields[3].parse().unwrap();
    assert!(matches!(delay, 0 | 5 | 20));
    let fault = fields[5];
    assert!(matches!(
        fault,
        "ok" | "fragmented"
            | "exact_ceiling"
            | "bad_body"
            | "truncated"
            | "oversize"
            | "timeout"
            | "cancel"
    ));
    let cancel = fault == "cancel";
    assert!(!cancel || asynchronous);
    let interrupted = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let interrupt_for_driver = interrupted.clone();
    let setup_started = Instant::now();
    let source = if workload == "cpu" {
        CPU_SOURCE
    } else {
        HTTP_SOURCE
    };
    let (mut owner, shared, root) = setup(
        source,
        RuntimeOptions {
            interrupt_flag: Some(interrupted.clone()),
            ..Default::default()
        },
        concurrency + 1,
        selected,
    );
    let root = Rc::new(root);
    let session = selected.then(|| select::persistent::Session::new_shared(&owner, root.clone()));
    let connections = Rc::new(RefCell::new(Vec::new()));
    if workload == "http" {
        let address: SocketAddr = fields[4].parse().unwrap();
        assert!(address.ip().is_loopback());
        for id in 0..REQUESTS {
            connections.borrow_mut().push(Some(
                Connection::new(address, id, delay, fault, asynchronous).unwrap(),
            ));
        }
    }
    let io_connections = connections.clone();
    let suspensions = Rc::new(Cell::new(0usize));
    let suspension_count = suspensions.clone();
    owner
        .register(
            "Bench::request",
            NativeFunction::reentrant(
                NativeSignature::new(vec![NativeType::Int], NativeType::Int),
                move |context, args| {
                    let Value::Int(id) = args[0] else {
                        unreachable!()
                    };
                    let id = usize::try_from(id).unwrap();
                    let mut connection = io_connections
                        .borrow_mut()
                        .get_mut(id)
                        .and_then(Option::take)
                        .ok_or_else(|| context.error(error("duplicate request")))?;
                    let deadline = Instant::now() + Duration::from_millis(500);
                    loop {
                        context.checkpoint()?;
                        if Instant::now() >= deadline {
                            return Err(context.error(error("request timed out")));
                        }
                        if connection.step(id).map_err(|e| context.error(e))? {
                            return Ok(Value::Int(id as i64));
                        }
                        if !asynchronous {
                            return Err(
                                context.error(error("blocking socket unexpectedly pending"))
                            );
                        }
                        // No RefCell borrow crosses suspension. The connection lives
                        // on this fiber's stack and is dropped on cancellation/unwind.
                        suspension_count.set(suspension_count.get() + 1);
                        let suspend = context.runtime.get_callable("Probe::suspend").unwrap();
                        context.invoke(suspend, &[Value::Int(id as i64)])?;
                    }
                },
            ),
        )
        .unwrap();
    let weak = session.as_ref().map(Rc::downgrade);
    let latencies = Rc::new(RefCell::new(Vec::new()));
    let results = latencies.clone();
    let expected = if workload == "cpu" { 49_995_000 } else { -1 };
    owner
        .register(
            "Bench::drive",
            NativeFunction::reentrant(
                NativeSignature::new(vec![NativeType::Callable], NativeType::Int),
                move |context, args| {
                    let session = weak.as_ref().map(|s| s.upgrade().unwrap());
                    let mut next = 0usize;
                    let mut active = Vec::new();
                    let mut completed = 0usize;
                    while completed < REQUESTS {
                        while next < REQUESTS && active.len() < concurrency {
                            let id = next;
                            next += 1;
                            let started = Instant::now();
                            if let Some(session) = &session {
                                let ticket = session
                                    .create(context, args[0].clone())
                                    .map_err(|e| context.error(e))?;
                                let event =
                                    session.start(context, ticket, &[Value::Int(id as i64)])?;
                                match event {
                                    lifecycle::Event::Returned(value) => {
                                        assert_eq!(
                                            value?,
                                            Value::Int(if expected < 0 {
                                                id as i64
                                            } else {
                                                expected
                                            })
                                        );
                                        session
                                            .release(context, ticket)
                                            .map_err(|e| context.error(e))?;
                                        results.borrow_mut().push(started.elapsed().as_nanos());
                                        completed += 1;
                                    }
                                    lifecycle::Event::Suspended(value) => {
                                        assert_eq!(value, Value::Int(id as i64));
                                        active.push((ticket, id, started));
                                    }
                                }
                            } else {
                                let value =
                                    context.invoke(args[0].clone(), &[Value::Int(id as i64)])?;
                                assert_eq!(
                                    value,
                                    Value::Int(if expected < 0 { id as i64 } else { expected })
                                );
                                results.borrow_mut().push(started.elapsed().as_nanos());
                                completed += 1;
                            }
                        }
                        if active.is_empty() {
                            continue;
                        }
                        if cancel {
                            interrupt_for_driver.store(true, std::sync::atomic::Ordering::Relaxed);
                            context.checkpoint()?;
                            unreachable!("cancellation must interrupt the driver");
                        }
                        // Experimental polling driver: one host execution thread,
                        // no readiness library, worker pool or background I/O threads.
                        std::thread::sleep(POLL);
                        let session = session.as_ref().unwrap();
                        let mut index = 0;
                        while index < active.len() {
                            let (ticket, id, started) = active[index];
                            match session.resume(context, ticket, Resume::Value(Value::Null))? {
                                lifecycle::Event::Returned(value) => {
                                    assert_eq!(value?, Value::Int(id as i64));
                                    session
                                        .release(context, ticket)
                                        .map_err(|e| context.error(e))?;
                                    results.borrow_mut().push(started.elapsed().as_nanos());
                                    active.swap_remove(index);
                                    completed += 1;
                                }
                                lifecycle::Event::Suspended(value) => {
                                    assert_eq!(value, Value::Int(id as i64));
                                    index += 1;
                                }
                            }
                        }
                    }
                    Ok(Value::Int(completed as i64))
                },
            ),
        )
        .unwrap();
    let program =
        scr_parser::parse(&scr_lexer::lex("$completed=Bench::drive(task);").unwrap()).unwrap();
    let setup_ns = setup_started.elapsed().as_nanos();
    let started = Instant::now();
    let result = if let Some(session) = &session {
        session
            .execute(&mut owner, &program, &mut Vec::new())
            .map(|_| ())
    } else {
        owner.execute(&program, &mut Vec::new()).map(|_| ())
    };
    let elapsed_ns = started.elapsed().as_nanos();
    let failure = result.err().map(|e| e.to_string());
    if failure.is_none() {
        assert_eq!(
            owner.get_global("completed"),
            Some(&Value::Int(REQUESTS as i64))
        );
        assert_eq!(latencies.borrow().len(), REQUESTS);
        if workload == "http" {
            assert!(connections.borrow().iter().all(Option::is_none));
        }
    }
    assert_eq!(shared.admitted_count.get(), 1);
    assert_eq!(shared.state.borrow().running.unwrap().ticket.index, 0);
    assert!(
        shared
            .state
            .borrow()
            .entries
            .iter()
            .all(|e| e.cursor.is_none())
    );
    owner.collect_garbage();
    assert_eq!(owner.environments.live, 1);
    shared.restore(&mut owner);
    json!({"protocol":"native_http_experiment_v1","mode":mode,"workload":workload,
        "concurrency":concurrency,"requests":REQUESTS,"delay_ms":delay,"fault":fault,
        "elapsed_ns":elapsed_ns,"setup_ns":setup_ns,"latencies_ns":*latencies.borrow(),
        "error":failure,"suspensions":suspensions.get(),"transfers":shared.transfers.get(),
        "owned":session.as_ref().map_or(0,|s|s.owned.get()),"borrowed":session.as_ref().map_or(0,|s|s.borrowed.get()),
        "reserved_stack_bytes":if selected {concurrency * STACK_BYTES} else {0},
        "runtime_bytes":std::mem::size_of::<Runtime>(),"source":source,"poll_us":200,
        "client_execution_threads":1, "interruption_requested":interrupted.load(std::sync::atomic::Ordering::Relaxed)})
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_status_length_and_exact_body() {
        assert!(response(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nid=7\n", 7).is_ok());
        for bytes in [
            b"HTTP/1.1 500 BAD\r\nContent-Length: 5\r\n\r\nid=7\n".as_slice(),
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nid=8\n",
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nid=7",
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nContent-Length: 5\r\n\r\nid=7\n",
            b"missing headers",
        ] {
            assert!(response(bytes, 7).is_err());
        }
    }
}
