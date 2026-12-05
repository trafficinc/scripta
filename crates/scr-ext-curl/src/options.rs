use scr_runtime::{NativeError, NativeResult, Value};
use std::{
    rc::Rc,
    time::{Duration, Instant},
};
use url::Url;

pub const OPTION_NAMES: &[&str] = &[
    "CURLOPT_URL",
    "CURLOPT_RETURNTRANSFER",
    "CURLOPT_TIMEOUT",
    "CURLOPT_TIMEOUT_MS",
    "CURLOPT_CONNECTTIMEOUT",
    "CURLOPT_CONNECTTIMEOUT_MS",
    "CURLOPT_FOLLOWLOCATION",
    "CURLOPT_MAXREDIRS",
    "CURLOPT_FAILONERROR",
    "CURLOPT_HTTPHEADER",
    "CURLOPT_POST",
    "CURLOPT_POSTFIELDS",
    "CURLOPT_CUSTOMREQUEST",
    "CURLOPT_NOBODY",
    "CURLOPT_HTTPGET",
    "CURLOPT_SSL_VERIFYPEER",
    "CURLOPT_SSL_VERIFYHOST",
];

/// Per-runtime resource ceilings. These bound logical data, not libcurl's heap.
#[derive(Debug, Clone)]
pub struct CurlOptions {
    pub timeout: Duration,
    pub max_handles: usize,
    pub max_multi_handles: usize,
    pub max_body_bytes: usize,
    pub max_header_bytes: usize,
    pub max_request_bytes: usize,
    pub max_buffered_bytes: usize,
    pub max_redirects: u32,
}
impl Default for CurlOptions {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(30),
            max_handles: 64,
            max_multi_handles: 16,
            max_body_bytes: 8 * 1024 * 1024,
            max_header_bytes: 64 * 1024,
            max_request_bytes: 8 * 1024 * 1024,
            max_buffered_bytes: 32 * 1024 * 1024,
            max_redirects: 5,
        }
    }
}
impl CurlOptions {
    pub(crate) fn validate(&self) -> NativeResult<()> {
        if self.timeout < Duration::from_millis(1)
            || self.timeout.as_millis() > i32::MAX as u128
            || Instant::now().checked_add(self.timeout).is_none()
            || self.max_handles == 0
            || self.max_handles > 4096
            || self.max_multi_handles == 0
            || self.max_multi_handles > 256
            || self.max_redirects > 100
            || [
                self.max_body_bytes,
                self.max_request_bytes,
                self.max_buffered_bytes,
                self.max_header_bytes,
            ]
            .iter()
            .any(|n| *n > i32::MAX as usize)
        {
            return Err(NativeError::type_error(
                "invalid host cURL resource ceilings",
            ));
        }
        Ok(())
    }
}

