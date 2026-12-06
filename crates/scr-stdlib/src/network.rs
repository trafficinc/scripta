//! Requested-name admission and pinned numeric peers, shared by native transports.
use scr_runtime::{
    NativeError, NativeResult, PermissionConfig, RuntimeContext,
    permissions::{Endpoint, NetworkOperation, Resource},
};
use std::{
    io::{self, Read},
    net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

#[derive(Debug, Clone)]
pub struct Target {
    pub endpoint: Endpoint,
    host: String,
    pub port: u16,
    literal: Option<IpAddr>,
}
impl Target {
    pub fn new(host: &str, port: u16) -> NativeResult<Self> {
        let host = match host.parse::<IpAddr>() {
            Ok(IpAddr::V4(ip)) => url::Host::Ipv4(ip),
            Ok(IpAddr::V6(ip)) => url::Host::Ipv6(ip),
            Err(_) => url::Host::parse(host)
                .map_err(|_| NativeError::type_error("invalid network hostname or address"))?,
        };
        let literal = match &host {
            url::Host::Ipv4(ip) => Some(IpAddr::V4(*ip)),
            url::Host::Ipv6(ip) => Some(IpAddr::V6(*ip)),
            _ => None,
        };
        let name = host.to_string();
        Ok(Self {
            endpoint: Endpoint::new(&name, Some(port))?,
            host: literal.map_or(name, |ip| ip.to_string()),
            port,
            literal,
        })
    }
    pub fn hostname(&self) -> &str {
        &self.host
    }
    pub fn from_url(value: &str) -> NativeResult<Self> {
        let url =
            url::Url::parse(value).map_err(|_| NativeError::type_error("invalid network URL"))?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(NativeError::type_error(
                "expected HTTP/HTTPS without credentials",
            ));
        }
        Self::new(
            url.host_str()
                .ok_or_else(|| NativeError::type_error("network URL has no host"))?,
            url.port_or_known_default()
                .ok_or_else(|| NativeError::type_error("network URL has no port"))?,
        )
    }
    /// Only a named/literal target grant admits DNS. IP-only grants for a different
    /// requested name do not silently authorize resolving arbitrary hostnames.
    pub fn check_intent(
        &self,
        permissions: &PermissionConfig,
        capability: &str,
    ) -> NativeResult<()> {
        let peer = self.literal.unwrap_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        self.check(
            permissions,
            capability,
            SocketAddr::new(peer, self.port),
            NetworkOperation::Connect,
        )
    }
    pub fn check(
        &self,
        permissions: &PermissionConfig,
        capability: &str,
        peer: SocketAddr,
        operation: NetworkOperation,
    ) -> NativeResult<()> {
        if peer.port() != self.port {
            return Err(NativeError::new(
                "PermissionError",
                "network peer port differs from target",
            ));
        }
        permissions.require_resource(
            capability,
            &Resource::Network {
                endpoint: self.endpoint.clone(),
                peer: peer.ip(),
                operation,
            },
        )
    }
    pub fn resolve(
        &self,
        context: &RuntimeContext<'_>,
        capability: &str,
        deadline: Instant,
    ) -> NativeResult<Vec<SocketAddr>> {
        resolve(
            self,
            context.permissions,
            context.cancellation.as_deref(),
            capability,
            deadline,
        )
    }
}
// A timed-out libc resolver cannot be killed safely. Retain its permit until
// it actually finishes, so repeated timeouts cannot grow unlimited workers.
static DNS_WORKERS: AtomicUsize = AtomicUsize::new(0);
#[derive(Debug)]
struct DnsPermit(&'static AtomicUsize);
impl DnsPermit {
    fn acquire(counter: &'static AtomicUsize) -> NativeResult<Self> {
        let mut live = counter.load(Ordering::Acquire);
        loop {
            if live >= 8 {
                return Err(NativeError::new(
                    "ResourceLimitError",
                    "network resolver worker limit exceeded",
                ));
            }
            match counter.compare_exchange_weak(live, live + 1, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return Ok(Self(counter)),
                Err(current) => live = current,
            }
        }
    }
}
impl Drop for DnsPermit {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}
fn resolve(
    target: &Target,
    permissions: &PermissionConfig,
    cancellation: Option<&AtomicBool>,
    capability: &str,
    deadline: Instant,
) -> NativeResult<Vec<SocketAddr>> {
    let checkpoint = || {
        if cancellation.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return Err(NativeError::new("Interrupted", "execution interrupted"));
        }
        target.check_intent(permissions, capability)?;
        if Instant::now() >= deadline {
            return Err(NativeError::new(
                "TimeoutError",
                "network name resolution deadline exceeded",
            ));
        }
        Ok(())
    };
    checkpoint()?;
    let resolved = if let Some(ip) = target.literal {
        vec![SocketAddr::new(ip, target.port)]
    } else {
        let permit = DnsPermit::acquire(&DNS_WORKERS)?;
        let host = target.host.clone();
        let port = target.port;
        let (sender, receiver) = std::sync::mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("scripta-dns".into())
            .spawn(move || {
                let _permit = permit;
                let peers = (host.as_str(), port)
                    .to_socket_addrs()
                    .map(|peers| peers.take(17).collect::<Vec<_>>());
                let _ = sender.send(peers);
            })
            .map_err(|_| NativeError::new("ConnectionError", "cannot start network resolver"))?;
        loop {
            checkpoint()?;
            match receiver.recv_timeout(
                deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(10)),
            ) {
                Ok(result) => {
                    checkpoint()?;
                    break result.map_err(|_| {
                        NativeError::new("ConnectionError", "network name resolution failed")
                    })?;
                }
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(NativeError::new(
                        "ConnectionError",
                        "network resolver disconnected",
                    ));
                }
            }
        }
    };
    checkpoint()?;
    if resolved.len() > 16 {
        return Err(NativeError::new(
            "ResourceLimitError",
            "too many resolved network peers",
        ));
    }
    let mut approved = Vec::new();
    for peer in resolved {
        if target
            .check(permissions, capability, peer, NetworkOperation::Connect)
            .is_ok()
            && !approved.contains(&peer)
        {
            approved.push(peer);
        }
    }
    if approved.is_empty() {
        return Err(NativeError::new(
            "PermissionError",
            "no authorized network peer",
        ));
    }
    Ok(approved)
}

