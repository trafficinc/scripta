use crate::options::validate_url;
use crate::{CurlOptions, Easy, EasyObject, Request, limit, payload, state_error};
use curl::{
    easy::{Easy2, Handler, List, NetRc, WriteError},
    multi::{Easy2Handle, Multi},
};
use scr_runtime::{MapKey, NativeError, NativeResult, RuntimeContext, Value};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub(crate) struct Response {
    pub body: Vec<u8>,
    pub done: bool,
    pub code: u32,
    pub message: String,
    pub status: u32,
    url: String,
    pub elapsed: f64,
    pub headers: Vec<(String, String)>,
    pub redirects: u32,
    location: Option<String>,
    header_bytes: usize,
    fatal: Option<NativeError>,
    budget: Rc<Cell<usize>>,
    max_payload: usize,
    authority: Option<scr_stdlib::network::Lease>,
}
impl Response {
    pub fn new(budget: Rc<Cell<usize>>) -> Self {
        Self {
            body: vec![],
            done: false,
            code: 0,
            message: String::new(),
            status: 0,
            url: String::new(),
            elapsed: 0.0,
            headers: vec![],
            redirects: 0,
            location: None,
            header_bytes: 0,
            fatal: None,
            budget,
            max_payload: usize::MAX,
            authority: None,
        }
    }
    fn clear_body(&mut self) {
        self.budget
            .set(self.budget.get().saturating_sub(self.body.len()));
        self.body = Vec::new();
    }
    pub fn clear(&mut self) {
        self.clear_body();
        self.url.clear();
        self.location = None;
        self.message.clear();
        self.done = false;
        self.code = 0;
        self.status = 0;
        self.redirects = 0;
        self.elapsed = 0.0;
        self.header_bytes = 0;
        self.fatal = None;
        self.authority = None;
        self.headers.clear();
    }
    pub fn bytes(&self) -> usize {
        self.body
            .len()
            .saturating_add(self.url.len())
            .saturating_add(self.message.len())
            .saturating_add(self.location.as_ref().map_or(0, String::len))
            .saturating_add(
                self.headers
                    .iter()
                    .map(|(n, v)| 2 * std::mem::size_of::<String>() + n.len() + v.len())
                    .sum::<usize>(),
            )
    }
    pub fn take_body(&mut self) -> Rc<[u8]> {
        self.budget
            .set(self.budget.get().saturating_sub(self.body.len()));
        std::mem::take(&mut self.body).into()
    }
    pub fn check_authority(&self) -> NativeResult<()> {
        if let Some(lease) = &self.authority {
            lease.check()?;
        }
        Ok(())
    }
    pub fn info(&self, field: Option<&Value>, context: &RuntimeContext<'_>) -> NativeResult {
        let get = |key: &str| -> NativeResult {
            Ok(match key {
                "http_code" => Value::Int(i64::from(self.status)),
                "url" => {
                    payload(context, self.url.len())?;
                    Value::String(self.url.clone())
                }
                "total_time" => Value::Float(self.elapsed),
                "redirect_count" => Value::Int(i64::from(self.redirects)),
                "size_download" => Value::Int(self.body.len() as i64),
                _ => return Err(NativeError::type_error("unsupported cURL info field")),
            })
        };
        if let Some(Value::String(key)) = field {
            return get(key);
        }
        let mut fields = vec![];
        for key in [
            "http_code",
            "url",
            "total_time",
            "redirect_count",
            "size_download",
        ] {
            fields.push((key, get(key)?));
        }
        bounded_map(context, fields)
    }
}
impl Drop for Response {
    fn drop(&mut self) {
        self.clear_body();
    }
}

fn bounded_map(context: &RuntimeContext<'_>, fields: Vec<(&str, Value)>) -> NativeResult {
    let bytes = fields.iter().fold(0usize, |total, (key, value)| {
        total
            .saturating_add(MapKey::LOGICAL_BYTES)
            .saturating_add(key.len())
            .saturating_add(std::mem::size_of::<Value>())
            .saturating_add(match value {
                Value::String(s) => s.len(),
                Value::NativeObject(o) => o.payload_bytes(),
                _ => 0,
            })
    });
    payload(context, bytes)?;
    Ok(Value::map(
        fields
            .into_iter()
            .map(|(key, value)| (MapKey::String(key.into()), value))
            .collect(),
    ))
}

