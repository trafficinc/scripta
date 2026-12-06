use scr_runtime::{
    NativeError, NativeResult,
    permissions::{Endpoint, PathResource, Permission, Resource, Rule, Scope},
};
use serde::{Deserialize, Serialize};
use std::{
    io::{self, Read, Write},
    net::{SocketAddr, TcpStream},
};
pub(super) const MAX: usize = 8 * 1024 * 1024;
pub(super) fn invalid() -> io::Error {
    io::Error::other("invalid permission control protocol")
}
pub(super) fn native() -> NativeError {
    NativeError::new("PermissionError", "permission control unavailable")
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Bootstrap {
    pub version: u8,
    pub audit: bool,
    pub address: SocketAddr,
    pub token: [u8; 32],
    pub execution: [u8; 16],
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RuleData {
    category: String,
    scope: String,
    resource: Option<String>,
}
impl RuleData {
    pub fn new(rule: &Rule) -> NativeResult<Self> {
        let (scope, resource) = match rule.scope() {
            Scope::All => ("all", None),
            Scope::Tree(p) => (
                "tree",
                Some(p.as_path().to_str().ok_or_else(native)?.to_owned()),
            ),
            Scope::Endpoint(e) => ("endpoint", Some(e.to_string())),
            Scope::Exact(Resource::Path(p)) => (
                "path",
                Some(p.as_path().to_str().ok_or_else(native)?.to_owned()),
            ),
            Scope::Exact(Resource::Environment(n)) => ("env", Some(n.clone())),
            Scope::Exact(Resource::Database(n)) => ("db", Some(n.clone())),
            _ => return Err(native()),
        };
        Ok(Self {
            category: rule.permission().to_string(),
            scope: scope.into(),
            resource,
        })
    }
    pub fn rule(&self) -> NativeResult<Rule> {
        let p: Permission = self.category.parse()?;
        let value = self.resource.as_deref();
        if value.is_some_and(|s| s.len() > 16 * 1024) {
            return Err(native());
        }
        let scope = match (self.scope.as_str(), value) {
            ("all", None) => Scope::All,
            ("tree", Some(s)) => Scope::Tree(PathResource::new(s)?),
            ("path", Some(s)) => Scope::Exact(Resource::Path(PathResource::new(s)?)),
            ("endpoint", Some(s)) => Scope::Endpoint(Endpoint::parse(s)?),
            ("env", Some(s)) => Scope::Exact(Resource::environment(s)?),
            ("db", Some(s)) => Scope::Exact(Resource::database(s)?),
            _ => return Err(native()),
        };
        Rule::new(p, scope).map_err(Into::into)
    }
}
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Root {
    pub path: String,
    pub device: u64,
    pub inode: u64,
}
impl Root {
    pub fn identity(&self) -> NativeResult<scr_runtime::FilesystemRootIdentity> {
        let path = PathResource::new(&self.path)?;
        Ok(scr_runtime::FilesystemRootIdentity {
            path: path.as_path().to_owned(),
            device: self.device,
            inode: self.inode,
        })
    }
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
pub(super) enum ToParent {
    Audit {
        sequence: u64,
        record: super::super::audit::Record,
    },
    Hello {
        execution: [u8; 16],
        token: [u8; 32],
    },
    Reduce {
        sequence: u64,
        #[serde(deserialize_with = "read_rules")]
        revoked: Vec<RuleData>,
    },
    Ask {
        sequence: u64,
        rule: RuleData,
    },
}
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", deny_unknown_fields)]
pub(super) enum ToChild {
    AuditAck {
        execution: [u8; 16],
        sequence: u64,
    },
    Update {
        execution: [u8; 16],
        revision: u64,
        #[serde(deserialize_with = "read_rules")]
        revoked: Vec<RuleData>,
    },
    Answer {
        execution: [u8; 16],
        revision: u64,
        sequence: u64,
        allowed: bool,
        category: bool,
        #[serde(deserialize_with = "read_roots")]
        roots: Vec<Root>,
    },
}
fn entries<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
    limit: usize,
) -> Result<Vec<T>, D::Error> {
    struct BoundedEntries<T>(usize, std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for BoundedEntries<T> {
        type Value = Vec<T>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("bounded permission control entries")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Self::Value, A::Error> {
            let mut values = Vec::new();
            while let Some(value) = seq.next_element()? {
                if values.len() >= self.0 {
                    return Err(serde::de::Error::custom("permission control entry limit"));
                }
                values.push(value);
            }
            Ok(values)
        }
    }
    d.deserialize_seq(BoundedEntries(limit, std::marker::PhantomData))
}
fn read_rules<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<RuleData>, D::Error> {
    entries(d, 1024)
}
fn read_roots<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<Root>, D::Error> {
    entries(d, 1)
}
struct Bounded(Vec<u8>);
impl Write for Bounded {
    fn write(&mut self, s: &[u8]) -> io::Result<usize> {
        if self.0.len().saturating_add(s.len()) > MAX {
            return Err(invalid());
        }
        self.0.extend_from_slice(s);
        Ok(s.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
pub(super) fn encode(value: &impl Serialize) -> io::Result<Vec<u8>> {
    let mut out = Bounded(Vec::new());
    serde_json::to_writer(&mut out, value).map_err(|_| invalid())?;
    Ok(out.0)
}
pub(super) struct Frames {
    pub stream: TcpStream,
    bytes: Vec<u8>,
    pub limit: usize,
}
impl Frames {
    pub fn new(stream: TcpStream, limit: usize) -> io::Result<Self> {
        stream.set_read_timeout(Some(std::time::Duration::from_millis(10)))?;
        stream.set_write_timeout(Some(std::time::Duration::from_secs(1)))?;
        stream.set_nodelay(true)?;
        Ok(Self {
            stream,
            bytes: Vec::new(),
            limit,
        })
    }
    pub fn send(&mut self, value: &impl Serialize) -> io::Result<()> {
        let data = encode(value)?;
        self.stream.write_all(&(data.len() as u32).to_be_bytes())?;
        self.stream.write_all(&data)
    }
    pub fn read<T: serde::de::DeserializeOwned>(&mut self) -> io::Result<Option<T>> {
        if self.bytes.len() >= 4 {
            let n = u32::from_be_bytes(self.bytes[..4].try_into().map_err(|_| invalid())?) as usize;
            if n > self.limit {
                return Err(invalid());
            }
            if self.bytes.len() >= n + 4 {
                let value = serde_json::from_slice(&self.bytes[4..4 + n]).map_err(|_| invalid())?;
                self.bytes.drain(..4 + n);
                return Ok(Some(value));
            }
        }
        let mut buffer = [0; 8192];
        let remaining = (self.limit + 4)
            .saturating_sub(self.bytes.len())
            .min(buffer.len());
        if remaining == 0 {
            return Err(invalid());
        }
        match self.stream.read(&mut buffer[..remaining]) {
            Ok(0) => Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "permission controller disconnected",
            )),
            Ok(n) => {
                self.bytes.extend_from_slice(&buffer[..n]);
                Ok(None)
            }
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                Ok(None)
            }
            Err(e) => Err(e),
        }
    }
}