#[derive(Clone)]
pub(crate) struct Request {
    pub url: String,
    pub return_transfer: bool,
    pub timeout: Duration,
    pub connect_timeout: Duration,
    pub follow: bool,
    pub redirects: u32,
    pub fail_on_error: bool,
    pub headers: Vec<String>,
    pub method: String,
    pub body: Rc<[u8]>,
    pub nobody: bool,
    pub capture_headers: bool,
    pub strict_redirects: bool,
    pub body_limit: usize,
}
impl Request {
    pub fn empty() -> Self {
        Self {
            url: String::new(),
            return_transfer: false,
            timeout: Duration::ZERO,
            connect_timeout: Duration::ZERO,
            follow: false,
            redirects: 0,
            fail_on_error: false,
            headers: vec![],
            method: String::new(),
            body: Rc::from([]),
            nobody: false,
            capture_headers: false,
            strict_redirects: false,
            body_limit: 0,
        }
    }
    pub fn new(host: &CurlOptions) -> Self {
        Self {
            timeout: host.timeout,
            connect_timeout: host.timeout,
            redirects: host.max_redirects,
            method: "GET".into(),
            body_limit: host.max_body_bytes,
            ..Self::empty()
        }
    }
    pub fn bytes(&self) -> usize {
        self.url
            .len()
            .saturating_add(self.body.len())
            .saturating_add(self.method.len())
            .saturating_add(
                self.headers
                    .iter()
                    .map(|h| h.len() + std::mem::size_of::<String>())
                    .sum::<usize>(),
            )
    }
    pub fn set(&mut self, key: &str, value: &Value, host: &CurlOptions) -> NativeResult<()> {
        match (key, value) {
            ("CURLOPT_URL", Value::String(url)) => self.url = validate_url(url)?.into(),
            ("CURLOPT_RETURNTRANSFER", Value::Bool(b)) => self.return_transfer = *b,
            ("CURLOPT_FOLLOWLOCATION", Value::Bool(b)) => self.follow = *b,
            ("CURLOPT_FAILONERROR", Value::Bool(b)) => self.fail_on_error = *b,
            ("CURLOPT_POST", Value::Bool(b)) => {
                self.method = if *b { "POST" } else { "GET" }.into();
                self.nobody = false;
            }
            ("CURLOPT_HTTPGET", Value::Bool(true)) => {
                self.method = "GET".into();
                self.body = Rc::from([]);
                self.nobody = false;
            }
            ("CURLOPT_HTTPGET", Value::Bool(false)) => {}
            ("CURLOPT_NOBODY", Value::Bool(b)) => {
                self.nobody = *b;
                if *b {
                    self.method = "HEAD".into();
                } else if self.method == "HEAD" {
                    self.method = "GET".into();
                }
            }
            ("CURLOPT_CUSTOMREQUEST", Value::String(method)) => {
                if method.is_empty()
                    || method.len() > 64
                    || !method.bytes().all(token)
                    || method.eq_ignore_ascii_case("CONNECT")
                {
                    return Err(NativeError::type_error(
                        "invalid cURL HTTP method or unsupported CONNECT tunnel",
                    ));
                }
                self.method = method.clone();
            }
            ("CURLOPT_POSTFIELDS", Value::String(body)) if body.len() <= host.max_request_bytes => {
                self.body = Rc::from(body.as_bytes());
                self.method = "POST".into();
                self.nobody = false;
            }
            ("CURLOPT_POSTFIELDS", Value::Bytes(body)) if body.len() <= host.max_request_bytes => {
                self.body = body.clone();
                self.method = "POST".into();
                self.nobody = false;
            }
            ("CURLOPT_HTTPHEADER", Value::List(headers)) if headers.len() <= 256 => {
                let mut total = 0usize;
                let mut output = Vec::new();
                for header in headers.iter() {
                    let Value::String(header) = header else {
                        return Err(NativeError::type_error("cURL headers require strings"));
                    };
                    total = total
                        .saturating_add(header.len())
                        .saturating_add(std::mem::size_of::<String>());
                    if total > host.max_header_bytes {
                        return Err(super::limit("cURL request header limit exceeded"));
                    }
                    let Some((name, value)) = header.split_once(':') else {
                        return Err(NativeError::type_error("cURL headers require Name: value"));
                    };
                    if name.is_empty()
                        || !name.bytes().all(token)
                        || value.bytes().any(|b| b == 0x7f || (b < 0x20 && b != b'\t'))
                        || [
                            "host",
                            "content-length",
                            "transfer-encoding",
                            "connection",
                            "proxy-authorization",
                            "proxy-connection",
                            "upgrade",
                        ]
                        .iter()
                        .any(|n| name.eq_ignore_ascii_case(n))
                    {
                        return Err(NativeError::type_error(
                            "invalid or transport-managed cURL header",
                        ));
                    }
                    output.push(header.clone());
                }
                self.headers = output;
            }
            ("CURLOPT_MAXREDIRS", Value::Int(n))
                if *n >= 0 && *n as u64 <= u64::from(host.max_redirects) =>
            {
                self.redirects = *n as u32
            }
            ("CURLOPT_SSL_VERIFYPEER", Value::Bool(true))
            | ("CURLOPT_SSL_VERIFYHOST", Value::Int(2)) => {}
            ("CURLOPT_SSL_VERIFYPEER" | "CURLOPT_SSL_VERIFYHOST", _) => {
                return Err(NativeError::new(
                    "PermissionError",
                    "cURL TLS verification cannot be disabled",
                ));
            }
            (
                "CURLOPT_TIMEOUT"
                | "CURLOPT_TIMEOUT_MS"
                | "CURLOPT_CONNECTTIMEOUT"
                | "CURLOPT_CONNECTTIMEOUT_MS",
                Value::Int(n),
            ) if *n >= 0 => {
                let duration = if *n == 0 {
                    host.timeout
                } else if key.ends_with("_MS") {
                    Duration::from_millis(*n as u64)
                } else {
                    Duration::from_secs(*n as u64)
                };
                if duration > host.timeout {
                    return Err(NativeError::type_error("cURL timeout exceeds host ceiling"));
                }
                if key.starts_with("CURLOPT_CONNECT") {
                    self.connect_timeout = duration;
                } else {
                    self.timeout = duration;
                }
            }
            _ => {
                return Err(NativeError::type_error(
                    "unsupported cURL option, invalid type/value, or host ceiling exceeded",
                ));
            }
        }
        if self.bytes() > host.max_request_bytes {
            return Err(super::limit("cURL request byte limit exceeded"));
        }
        Ok(())
    }
}
pub(crate) fn token(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
}
pub(crate) fn validate_url(text: &str) -> NativeResult<Url> {
    if text.len() > 16 * 1024 || text.bytes().any(|b| b <= 0x20 || b == 0x7f || b == b'\\') {
        return Err(NativeError::type_error("invalid or oversized cURL URL"));
    }
    let mut url = Url::parse(text).map_err(|_| NativeError::type_error("invalid cURL URL"))?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || text.split_once("://").is_some_and(|(_, rest)| {
            rest.split(['/', '?', '#'])
                .next()
                .is_some_and(|authority| authority.contains('@'))
        })
    {
        return Err(NativeError::type_error(
            "cURL requires absolute HTTP/HTTPS URLs without credentials",
        ));
    }
    url.set_fragment(None);
    if url.as_str().len() > 16 * 1024 {
        return Err(NativeError::type_error("oversized normalized cURL URL"));
    }
    Ok(url)
}