#[derive(Debug, Clone)]
pub struct Lease {
    target: Target,
    peers: Vec<SocketAddr>,
    permissions: PermissionConfig,
    capability: &'static str,
    cancellation: Option<Arc<AtomicBool>>,
}
impl Lease {
    pub fn new(
        context: &RuntimeContext<'_>,
        target: Target,
        peers: Vec<SocketAddr>,
        capability: &'static str,
    ) -> NativeResult<Self> {
        if peers.is_empty() || peers.len() > 16 {
            return Err(NativeError::type_error("invalid network peer set"));
        }
        let result = Self {
            target,
            peers,
            permissions: context.permissions.clone(),
            capability,
            cancellation: context.cancellation.clone(),
        };
        result.check()?;
        Ok(result)
    }
    pub fn target(&self) -> &Target {
        &self.target
    }
    pub fn peers(&self) -> &[SocketAddr] {
        &self.peers
    }
    pub fn check_capability(&self, capability: &str) -> NativeResult<()> {
        for peer in &self.peers {
            self.target.check(
                &self.permissions,
                capability,
                *peer,
                NetworkOperation::Connect,
            )?;
        }
        Ok(())
    }
    pub fn check(&self) -> NativeResult<()> {
        if self.peers.is_empty() || self.peers.len() > 16 {
            return Err(NativeError::new(
                "PermissionError",
                "invalid network peer set",
            ));
        }
        if self
            .cancellation
            .as_ref()
            .is_some_and(|c| c.load(Ordering::Relaxed))
        {
            return Err(NativeError::new("Interrupted", "execution interrupted"));
        }
        // Checking every approved candidate is conservative when a backend does
        // not expose its selected peer; every possible dial address must remain allowed.
        for peer in &self.peers {
            self.target.check(
                &self.permissions,
                self.capability,
                *peer,
                NetworkOperation::Connect,
            )?;
        }
        Ok(())
    }
}
fn into_io(error: NativeError) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, error)
}
#[derive(Debug, Clone, Default)]
pub(crate) struct HttpAuthority(Arc<Mutex<Vec<Lease>>>);
impl HttpAuthority {
    fn add(&self, lease: Lease) -> NativeResult<()> {
        let mut leases = self
            .0
            .lock()
            .map_err(|_| NativeError::new("PermissionError", "network authority unavailable"))?;
        if leases.len() >= 64 {
            return Err(NativeError::new(
                "ResourceLimitError",
                "network connection limit exceeded",
            ));
        }
        leases.push(lease);
        Ok(())
    }
    pub fn check(&self) -> NativeResult<()> {
        let leases = self
            .0
            .lock()
            .map_err(|_| NativeError::new("PermissionError", "network authority unavailable"))?;
        for lease in leases.iter() {
            lease.check()?;
        }
        Ok(())
    }
}
use ureq::unversioned::{
    resolver::{ResolvedSocketAddrs, Resolver},
    transport::{Buffers, ConnectionDetails, Connector, DefaultConnector, NextTimeout, Transport},
};
#[derive(Debug, Clone)]
struct HttpAdapter {
    authority: HttpAuthority,
    permissions: PermissionConfig,
    cancellation: Option<Arc<AtomicBool>>,
}
fn transport_error(error: NativeError) -> ureq::Error {
    ureq::Error::Io(into_io(error))
}
impl Resolver for HttpAdapter {
    fn resolve(
        &self,
        uri: &ureq::http::Uri,
        _config: &ureq::config::Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let target = Target::from_url(&uri.to_string()).map_err(transport_error)?;
        let budget = if timeout.after.is_not_happening() {
            Duration::from_secs(30)
        } else {
            *timeout.after
        };
        let deadline = Instant::now()
            .checked_add(budget)
            .ok_or_else(|| transport_error(NativeError::type_error("invalid DNS deadline")))?;
        let resolved = resolve(
            &target,
            &self.permissions,
            self.cancellation.as_deref(),
            "http.request",
            deadline,
        )
        .map_err(transport_error)?;
        let mut approved = self.empty();
        for peer in resolved {
            approved.push(peer);
        }
        Ok(approved)
    }
}
impl Connector for HttpAdapter {
    type Out = Box<dyn Transport>;
    fn connect(
        &self,
        details: &ConnectionDetails,
        chained: Option<()>,
    ) -> Result<Option<Self::Out>, ureq::Error> {
        let target = Target::from_url(&details.uri.to_string()).map_err(transport_error)?;
        let lease = Lease {
            target,
            peers: details.addrs.iter().copied().collect(),
            permissions: self.permissions.clone(),
            capability: "http.request",
            cancellation: self.cancellation.clone(),
        };
        lease.check().map_err(transport_error)?;
        let transport = DefaultConnector::default().connect(details, chained)?;
        if let Some(transport) = transport {
            self.authority.add(lease.clone()).map_err(transport_error)?;
            Ok(Some(Box::new(CheckedTransport {
                inner: transport,
                lease,
            })))
        } else {
            Ok(None)
        }
    }
}
#[derive(Debug)]
struct CheckedTransport {
    inner: Box<dyn Transport>,
    lease: Lease,
}
impl Transport for CheckedTransport {
    fn buffers(&mut self) -> &mut dyn Buffers {
        self.inner.buffers()
    }
    fn transmit_output(&mut self, n: usize, t: NextTimeout) -> Result<(), ureq::Error> {
        self.lease.check().map_err(transport_error)?;
        self.inner.transmit_output(n, t)
    }
    fn await_input(&mut self, t: NextTimeout) -> Result<bool, ureq::Error> {
        self.lease.check().map_err(transport_error)?;
        self.inner.await_input(t)
    }
    fn maybe_await_input(&mut self, t: NextTimeout) -> Result<bool, ureq::Error> {
        self.lease.check().map_err(transport_error)?;
        self.inner.maybe_await_input(t)
    }
    fn is_open(&mut self) -> bool {
        self.lease.check().is_ok() && self.inner.is_open()
    }
    fn is_tls(&self) -> bool {
        self.inner.is_tls()
    }
}
pub(crate) fn http_agent(
    config: ureq::config::Config,
    context: &RuntimeContext<'_>,
) -> (ureq::Agent, HttpAuthority) {
    let authority = HttpAuthority::default();
    let adapter = HttpAdapter {
        authority: authority.clone(),
        permissions: context.permissions.clone(),
        cancellation: context.cancellation.clone(),
    };
    (
        ureq::Agent::with_parts(config, adapter.clone(), adapter),
        authority,
    )
}
pub(crate) fn protect(
    mut response: ureq::http::Response<ureq::Body>,
    authority: HttpAuthority,
) -> NativeResult<ureq::http::Response<ureq::Body>> {
    authority.check()?;
    response.extensions_mut().insert(authority);
    Ok(response)
}
pub(crate) fn response_guard(response: &ureq::http::Response<ureq::Body>) -> Option<HttpAuthority> {
    response.extensions().get::<HttpAuthority>().cloned()
}
pub(crate) struct CheckedReader<R> {
    reader: R,
    guard: Option<HttpAuthority>,
}
pub(crate) fn reader<R: Read>(reader: R, guard: Option<HttpAuthority>) -> CheckedReader<R> {
    CheckedReader { reader, guard }
}
impl<R: Read> Read for CheckedReader<R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if let Some(guard) = &self.guard {
            guard.check().map_err(into_io)?;
        }
        let count = self.reader.read(bytes)?;
        if let Some(guard) = &self.guard {
            guard.check().map_err(into_io)?;
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn resolver_slots_reject_plus_one_and_recover_when_native_work_finishes() {
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let mut permits: Vec<_> = (0..8)
            .map(|_| DnsPermit::acquire(&COUNT).unwrap())
            .collect();
        assert_eq!(
            DnsPermit::acquire(&COUNT).unwrap_err().kind,
            "ResourceLimitError"
        );
        drop(permits.pop());
        permits.push(DnsPermit::acquire(&COUNT).unwrap());
        drop(permits);
        assert_eq!(COUNT.load(Ordering::Acquire), 0);
    }
    #[test]
    fn resolution_checks_deadline_and_cancellation_before_native_work() {
        let target = Target::new("localhost", 443).unwrap();
        let permissions = PermissionConfig::default();
        let error =
            resolve(&target, &permissions, None, "http.request", Instant::now()).unwrap_err();
        assert_eq!(error.kind, "TimeoutError");
        let cancelled = AtomicBool::new(true);
        let error = resolve(
            &target,
            &permissions,
            Some(&cancelled),
            "http.request",
            Instant::now() + Duration::from_secs(1),
        )
        .unwrap_err();
        assert_eq!(error.kind, "Interrupted");
    }
    #[test]
    fn numeric_ipv6_and_idna_names_keep_original_endpoint_identity() {
        assert_eq!(Target::new("::1", 443).unwrap().hostname(), "::1");
        assert_eq!(
            Target::from_url("https://[::1]/").unwrap().hostname(),
            "::1"
        );
        assert_eq!(
            Target::new("bücher.example", 443).unwrap().hostname(),
            "xn--bcher-kva.example"
        );
        assert!(Target::new("localhost", 0).is_err());
    }
}