struct Collector {
    response: Rc<RefCell<Response>>,
    cancellation: Option<Arc<AtomicBool>>,
    max_body: usize,
    max_headers: usize,
    max_buffered: usize,
    capture_headers: bool,
    authority: scr_stdlib::network::Lease,
}
impl Collector {
    fn cancelled(&self) -> bool {
        if let Err(error) = self.authority.check() {
            self.response.borrow_mut().fatal = Some(error);
            return true;
        }
        self.cancellation
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
    }
}
impl Handler for Collector {
    fn write(&mut self, data: &[u8]) -> Result<usize, WriteError> {
        if self.cancelled() {
            return Ok(0);
        }
        let mut response = self.response.borrow_mut();
        let next = response.body.len().saturating_add(data.len());
        let total = response.budget.get().saturating_add(data.len());
        if next > self.max_body
            || total > self.max_buffered
            || response.bytes().saturating_add(data.len()) > response.max_payload
            || response.body.try_reserve(data.len()).is_err()
        {
            response.fatal = Some(limit("cURL response body or retained byte limit exceeded"));
            return Ok(0);
        }
        response.body.extend_from_slice(data);
        response.budget.set(total);
        Ok(data.len())
    }
    fn header(&mut self, data: &[u8]) -> bool {
        if self.cancelled() {
            return false;
        }
        let mut response = self.response.borrow_mut();
        response.header_bytes = response.header_bytes.saturating_add(data.len());
        if response.header_bytes > self.max_headers {
            response.fatal = Some(limit("cURL response header limit exceeded"));
            return false;
        }
        // Informational responses have their own header blocks.
        if data.starts_with(b"HTTP/") {
            response.location = None;
            response.headers.clear();
        }
        if let Some(colon) = data.iter().position(|b| *b == b':') {
            if self.capture_headers {
                let pair = std::str::from_utf8(data)
                    .ok()
                    .and_then(|line| line.split_once(':'));
                let Some((name, value)) = pair else {
                    response.fatal = Some(NativeError::new(
                        "EncodingError",
                        "HTTP response header is not ASCII text",
                    ));
                    return false;
                };
                let value = value.trim();
                if !name.bytes().all(crate::options::token) || !value.is_ascii() {
                    response.fatal = Some(NativeError::new(
                        "EncodingError",
                        "invalid HTTP response header",
                    ));
                    return false;
                }
                let add = 2 * std::mem::size_of::<String>() + name.len() + value.len();
                if response.bytes().saturating_add(add) > response.max_payload {
                    response.fatal = Some(limit("cURL response header value limit exceeded"));
                    return false;
                }
                response
                    .headers
                    .push((name.to_ascii_lowercase(), value.into()));
            }
            if data[..colon].eq_ignore_ascii_case(b"location") {
                let Ok(location) = std::str::from_utf8(&data[colon + 1..]) else {
                    response.fatal =
                        Some(NativeError::type_error("invalid cURL redirect location"));
                    return false;
                };
                let location = location.trim();
                if location.len() > 16 * 1024
                    || response.bytes().saturating_add(location.len()) > response.max_payload
                {
                    response.fatal = Some(limit("cURL redirect location byte limit exceeded"));
                    return false;
                }
                response.location = Some(location.into());
            }
        }
        true
    }
    fn progress(&mut self, _: f64, _: f64, _: f64, _: f64) -> bool {
        !self.cancelled()
    }
}

