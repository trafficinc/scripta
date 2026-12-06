//! Bounded scheduling over the existing cURL driver; no script-facing cURL calls.
use super::*;
use scr_stdlib::{
    FilesystemPolicy,
    http::{DownloadDestination, HttpConfig, RetryPolicy},
};
use std::{collections::HashSet, mem::size_of, time::Instant};

/// Pass the same HTTP and filesystem policy used to register the standard library.
#[derive(Debug, Clone)]
pub struct BatchConfig {
    pub http: HttpConfig,
    pub filesystem: FilesystemPolicy,
    pub max_items: usize,
    pub max_total_bytes: usize,
}
impl Default for BatchConfig {
    fn default() -> Self {
        Self {
            http: HttpConfig::default(),
            filesystem: FilesystemPolicy::default(),
            max_items: 1024,
            max_total_bytes: 32 * 1024 * 1024,
        }
    }
}
impl BatchConfig {
    pub(super) fn prepare(mut self) -> NativeResult<Self> {
        if self.max_items > 4096
            || self.max_total_bytes > i32::MAX as usize
            || self.http.timeout < Duration::from_millis(1)
            || Instant::now().checked_add(self.http.timeout).is_none()
            || self.http.max_response_bytes > i64::MAX as u64
        {
            return Err(NativeError::type_error("invalid host HTTP batch ceilings"));
        }
        self.filesystem = self.filesystem.prepare()?;
        Ok(self)
    }
}

struct Spec {
    request: Request,
    method: String,
    binary: bool,
    retry: Option<RetryPolicy>,
}
impl Spec {
    fn new(host: &Host, config: &BatchConfig) -> Self {
        let mut request = Request::new(&host.options);
        request.return_transfer = true;
        request.capture_headers = true;
        request.strict_redirects = true;
        request.timeout = request.timeout.min(config.http.timeout);
        request.body_limit = request
            .body_limit
            .min(config.http.max_response_bytes as usize);
        request.redirects = request.redirects.min(config.http.max_redirects);
        request.follow = request.redirects > 0;
        Self {
            request,
            method: "GET".into(),
            binary: false,
            retry: None,
        }
    }
    fn apply(
        &mut self,
        key: &str,
        value: &Value,
        host: &Host,
        config: &BatchConfig,
    ) -> NativeResult<()> {
        match (key, value) {
            ("timeoutMs", Value::Int(n))
                if *n > 0 && Duration::from_millis(*n as u64) <= config.http.timeout =>
            {
                self.request
                    .set("CURLOPT_TIMEOUT_MS", value, &host.options)?
            }
            ("maxBodyBytes", Value::Int(n))
                if *n >= 0
                    && *n as u64 <= config.http.max_response_bytes
                    && *n as u64 <= host.options.max_body_bytes as u64 =>
            {
                self.request.body_limit = *n as usize
            }
            ("maxRedirects", Value::Int(n))
                if *n >= 0 && *n as u64 <= u64::from(config.http.max_redirects) =>
            {
                self.request
                    .set("CURLOPT_MAXREDIRS", value, &host.options)?;
                self.request.follow = *n > 0;
            }
            ("body", Value::String(_) | Value::Bytes(_)) => {
                self.request
                    .set("CURLOPT_POSTFIELDS", value, &host.options)?
            }
            ("responseType", Value::String(mode)) if matches!(mode.as_str(), "text" | "bytes") => {
                self.binary = mode == "bytes"
            }
            ("retry", _) => self.retry = Some(RetryPolicy::parse(value)?),
            ("headers", Value::List(values)) if values.is_empty() => self.request.headers.clear(),
            ("headers", Value::Map(headers)) => {
                let mut values = vec![];
                let mut bytes = 0usize;
                for (key, value) in headers {
                    let (MapKey::String(key), Value::String(value)) = (key, value) else {
                        return Err(NativeError::type_error(
                            "HTTP headers require string names and values",
                        ));
                    };
                    bytes = bytes.saturating_add(size_of::<String>() + key.len() + 2 + value.len());
                    if bytes > host.options.max_header_bytes {
                        return Err(limit("cURL request header limit exceeded"));
                    }
                    values.push(Value::String(format!("{key}: {value}")));
                }
                self.request
                    .set("CURLOPT_HTTPHEADER", &Value::list(values), &host.options)?;
            }
            _ => {
                return Err(NativeError::type_error(
                    "unknown HTTP batch option or invalid value/host ceiling",
                ));
            }
        }
        Ok(())
    }
    fn finish(&mut self, host: &Host) -> NativeResult<()> {
        self.request.set(
            "CURLOPT_CUSTOMREQUEST",
            &Value::String(self.method.clone()),
            &host.options,
        )?;
        self.request.nobody = self.method == "HEAD";
        if let Some(retry) = &self.retry {
            retry.validate_method(&self.method)?;
        }
        Ok(())
    }
}

