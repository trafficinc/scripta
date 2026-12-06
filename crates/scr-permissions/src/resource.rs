use crate::{Error, Permission, text};
use std::{
    net::IpAddr,
    path::{Component, Path, PathBuf},
};

/// An absolute adapter-resolved namespace path. Construction does not inspect the filesystem,
/// resolve symlinks, compare native identities or prove containment/case equivalence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathResource(PathBuf);
impl PathResource {
    pub fn new(path: impl AsRef<Path>) -> Result<Self, Error> {
        let path = path.as_ref();
        text(path.to_str().ok_or(Error::InvalidResource)?)?;
        if !path.is_absolute()
            || path
                .components()
                .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
        {
            return Err(Error::InvalidResource);
        }
        #[cfg(windows)]
        {
            let value = path.to_str().ok_or(Error::InvalidResource)?;
            if value.starts_with("\\\\") || value.get(2..).is_some_and(|rest| rest.contains(':')) {
                return Err(Error::Unsupported);
            }
        }
        Ok(Self(path.to_owned()))
    }
    pub fn as_path(&self) -> &Path {
        &self.0
    }
    pub(crate) fn bytes(&self) -> usize {
        self.0.as_os_str().len()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Host {
    Name(String),
    Ip(IpAddr),
}

pub(crate) fn normalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(ip) => ip.to_ipv4_mapped().map_or(IpAddr::V6(ip), IpAddr::V4),
        ip => ip,
    }
}

/// A normalized requested host and optional scope port. Unicode hostnames must first
/// pass through the host's existing URL/IDNA normalizer; this crate does not duplicate it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    host: Host,
    port: Option<u16>,
}
impl Endpoint {
    pub fn new(host: &str, port: Option<u16>) -> Result<Self, Error> {
        text(host)?;
        if port == Some(0) {
            return Err(Error::InvalidResource);
        }
        let host = if host.starts_with('[') {
            let inner = host
                .strip_prefix('[')
                .and_then(|s| s.strip_suffix(']'))
                .ok_or(Error::InvalidResource)?;
            let ip = inner
                .parse::<std::net::Ipv6Addr>()
                .map_err(|_| Error::InvalidResource)?;
            Host::Ip(normalize_ip(IpAddr::V6(ip)))
        } else if let Ok(ip) = host.parse::<IpAddr>() {
            Host::Ip(normalize_ip(ip))
        } else {
            if !host.is_ascii() {
                return Err(Error::InvalidResource);
            }
            let name = host.strip_suffix('.').unwrap_or(host);
            if name.is_empty()
                || name.len() > 253
                || name.bytes().all(|b| b.is_ascii_digit() || b == b'.')
                || name.split('.').any(|label| {
                    label.is_empty()
                        || label.len() > 63
                        || label.starts_with('-')
                        || label.ends_with('-')
                        || !label
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                })
            {
                return Err(Error::InvalidResource);
            }
            Host::Name(name.to_ascii_lowercase())
        };
        Ok(Self { host, port })
    }
    /// IPv6 must be bracketed; no URL, credentials, wildcards, CIDRs or port ranges.
    pub fn parse(value: &str) -> Result<Self, Error> {
        text(value)?;
        let (host, port) = if value.starts_with('[') {
            let end = value.find(']').ok_or(Error::InvalidResource)?;
            let suffix = &value[end + 1..];
            let port = if suffix.is_empty() {
                None
            } else {
                Some(parse_port(
                    suffix.strip_prefix(':').ok_or(Error::InvalidResource)?,
                )?)
            };
            (&value[..=end], port)
        } else if let Some((host, port)) = value.split_once(':') {
            (host, Some(parse_port(port)?))
        } else {
            (value, None)
        };
        Self::new(host, port)
    }
    pub fn port(&self) -> Option<u16> {
        self.port
    }
    pub(crate) fn covers(&self, other: &Self) -> bool {
        self.host == other.host && (self.port.is_none() || self.port == other.port)
    }
    pub(crate) fn overlaps(&self, other: &Self) -> bool {
        (self.port.is_none() || other.port.is_none() || self.port == other.port)
            && (self.host == other.host
                || matches!(
                    (&self.host, &other.host),
                    (Host::Name(_), Host::Ip(_)) | (Host::Ip(_), Host::Name(_))
                ))
    }
    pub(crate) fn matches(&self, requested: &Self, peer: IpAddr) -> bool {
        if self.port.is_some() && self.port != requested.port {
            return false;
        }
        match &self.host {
            Host::Ip(ip) => *ip == normalize_ip(peer),
            Host::Name(_) => self.host == requested.host,
        }
    }
    pub(crate) fn bytes(&self) -> usize {
        match &self.host {
            Host::Name(name) => name.len() + 2,
            Host::Ip(_) => 18,
        }
    }
}
impl std::fmt::Display for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.host {
            Host::Name(name) => f.write_str(name)?,
            Host::Ip(IpAddr::V6(ip)) => write!(f, "[{ip}]")?,
            Host::Ip(ip) => write!(f, "{ip}")?,
        }
        if let Some(port) = self.port {
            write!(f, ":{port}")?;
        }
        Ok(())
    }
}
fn parse_port(port: &str) -> Result<u16, Error> {
    if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Error::InvalidResource);
    }
    port.parse()
        .ok()
        .filter(|p| *p != 0)
        .ok_or(Error::InvalidResource)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkOperation {
    Connect,
    Bind,
    Listen,
    Accept,
    Send,
    Receive,
}