pub(crate) fn redirect_url(current: &Url, location: &str) -> NativeResult<Url> {
    if location.len() > 16 * 1024
        || location
            .bytes()
            .any(|b| b <= 0x20 || b == 0x7f || b == b'\\')
    {
        return Err(NativeError::type_error("invalid cURL redirect URL"));
    }
    let next = current
        .join(location)
        .map_err(|_| NativeError::type_error("invalid cURL redirect URL"))?;
    let next = validate_url(next.as_str())?;
    if current.scheme() == "https" && next.scheme() != "https" {
        return Err(NativeError::new(
            "PermissionError",
            "cURL HTTPS downgrade denied",
        ));
    }
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn redirects_revalidate_protocol_credentials_controls_and_https_downgrades() {
        let current = validate_url("https://example.invalid/a").unwrap();
        assert_eq!(
            redirect_url(&current, "/b").unwrap().as_str(),
            "https://example.invalid/b"
        );
        assert_eq!(
            redirect_url(&current, "http://example.invalid/b")
                .unwrap_err()
                .kind,
            "PermissionError"
        );
        for location in [
            "file:///etc/passwd",
            "ftp://example.invalid/a",
            "http://user:secret@example.invalid",
            "/a\nb",
            "/a\\b",
        ] {
            let error = redirect_url(&current, location).unwrap_err();
            assert!(!error.to_string().contains("secret"));
        }
    }
}