struct Job {
    spec: Spec,
    destination: Option<DownloadDestination>,
    attempts: u32,
    redirects: u32,
    started: Option<Instant>,
    deadline: Option<Instant>,
    ready: Instant,
    active: Option<Rc<Easy>>,
    result: Option<Value>,
    download_body: Option<Rc<[u8]>>,
    result_charge: usize,
}

fn entries(value: &Value) -> NativeResult<Vec<(&str, &Value)>> {
    match value {
        Value::List(v) if v.is_empty() => Ok(vec![]),
        Value::Map(map) if map.len() <= 32 => map
            .iter()
            .map(|(key, value)| {
                let MapKey::String(key) = key else {
                    return Err(NativeError::type_error(
                        "HTTP batch option keys must be strings",
                    ));
                };
                Ok((key.as_str(), value))
            })
            .collect(),
        Value::Map(_) => Err(NativeError::type_error(
            "HTTP batch options exceed 32 fields",
        )),
        _ => Err(NativeError::type_error(
            "HTTP batch options and request descriptions must be maps",
        )),
    }
}
fn map(fields: Vec<(&str, Value)>) -> Value {
    Value::map(
        fields
            .into_iter()
            .map(|(key, value)| (MapKey::String(key.into()), value))
            .collect(),
    )
}
fn record(
    response: Option<Value>,
    failure: Option<&NativeError>,
    code: u32,
    status: u32,
    attempts: u32,
) -> Value {
    let error = failure.map_or(Value::Null, |error| {
        map(vec![
            ("kind", Value::String(error.kind.clone())),
            ("message", Value::String(error.message.clone())),
            ("code", Value::Int(i64::from(code))),
            ("status", Value::Int(i64::from(status))),
        ])
    });
    map(vec![
        ("ok", Value::Bool(failure.is_none())),
        ("response", response.unwrap_or(Value::Null)),
        ("error", error),
        ("attempts", Value::Int(i64::from(attempts))),
    ])
}
fn measure(value: &Value) -> usize {
    size_of::<Value>().saturating_add(match value {
        Value::String(s) => s.len(),
        Value::Bytes(b) => b.len(),
        Value::List(v) => v.iter().map(measure).sum(),
        Value::Map(v) => v
            .iter()
            .map(|(k, v)| {
                MapKey::LOGICAL_BYTES
                    + match k {
                        MapKey::String(s) => s.len(),
                        _ => 0,
                    }
                    + measure(v)
            })
            .sum(),
        Value::NativeObject(o) => o.payload_bytes(),
        _ => 0,
    })
}
fn check_size(context: &RuntimeContext<'_>, size: usize, ceiling: usize) -> NativeResult<()> {
    if size > ceiling || context.max_value_bytes.is_some_and(|n| size > n) {
        return Err(NativeError::new(
            "HttpBatchLimitError",
            "HTTP batch aggregate byte limit exceeded",
        ));
    }
    Ok(())
}
fn headers(response: &Response, context: &RuntimeContext<'_>) -> NativeResult<Value> {
    let mut fields: Vec<(MapKey, Value)> = vec![];
    for (key, value) in &response.headers {
        context.check_cancelled()?;
        if let Some((_, Value::List(values))) = fields
            .iter_mut()
            .find(|(k, _)| matches!(k, MapKey::String(k) if k.as_str() == key))
        {
            // Lists use value semantics; replace the small header value list.
            let mut items = values.iter().cloned().collect::<Vec<_>>();
            items.push(Value::String(value.clone()));
            *values = match Value::list(items) {
                Value::List(v) => v,
                _ => unreachable!(),
            };
        } else {
            fields.push((
                MapKey::String(key.clone().into()),
                Value::list(vec![Value::String(value.clone())]),
            ));
        }
    }
    Ok(Value::map(fields))
}
fn transfer_error(response: &Response) -> NativeError {
    let kind = match response.code {
        5 | 6 | 7 | 52 | 55 | 56 => "ConnectionError",
        28 => "TimeoutError",
        35 | 51 | 58 | 60 | 77 | 83 | 90 | 91 => "TlsError",
        47 => "RedirectError",
        _ => "HttpError",
    };
    NativeError::new(kind, response.message.clone())
}
fn retry_delay(job: &Job, response: &Response) -> Option<Duration> {
    let retry = job.spec.retry.as_ref()?;
    if job.attempts > retry.max {
        return None;
    }
    let retryable = if response.code != 0 {
        transfer_error(response).kind == "ConnectionError"
    } else {
        matches!(response.status, 408 | 429 | 500 | 502 | 503 | 504)
    };
    if !retryable {
        return None;
    }
    let retry_after = response
        .headers
        .iter()
        .find(|(n, _)| n == "retry-after")
        .map(|(_, v)| v.as_str());
    let delay = retry.delay_for(job.attempts - 1, retry_after)?;
    (delay < job.deadline?.saturating_duration_since(Instant::now())).then_some(delay)
}