struct Entry {
    easy: Rc<Easy>,
    active: Option<Easy2Handle<Collector>>,
    request: Request,
    started: Instant,
    deadline: Instant,
    connect_deadline: Instant,
    notified: bool,
    authority: Option<scr_stdlib::network::Lease>,
}
fn resolution_code(error: &NativeError) -> Option<u32> {
    match error.kind.as_str() {
        "ConnectionError" => Some(6),
        "TimeoutError" => Some(28),
        _ => None,
    }
}
fn complete_resolution_failure(entry: &Entry, error: NativeError) {
    let mut response = entry.easy.response.borrow_mut();
    response.done = true;
    response.code = resolution_code(&error).unwrap_or(6);
    response.message = error.message;
    response.elapsed = entry.started.elapsed().as_secs_f64();
    response.authority = None;
    response.clear_body();
}
pub(crate) struct Driver {
    native: Multi,
    entries: Vec<Entry>,
}
fn transport(error: curl::Error) -> NativeError {
    // Display may include URL/server details. Use only the static libcurl description.
    NativeError::new("CurlError", error.description())
}
fn multi_error(error: curl::MultiError) -> NativeError {
    NativeError::new("CurlMultiError", error.description())
}
impl Driver {
    pub fn new(host: &CurlOptions) -> NativeResult<Self> {
        let mut native = Multi::new();
        native
            .set_max_total_connections(host.max_handles)
            .map_err(multi_error)?;
        native
            .set_max_connects(host.max_handles)
            .map_err(multi_error)?;
        Ok(Self {
            native,
            entries: vec![],
        })
    }
    pub fn bytes(&self) -> usize {
        self.entries.iter().fold(0usize, |n, e| {
            n.saturating_add(std::mem::size_of::<Value>())
                .saturating_add(e.easy.request.borrow().bytes())
                .saturating_add(e.easy.response.borrow().bytes())
        })
    }
    pub fn add(
        &mut self,
        easy: Rc<Easy>,
        context: &RuntimeContext<'_>,
        host: &CurlOptions,
    ) -> NativeResult<()> {
        if self.entries.len() >= host.max_handles {
            return Err(limit("cURL multi membership limit exceeded"));
        }
        let request = easy.request.borrow().clone();
        if request.url.is_empty() {
            return Err(NativeError::type_error("cURL URL has not been set"));
        }
        // Validate/authorize before changing a previous result.
        validate_url(&request.url)?;
        if context.permissions.require("http.request").is_err()
            && request.headers.iter().any(|header| {
                header
                    .split_once(':')
                    .is_some_and(|(name, _)| name.eq_ignore_ascii_case("host"))
            })
        {
            return Err(NativeError::new(
                "PermissionError",
                "custom Host headers require whole-network authority",
            ));
        }
        let target = scr_stdlib::network::Target::from_url(&request.url)?;
        target.check_intent(context.permissions, "http.request")?;
        let started = Instant::now();
        let deadline = started
            .checked_add(request.timeout)
            .ok_or_else(|| NativeError::type_error("cURL deadline exceeds platform range"))?;
        let connect_deadline = started
            .checked_add(request.connect_timeout)
            .ok_or_else(|| NativeError::type_error("cURL deadline exceeds platform range"))?
            .min(deadline);
        let (authority, resolution_failure) =
            match target.resolve(context, "http.request", connect_deadline) {
                Ok(peers) => (
                    Some(scr_stdlib::network::Lease::new(
                        context,
                        target,
                        peers,
                        "http.request",
                    )?),
                    None,
                ),
                Err(error) if resolution_code(&error).is_some() => (None, Some(error)),
                Err(error) => return Err(error),
            };
        {
            let mut response = easy.response.borrow_mut();
            response.clear();
            response.url = request.url.clone();
            response.max_payload = context.max_value_bytes.map_or(usize::MAX, |max| {
                max.saturating_sub(std::mem::size_of::<Value>())
                    .saturating_sub(request.bytes())
            });
            if response.bytes() > response.max_payload {
                return Err(limit("cURL value byte limit exceeded"));
            }
        }
        let mut entry = Entry {
            easy,
            request,
            active: None,
            started,
            deadline,
            connect_deadline,
            notified: false,
            authority,
        };
        if let Some(error) = resolution_failure {
            complete_resolution_failure(&entry, error);
        } else {
            self.start(&mut entry, context, host)?;
        }
        self.entries.push(entry);
        Ok(())
    }
    fn start(
        &self,
        entry: &mut Entry,
        context: &RuntimeContext<'_>,
        host: &CurlOptions,
    ) -> NativeResult<()> {
        let remaining = entry.deadline.saturating_duration_since(Instant::now());
        if remaining < Duration::from_millis(1) {
            let mut response = entry.easy.response.borrow_mut();
            response.code = 28;
            response.message = "cURL transfer deadline exceeded".into();
            response.done = true;
            return Ok(());
        }
        let authority = match &entry.authority {
            Some(authority) => authority.clone(),
            None => {
                let target = scr_stdlib::network::Target::from_url(&entry.request.url)?;
                entry.connect_deadline = Instant::now()
                    .checked_add(entry.request.connect_timeout)
                    .ok_or_else(|| NativeError::type_error("cURL deadline exceeds platform range"))?
                    .min(entry.deadline);
                let peers = match target.resolve(context, "http.request", entry.connect_deadline) {
                    Ok(peers) => peers,
                    Err(error) if resolution_code(&error).is_some() => {
                        complete_resolution_failure(entry, error);
                        return Ok(());
                    }
                    Err(error) => return Err(error),
                };
                scr_stdlib::network::Lease::new(context, target, peers, "http.request")?
            }
        };
        let remaining = entry.deadline.saturating_duration_since(Instant::now());
        let connect_remaining = entry
            .connect_deadline
            .saturating_duration_since(Instant::now())
            .min(remaining);
        if connect_remaining < Duration::from_millis(1) {
            complete_resolution_failure(
                entry,
                NativeError::new("TimeoutError", "cURL connection deadline exceeded"),
            );
            return Ok(());
        }
        authority.check()?;
        entry.authority = Some(authority.clone());
        entry.easy.response.borrow_mut().authority = Some(authority.clone());
        let normalized = validate_url(&entry.request.url)?;
        let peer = authority.peers()[0];
        let ip = if peer.is_ipv6() {
            format!("[{}]", peer.ip())
        } else {
            peer.ip().to_string()
        };
        let mut pin = List::new();
        pin.append(&format!(
            "{}:{}:{}:{}",
            normalized
                .host_str()
                .ok_or_else(|| NativeError::type_error("missing cURL host"))?,
            peer.port(),
            ip,
            peer.port()
        ))
        .map_err(transport)?;
        let mut easy = Easy2::new(Collector {
            response: entry.easy.response.clone(),
            cancellation: context.cancellation.clone(),
            max_body: entry.request.body_limit.min(host.max_body_bytes),
            max_headers: host.max_header_bytes,
            max_buffered: host.max_buffered_bytes,
            capture_headers: entry.request.capture_headers,
            authority,
        });
        easy.url(normalized.as_str()).map_err(transport)?;
        easy.connect_to(pin).map_err(transport)?;
        easy.fresh_connect(true).map_err(transport)?;
        easy.forbid_reuse(true).map_err(transport)?;
        easy.proxy("").map_err(transport)?;
        easy.netrc(NetRc::Ignored).map_err(transport)?;
        easy.signal(false).map_err(transport)?;
        easy.follow_location(false).map_err(transport)?;
        easy.ssl_verify_peer(true).map_err(transport)?;
        easy.ssl_verify_host(true).map_err(transport)?;
        easy.progress(true).map_err(transport)?;
        easy.timeout(remaining).map_err(transport)?;
        easy.connect_timeout(connect_remaining).map_err(transport)?;
        if !entry.request.body.is_empty() || entry.request.method == "POST" {
            easy.post_fields_copy(&entry.request.body)
                .map_err(transport)?;
        }
        easy.nobody(entry.request.nobody).map_err(transport)?;
        easy.custom_request(&entry.request.method)
            .map_err(transport)?;
        let mut headers = List::new();
        for header in &entry.request.headers {
            headers.append(header).map_err(transport)?;
        }
        easy.http_headers(headers).map_err(transport)?;
        entry.active = Some(self.native.add2(easy).map_err(multi_error)?);
        Ok(())
    }
    pub fn remove(&mut self, easy: &Easy) {
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| std::ptr::eq(entry.easy.as_ref(), easy))
        {
            let mut entry = self.entries.remove(index);
            // Easy2Handle's Drop detaches from the multi, including incomplete work.
            entry.active.take();
            let mut response = entry.easy.response.borrow_mut();
            if !response.done {
                response.done = true;
                response.code = 42;
                response.message = "cURL transfer removed before completion".into();
                response.clear_body();
            }
        }
    }
    pub fn perform(
        &mut self,
        context: &mut RuntimeContext<'_>,
        host: &CurlOptions,
    ) -> NativeResult<usize> {
        context.check_cancelled()?;
        for entry in &mut self.entries {
            if entry.active.is_some() && Instant::now() >= entry.deadline {
                entry.active.take();
                let mut response = entry.easy.response.borrow_mut();
                response.done = true;
                response.code = 28;
                response.message = "cURL transfer deadline exceeded".into();
                response.elapsed = entry.started.elapsed().as_secs_f64();
                response.clear_body();
            }
        }
        for entry in &self.entries {
            if entry.active.is_some() {
                if let Some(authority) = &entry.authority {
                    authority.check()?;
                }
            }
        }
        self.native.perform().map_err(multi_error)?;
        // At most one completion per attached native handle; do not grow an
        // independent completion queue across calls.
        let mut completed = vec![];
        self.native.messages(|message| {
            for (index, entry) in self.entries.iter().enumerate() {
                if let Some(active) = &entry.active {
                    if let Some(result) = message.result_for2(active) {
                        completed.push((index, result));
                        break;
                    }
                }
            }
        });
        context.check_cancelled()?;
        let mut failure = None;
        for (index, outcome) in completed {
            let active = self.entries[index]
                .active
                .take()
                .ok_or_else(|| state_error("missing active cURL transfer"))?;
            let status = active.response_code().map_err(transport)?;
            drop(self.native.remove2(active).map_err(multi_error)?);
            {
                let entry = &self.entries[index];
                let mut response = entry.easy.response.borrow_mut();
                response.status = status;
                response.elapsed = entry.started.elapsed().as_secs_f64();
                if let Some(fatal) = response.fatal.take() {
                    response.done = true;
                    response.code = 23;
                    response.message = fatal.message.clone();
                    response.clear_body();
                    failure.get_or_insert(fatal);
                    continue;
                }
            }
            // A numeric connect failure has not sent an HTTP request. Try the
            // next already authorized address under the same total deadline;
            // never ask libcurl to resolve the original hostname independently.
            if outcome.as_ref().is_err_and(|error| error.code() == 7) {
                let retry = self.entries[index]
                    .authority
                    .as_ref()
                    .filter(|lease| lease.peers().len() > 1)
                    .cloned();
                if let Some(previous) = retry {
                    let mut entry = self.entries.remove(index);
                    entry.authority = Some(scr_stdlib::network::Lease::new(
                        context,
                        previous.target().clone(),
                        previous.peers()[1..].to_vec(),
                        "http.request",
                    )?);
                    let result = self.start(&mut entry, context, host);
                    self.entries.insert(index, entry);
                    result?;
                    continue;
                }
            }
            let next = if outcome.is_ok() {
                match self.redirect(index) {
                    Ok(next) => next,
                    Err(error) => {
                        let mut response = self.entries[index].easy.response.borrow_mut();
                        response.done = true;
                        response.code = 1;
                        response.message = error.message.clone();
                        response.clear_body();
                        failure.get_or_insert(error);
                        continue;
                    }
                }
            } else {
                None
            };
            if let Some(request) = next {
                // Temporarily move the entry so native driver configuration can
                // borrow the multi without aliasing its entry vector.
                let mut entry = self.entries.remove(index);
                entry.request = request;
                entry.authority = None;
                if let Err(error) = self.start(&mut entry, context, host) {
                    let mut response = entry.easy.response.borrow_mut();
                    response.done = true;
                    response.code = 2;
                    response.message = error.message.clone();
                    response.clear_body();
                    failure.get_or_insert(error);
                }
                self.entries.insert(index, entry);
                continue;
            }
            let entry = &self.entries[index];
            let mut response = entry.easy.response.borrow_mut();
            response.done = true;
            response.location = None;
            if let Err(error) = outcome {
                response.code = error.code();
                response.message = error.description().into();
            }
            if response.code == 0 && entry.request.fail_on_error && status >= 400 {
                response.code = 22;
                response.message = "HTTP response status indicates failure".into();
            }
            if response.code != 0 {
                response.clear_body();
            }
            if let Err(error) = response.check_authority() {
                response.code = 42;
                response.message = error.message.clone();
                response.clear_body();
                failure.get_or_insert(error);
                continue;
            }
            if response.code == 0
                && !entry.easy.request.borrow().return_transfer
                && context.output.write_all(&response.body).is_err()
            {
                response.code = 23;
                response.message = "cURL output write failed".into();
                failure.get_or_insert(NativeError::new("OutputError", "cURL output write failed"));
            }
            if response.bytes() > response.max_payload {
                failure.get_or_insert(limit("cURL value byte limit exceeded"));
            }
        }
        context.check_cancelled()?;
        if let Some(error) = failure {
            return Err(error);
        }
        Ok(self.entries.iter().filter(|e| e.active.is_some()).count())
    }
    fn redirect(&mut self, index: usize) -> NativeResult<Option<Request>> {
        let entry = &self.entries[index];
        let mut response = entry.easy.response.borrow_mut();
        if !entry.request.follow || !matches!(response.status, 301 | 302 | 303 | 307 | 308) {
            return Ok(None);
        }
        let Some(location) = response.location.take() else {
            return Ok(None);
        };
        if response.redirects >= entry.request.redirects {
            response.code = 47;
            response.message = "cURL redirect limit exceeded".into();
            return Ok(None);
        }
        let current = validate_url(&entry.request.url)?;
        let next = crate::options::redirect_url(&current, &location)?;
        let mut request = entry.request.clone();
        if request.strict_redirects {
            if current.origin() != next.origin()
                && !request.body.is_empty()
                && !(matches!(response.status, 301 | 302) && request.method == "POST")
                && !(response.status == 303 && request.method != "HEAD")
            {
                return Err(NativeError::new(
                    "RedirectError",
                    "cross-origin body forwarding is not supported",
                ));
            }
            request.headers.retain(|h| {
                !h.split_once(':').is_some_and(|(name, _)| {
                    name.eq_ignore_ascii_case("authorization")
                        || name.eq_ignore_ascii_case("cookie")
                })
            });
        }
        if current.origin() != next.origin() {
            request.headers.clear();
        }
        if (response.status == 303 && request.method != "HEAD")
            || (matches!(response.status, 301 | 302) && request.method == "POST")
        {
            request.method = "GET".into();
            request.body = Rc::from([]);
            request.nobody = false;
            request.headers.retain(|h| {
                !h.split_once(':').is_some_and(|(n, _)| {
                    n.eq_ignore_ascii_case("content-type")
                        || (request.strict_redirects && n.eq_ignore_ascii_case("content-encoding"))
                })
            });
        }
        request.url = next.into();
        response.clear_body();
        response.url = request.url.clone();
        response.redirects += 1;
        if response.bytes() > response.max_payload {
            return Err(limit("cURL redirect value byte limit exceeded"));
        }
        Ok(Some(request))
    }
    pub fn wait(&self, context: &RuntimeContext<'_>, timeout: Duration) -> NativeResult<u32> {
        context.check_cancelled()?;
        if self.entries.iter().all(|e| e.active.is_none()) {
            return Ok(0);
        }
        // Bounded slices keep cancellation responsive even with no sockets.
        // Sleep the remainder if curl_multi_wait returns immediately without fds.
        let duration = timeout.min(Duration::from_millis(50));
        let duration = duration.min(
            self.native
                .get_timeout()
                .map_err(multi_error)?
                .unwrap_or(duration),
        );
        let started = Instant::now();
        let ready = self.native.wait(&mut [], duration).map_err(multi_error)?;
        if ready == 0 {
            std::thread::sleep(duration.saturating_sub(started.elapsed()));
        }
        context.check_cancelled()?;
        Ok(ready)
    }
    pub fn message(&mut self, context: &RuntimeContext<'_>) -> NativeResult {
        for entry in &mut self.entries {
            let response = entry.easy.response.borrow();
            if response.done && !entry.notified {
                let result = bounded_map(
                    context,
                    vec![
                        ("msg", Value::String("done".into())),
                        ("result", Value::Int(i64::from(response.code))),
                        (
                            "handle",
                            Value::NativeObject(Rc::new(EasyObject(entry.easy.clone()))),
                        ),
                    ],
                )?;
                entry.notified = true;
                return Ok(result);
            }
        }
        Ok(Value::Bool(false))
    }
}
impl Drop for Driver {
    fn drop(&mut self) {
        for entry in &mut self.entries {
            entry.active.take();
            *entry.easy.member.borrow_mut() = std::rc::Weak::new();
            let mut response = entry.easy.response.borrow_mut();
            if !response.done {
                response.done = true;
                response.code = 42;
                response.message = "cURL multi handle closed before completion".into();
                response.clear_body();
            }
        }
    }
}
