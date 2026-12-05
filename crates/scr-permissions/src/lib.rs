//! Pure capability policy and execution authority. No I/O, DNS, prompts or interpreter dependency.
//!
//! Resources are descriptors supplied by trusted adapters, not authorization tokens.
//! Adapters must bind each decision to the actual opened/dialed/launched resource.
//!
//! ```
//! use scr_permissions::{Limits, Operation, Permission, PermissionManager, Policy, Resource, Rule, Scope};
//! let name = Resource::environment("API_TOKEN")?;
//! let grant = Rule::new(Permission::Env, Scope::Exact(name.clone()))?;
//! let policy = Policy::restricted([grant], [], Limits::default())?;
//! let execution = PermissionManager::new(policy, Policy::unrestricted())?;
//! assert!(execution.authorize(Operation::resource(Permission::Env, &name)?).is_allowed());
//! assert!(!execution.authorize(Operation::category(Permission::Env)).is_allowed());
//! execution.revoke(Rule::all(Permission::Env))?;
//! assert!(!execution.authorize(Operation::resource(Permission::Env, &name)?).is_allowed());
//! # Ok::<(), scr_permissions::Error>(())
//! ```
#![forbid(unsafe_code)]

mod manager;
mod policy;
mod resource;

pub use manager::{PermissionManager, Snapshot};
pub use policy::{Decision, DenialReason, Limits, Policy, Rule, Scope, SecurityMode};
pub use resource::{
    Endpoint, ExecutableIdentity, NetworkOperation, Operation, PathResource, Resource,
};
use std::{fmt, str::FromStr};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Permission {
    Read,
    Write,
    Net,
    Env,
    Run,
    Db,
    Sys,
    Ffi,
}
impl Permission {
    pub const ALL: [Self; 8] = [
        Self::Read,
        Self::Write,
        Self::Net,
        Self::Env,
        Self::Run,
        Self::Db,
        Self::Sys,
        Self::Ffi,
    ];
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Write => "write",
            Self::Net => "net",
            Self::Env => "env",
            Self::Run => "run",
            Self::Db => "db",
            Self::Sys => "sys",
            Self::Ffi => "ffi",
        }
    }
}
impl fmt::Display for Permission {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
impl FromStr for Permission {
    type Err = Error;
    fn from_str(value: &str) -> Result<Self, Error> {
        Self::ALL
            .into_iter()
            .find(|p| p.as_str() == value)
            .ok_or(Error::UnknownCategory)
    }
}

/// Messages deliberately omit untrusted resource strings and configuration contents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    UnknownCategory,
    InvalidResource,
    Unsupported,
    LimitExceeded,
    Unavailable,
    ConflictingMode,
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::UnknownCategory => "unknown permission category",
            Self::InvalidResource => "invalid or non-normalized permission resource",
            Self::Unsupported => "permission resource or foreign loading is unsupported",
            Self::LimitExceeded => "permission policy limit exceeded",
            Self::Unavailable => "permission state is unavailable",
            Self::ConflictingMode => "unrestricted policy cannot contain selective rules",
        })
    }
}
impl std::error::Error for Error {}

pub(crate) const MAX_RESOURCE_BYTES: usize = 16 * 1024;
pub(crate) fn text(value: &str) -> Result<(), Error> {
    if value.len() > MAX_RESOURCE_BYTES {
        Err(Error::LimitExceeded)
    } else if value.is_empty() || value.contains('\0') {
        Err(Error::InvalidResource)
    } else {
        Ok(())
    }
}