pub(super) fn register(
    runtime: &mut Runtime,
    host: Rc<Host>,
    config: BatchConfig,
) -> NativeResult<()> {
    let config = Rc::new(config);
    for name in HTTP_FUNCTIONS {
        let host = host.clone();
        let config = config.clone();
        runtime.register(
            *name,
            NativeFunction::new(
                NativeSignature::new(vec![NativeType::List], NativeType::List).with_optional(vec![
                    NativeType::OneOf(vec![NativeType::List, NativeType::Map]),
                ]),
                move |context, args| {
                    run(
                        context,
                        &host,
                        &config,
                        args,
                        *name == "Http::downloadBatch",
                    )
                },
            ),
        )?;
    }
    Ok(())
}

fn run(
    context: &mut RuntimeContext<'_>,
    host: &Host,
    config: &BatchConfig,
    args: &[Value],
    download: bool,
) -> NativeResult {
    context.permissions.require_host_switch("http.request")?;
    context.check_cancelled()?;
    let Value::List(items) = &args[0] else {
        unreachable!()
    };
    if items.len() > config.max_items {
        return Err(NativeError::new(
            "HttpBatchLimitError",
            "HTTP batch item limit exceeded",
        ));
    }
    let mut concurrency = 8usize.min(host.options.max_handles);
    let mut fail_fast = false;
    let mut maximum = config.max_total_bytes;
    let mut defaults = vec![];
    if let Some(options) = args.get(1) {
        for (key, value) in entries(options)? {
            match (key, value) {
                ("concurrency", Value::Int(n))
                    if *n > 0 && *n as u64 <= host.options.max_handles as u64 =>
                {
                    concurrency = *n as usize
                }
                ("failFast", Value::Bool(value)) => fail_fast = *value,
                ("maxTotalBytes", Value::Int(n))
                    if *n >= 0 && *n as u64 <= config.max_total_bytes as u64 =>
                {
                    maximum = *n as usize
                }
                ("concurrency" | "failFast" | "maxTotalBytes", _) => {
                    return Err(NativeError::type_error(
                        "invalid HTTP batch scheduling option or host ceiling",
                    ));
                }
                _ => defaults.push((key, value)),
            }
        }
    }
    let mut jobs = vec![];
    let mut destinations = HashSet::new();
    let mut queued_bytes = items.len().saturating_mul(size_of::<Job>());
    let mut used = size_of::<Value>().saturating_mul(items.len() + 1);
    check_size(context, used, maximum)?;
    // Validate all options and destinations before any network or file creation.
    for item in items {
        context.check_cancelled()?;
        let mut spec = Spec::new(host, config);
        for (key, value) in &defaults {
            spec.apply(key, value, host, config)?;
        }
        let mut destination = None;
        match item {
            Value::String(_) if !download => {
                spec.request.set("CURLOPT_URL", item, &host.options)?
            }
            Value::Map(_) => {
                for (key, value) in entries(item)? {
                    match (key, value) {
                        ("url", Value::String(_)) => {
                            spec.request.set("CURLOPT_URL", value, &host.options)?
                        }
                        ("method", Value::String(method)) if !download || method == "GET" => {
                            spec.request
                                .set("CURLOPT_CUSTOMREQUEST", value, &host.options)?;
                            spec.method = spec.request.method.clone();
                        }
                        ("destination", Value::String(path)) if download => {
                            queued_bytes = queued_bytes.saturating_add(path.len());
                            check_size(context, queued_bytes, config.max_total_bytes)?;
                            let planned =
                                DownloadDestination::prepare(context, &config.filesystem, path)?;
                            #[cfg(any(windows, target_os = "macos"))]
                            let identity = planned
                                .identity()
                                .to_str()
                                .ok_or_else(|| {
                                    NativeError::new("EncodingError", "download path is not UTF-8")
                                })?
                                .to_lowercase();
                            #[cfg(not(any(windows, target_os = "macos")))]
                            let identity = planned.identity().to_owned();
                            #[cfg(any(windows, target_os = "macos"))]
                            let key_bytes = identity.len();
                            #[cfg(not(any(windows, target_os = "macos")))]
                            let key_bytes = identity.as_os_str().len();
                            queued_bytes = queued_bytes
                                .saturating_sub(path.len())
                                .saturating_add(planned.payload_bytes())
                                .saturating_add(std::mem::size_of_val(&identity))
                                .saturating_add(key_bytes);
                            check_size(context, queued_bytes, config.max_total_bytes)?;
                            if !destinations.insert(identity) {
                                return Err(NativeError::type_error(
                                    "batch download destinations conflict",
                                ));
                            }
                            destination = Some(planned);
                        }
                        ("url" | "method" | "destination", _) => {
                            return Err(NativeError::type_error(
                                "invalid HTTP batch request description",
                            ));
                        }
                        _ => spec.apply(key, value, host, config)?,
                    }
                }
            }
            _ => {
                return Err(NativeError::type_error(
                    "HTTP batch requires URL strings or request maps; downloads require maps",
                ));
            }
        }
        if spec.request.url.is_empty() || (download && destination.is_none()) {
            return Err(NativeError::type_error(
                "HTTP batch request needs a URL and downloads need a destination",
            ));
        }
        spec.finish(host)?;
        queued_bytes = queued_bytes.saturating_add(spec.request.bytes());
        check_size(context, queued_bytes, config.max_total_bytes)?;
        jobs.push(Job {
            spec,
            destination,
            attempts: 0,
            redirects: 0,
            started: None,
            deadline: None,
            ready: Instant::now(),
            active: None,
            result: None,
            download_body: None,
            result_charge: size_of::<Value>(),
        });
    }
    // Validate defaults even for an empty batch.
    let mut default_spec = Spec::new(host, config);
    for (key, value) in &defaults {
        default_spec.apply(key, value, host, config)?;
    }
    default_spec.finish(host)?;
    if jobs.is_empty() {
        return Ok(Value::list(vec![]));
    }
    concurrency = concurrency.min(host.available_handles());
    if concurrency == 0 {
        return Err(limit("cURL easy handle limit exceeded"));
    }
    let mut driver = Driver::new(&host.options)?;
    loop {
        context.check_cancelled()?;
        for job in &mut jobs {
            if !job
                .active
                .as_ref()
                .is_some_and(|easy| easy.response.borrow().done)
            {
                continue;
            }
            let easy = job
                .active
                .take()
                .ok_or_else(|| state_error("missing HTTP batch transfer"))?;
            driver.remove(&easy);
            let mut response = easy.response.borrow_mut();
            response.check_authority()?;
            job.redirects = job.redirects.saturating_add(response.redirects);
            if let Some(delay) = retry_delay(job, &response) {
                job.ready = Instant::now() + delay;
                drop(response);
                easy.close();
                continue;
            }
            let failure = if response.code != 0 {
                Some(transfer_error(&response))
            } else if download && !(200..300).contains(&response.status) {
                Some(NativeError::new(
                    "HttpStatusError",
                    "download returned a non-success HTTP status",
                ))
            } else if !download && !job.spec.binary && std::str::from_utf8(&response.body).is_err()
            {
                Some(NativeError::new(
                    "EncodingError",
                    "HTTP response body is not UTF-8",
                ))
            } else {
                None
            };
            if let Some(error) = &failure {
                if fail_fast {
                    return Err(error.clone());
                }
                let result = record(
                    None,
                    Some(error),
                    response.code,
                    response.status,
                    job.attempts,
                );
                store(context, job, result, 0, &mut used, maximum)?;
            } else {
                let headers = headers(&response, context)?;
                let preview = if download {
                    map(vec![
                        ("status", Value::Int(i64::from(response.status))),
                        ("headers", headers.clone()),
                        ("bytesWritten", Value::Int(response.body.len() as i64)),
                    ])
                } else {
                    Value::Null
                };
                let base = record(Some(preview.clone()), None, 0, 0, job.attempts);
                let additional = if download {
                    response.body.len()
                } else {
                    measure(&headers).saturating_add(response.body.len())
                };
                let mut charge = measure(&base).saturating_add(additional);
                if download {
                    let failure_preview = record(
                        None,
                        Some(&NativeError::new(
                            "AlreadyExistsError",
                            "batch download publication failed",
                        )),
                        0,
                        response.status,
                        job.attempts,
                    );
                    charge = charge.max(measure(&failure_preview).saturating_add(additional));
                }
                check_size(
                    context,
                    used.saturating_sub(job.result_charge)
                        .saturating_add(charge),
                    maximum,
                )?;
                let body = response.take_body();
                let result = if download {
                    job.download_body = Some(body);
                    base
                } else {
                    let value = scr_stdlib::http::response_value(
                        context,
                        response.status as u16,
                        headers,
                        body,
                        job.spec.binary,
                        job.started
                            .map_or(response.elapsed, |started| started.elapsed().as_secs_f64())
                            * 1000.0,
                    )?;
                    record(Some(value), None, 0, 0, job.attempts)
                };
                let extra = charge.saturating_sub(measure(&result));
                store(context, job, result, extra, &mut used, maximum)?;
            }
            drop(response);
            easy.close();
        }
        if jobs.iter().all(|job| job.result.is_some()) {
            break;
        }
        let mut active = jobs.iter().filter(|job| job.active.is_some()).count();
        for job in &mut jobs {
            if active >= concurrency {
                break;
            }
            if job.result.is_some() || job.active.is_some() || Instant::now() < job.ready {
                continue;
            }
            let started = *job.started.get_or_insert_with(Instant::now);
            let deadline = *job
                .deadline
                .get_or_insert(started + job.spec.request.timeout);
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining < Duration::from_millis(1) {
                let error = NativeError::new("TimeoutError", "HTTP total deadline exceeded");
                if fail_fast {
                    return Err(error);
                }
                let result = record(None, Some(&error), 28, 0, job.attempts);
                store(context, job, result, 0, &mut used, maximum)?;
                continue;
            }
            let mut request = job.spec.request.clone();
            request.timeout = remaining;
            request.redirects = request.redirects.saturating_sub(job.redirects);
            let easy = host.create_easy(context, request)?;
            driver.add(easy.clone(), context, &host.options)?;
            job.active = Some(easy);
            job.attempts += 1;
            active += 1;
        }
        driver.perform(context, &host.options)?;
        if jobs.iter().any(|job| {
            job.active
                .as_ref()
                .is_some_and(|easy| easy.response.borrow().done)
        }) {
            continue;
        }
        if active > 0 {
            driver.wait(context, Duration::from_millis(10))?;
        } else {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    // No destination is published until all transfers and aggregate result checks
    // succeed. Each publication is atomic; the batch is not a filesystem transaction.
    for job in &mut jobs {
        context.check_cancelled()?;
        if let Some(body) = job.download_body.take() {
            let destination = job
                .destination
                .as_ref()
                .ok_or_else(|| state_error("missing batch download destination"))?;
            if let Err(error) = destination.publish_bytes(context, &body) {
                if matches!(error.kind.as_str(), "Interrupted" | "PermissionError") {
                    return Err(error);
                }
                let error = NativeError::new(
                    if error.kind.len() <= "AlreadyExistsError".len() {
                        error.kind.as_str()
                    } else {
                        "FilesystemError"
                    },
                    "batch download publication failed",
                );
                if fail_fast {
                    return Err(error);
                }
                job.result = Some(record(None, Some(&error), 0, 0, job.attempts));
            }
        }
    }
    let results = jobs
        .into_iter()
        .map(|job| {
            job.result
                .ok_or_else(|| state_error("missing HTTP batch result"))
        })
        .collect::<NativeResult<Vec<_>>>()?;
    Ok(Value::list(results))
}

fn store(
    context: &RuntimeContext<'_>,
    job: &mut Job,
    result: Value,
    extra: usize,
    used: &mut usize,
    maximum: usize,
) -> NativeResult<()> {
    let charge = measure(&result).saturating_add(extra);
    let next = used
        .saturating_sub(job.result_charge)
        .saturating_add(charge);
    check_size(context, next, maximum)?;
    *used = next;
    job.result_charge = charge;
    job.result = Some(result);
    Ok(())
}