/// An opaque identity supplied by a reviewed host executable adapter. The token is
/// neither computed nor verified here and does not prove race-safe launch by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutableIdentity {
    path: PathResource,
    identity: [u8; 32],
}
impl ExecutableIdentity {
    pub fn new(path: PathResource, identity: [u8; 32]) -> Self {
        Self { path, identity }
    }
    pub fn path(&self) -> &PathResource {
        &self.path
    }
    pub(crate) fn bytes(&self) -> usize {
        self.path.bytes() + self.identity.len()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resource {
    Path(PathResource),
    Network {
        endpoint: Endpoint,
        peer: IpAddr,
        operation: NetworkOperation,
    },
    Environment(String),
    Executable(ExecutableIdentity),
    Database(String),
}
impl Resource {
    pub fn environment(name: &str) -> Result<Self, Error> {
        text(name)?;
        if name.contains('=') {
            return Err(Error::InvalidResource);
        }
        #[cfg(windows)]
        {
            // Non-ASCII Windows equivalence needs a native adapter, not ASCII folding.
            if !name.is_ascii() {
                return Err(Error::Unsupported);
            }
            Ok(Self::Environment(name.to_ascii_uppercase()))
        }
        #[cfg(not(windows))]
        Ok(Self::Environment(name.to_owned()))
    }
    pub fn database(name: &str) -> Result<Self, Error> {
        text(name)?;
        if name.len() > 64
            || !name.as_bytes()[0].is_ascii_lowercase()
            || !name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        {
            return Err(Error::InvalidResource);
        }
        Ok(Self::Database(name.to_owned()))
    }
    pub(crate) fn valid_for(&self, permission: Permission) -> Result<(), Error> {
        match (permission, self) {
            (Permission::Read | Permission::Write, Self::Path(_))
            | (Permission::Run, Self::Executable(_)) => Ok(()),
            (Permission::Net, Self::Network { endpoint, peer, .. }) => {
                let same_peer = match endpoint.host {
                    Host::Ip(ip) => ip == normalize_ip(*peer),
                    _ => true,
                };
                if endpoint.port.is_some() && same_peer {
                    Ok(())
                } else {
                    Err(Error::InvalidResource)
                }
            }
            (Permission::Env, Self::Environment(name)) => {
                text(name)?;
                if name.contains('=') {
                    return Err(Error::InvalidResource);
                }
                #[cfg(windows)]
                if !name.is_ascii() || name.bytes().any(|b| b.is_ascii_lowercase()) {
                    return Err(Error::InvalidResource);
                }
                Ok(())
            }
            (Permission::Db, Self::Database(name)) => {
                text(name)?;
                if name.len() > 64
                    || !name.as_bytes()[0].is_ascii_lowercase()
                    || !name.bytes().all(|b| {
                        b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_'
                    })
                {
                    Err(Error::InvalidResource)
                } else {
                    Ok(())
                }
            }
            _ => Err(Error::InvalidResource),
        }
    }
    pub(crate) fn bytes(&self) -> usize {
        match self {
            Self::Path(path) => path.bytes(),
            Self::Network { endpoint, .. } => endpoint.bytes() + 16,
            Self::Environment(name) | Self::Database(name) => name.len(),
            Self::Executable(identity) => identity.bytes(),
        }
    }
}

/// Category-only inspection requires full category authority, including no exclusions.
#[derive(Debug, Clone, Copy)]
pub struct Operation<'a> {
    pub(crate) permission: Permission,
    pub(crate) resource: Option<&'a Resource>,
}
impl<'a> Operation<'a> {
    pub fn category(permission: Permission) -> Self {
        Self {
            permission,
            resource: None,
        }
    }
    pub fn resource(permission: Permission, resource: &'a Resource) -> Result<Self, Error> {
        resource.valid_for(permission)?;
        Ok(Self {
            permission,
            resource: Some(resource),
        })
    }
    pub fn permission(self) -> Permission {
        self.permission
    }
}
