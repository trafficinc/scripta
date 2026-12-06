use crate::{Endpoint, Error, Operation, PathResource, Permission, Resource};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecurityMode {
    Restricted,
    Unrestricted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DenialReason {
    ExplicitDeny,
    HostCeiling,
    Revoked,
    Unsupported,
    Unavailable,
}

/// PromptRequired means authority is absent, not that a prompt is available or approved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Allowed,
    PromptRequired,
    Denied(DenialReason),
}
impl Decision {
    pub fn is_allowed(self) -> bool {
        self == Self::Allowed
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scope {
    All,
    Exact(Resource),
    Tree(PathResource),
    Endpoint(Endpoint),
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    permission: Permission,
    scope: Scope,
}
impl Rule {
    pub fn new(permission: Permission, scope: Scope) -> Result<Self, Error> {
        match &scope {
            Scope::All => {}
            Scope::Exact(Resource::Network { .. }) => return Err(Error::InvalidResource),
            Scope::Exact(resource) => resource.valid_for(permission)?,
            Scope::Tree(_) if matches!(permission, Permission::Read | Permission::Write) => {}
            Scope::Endpoint(_) if permission == Permission::Net => {}
            _ => return Err(Error::InvalidResource),
        }
        let rule = Self { permission, scope };
        if rule.resource_bytes() > crate::MAX_RESOURCE_BYTES {
            return Err(Error::LimitExceeded);
        }
        Ok(rule)
    }
    pub fn all(permission: Permission) -> Self {
        Self {
            permission,
            scope: Scope::All,
        }
    }
    pub fn permission(&self) -> Permission {
        self.permission
    }
    pub fn scope(&self) -> &Scope {
        &self.scope
    }
    /// Pure scope containment; no filesystem or DNS probes.
    pub fn covers(&self, other: &Self) -> bool {
        if self.permission != other.permission {
            return false;
        }
        match (&self.scope, &other.scope) {
            (Scope::All, _) => true,
            (Scope::Exact(a), Scope::Exact(b)) => a == b,
            (Scope::Tree(a), Scope::Tree(b) | Scope::Exact(Resource::Path(b))) => {
                b.as_path().starts_with(a.as_path())
            }
            (Scope::Endpoint(a), Scope::Endpoint(b)) => a.covers(b),
            _ => false,
        }
    }
    /// Whether any operation could match both scopes. A named endpoint may
    /// resolve to an IP scope; inspection must not resolve DNS to guess otherwise.
    pub fn overlaps(&self, other: &Self) -> bool {
        if self.permission != other.permission {
            return false;
        }
        match (&self.scope, &other.scope) {
            (Scope::Endpoint(a), Scope::Endpoint(b)) => a.overlaps(b),
            _ => self.covers(other) || other.covers(self),
        }
    }
    pub(crate) fn resource_bytes(&self) -> usize {
        match &self.scope {
            Scope::All => 0,
            Scope::Exact(resource) => resource.bytes(),
            Scope::Tree(path) => path.bytes(),
            Scope::Endpoint(endpoint) => endpoint.bytes(),
        }
    }
    pub(crate) fn charge(&self) -> usize {
        size_of::<Self>() + self.resource_bytes()
    }
    pub(crate) fn matches(&self, operation: Operation<'_>) -> bool {
        if self.permission != operation.permission {
            return false;
        }
        match (&self.scope, operation.resource) {
            (Scope::All, _) => true,
            (Scope::Exact(expected), Some(actual)) => expected == actual,
            (Scope::Tree(root), Some(Resource::Path(actual))) => {
                actual.as_path().starts_with(root.as_path())
            }
            (Scope::Endpoint(rule), Some(Resource::Network { endpoint, peer, .. })) => {
                rule.matches(endpoint, *peer)
            }
            _ => false,
        }
    }
}

/// Hard maximums may only be lowered by the embedding host. Bytes include rule slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub(crate) rules: usize,
    pub(crate) resource_bytes: usize,
    pub(crate) total_bytes: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Self {
            rules: 1024,
            resource_bytes: crate::MAX_RESOURCE_BYTES,
            total_bytes: 1024 * 1024,
        }
    }
}
impl Limits {
    pub fn new(rules: usize, resource_bytes: usize, total_bytes: usize) -> Result<Self, Error> {
        let max = Self::default();
        if rules > max.rules || resource_bytes > max.resource_bytes || total_bytes > max.total_bytes
        {
            return Err(Error::LimitExceeded);
        }
        Ok(Self {
            rules,
            resource_bytes,
            total_bytes,
        })
    }
    pub(crate) fn intersect(self, host: Self) -> Self {
        Self {
            rules: self.rules.min(host.rules),
            resource_bytes: self.resource_bytes.min(host.resource_bytes),
            total_bytes: self.total_bytes.min(host.total_bytes),
        }
    }
    pub(crate) fn check(self, count: usize, bytes: usize, rule: &Rule) -> Result<usize, Error> {
        let bytes = bytes
            .checked_add(rule.charge())
            .ok_or(Error::LimitExceeded)?;
        if count >= self.rules
            || rule.resource_bytes() > self.resource_bytes
            || bytes > self.total_bytes
        {
            return Err(Error::LimitExceeded);
        }
        Ok(bytes)
    }
}

/// Immutable startup rules. Construct a second policy for the immutable host ceiling.
/// Unrestricted bypasses resource matching only in this policy, not in its ceiling.
#[derive(Debug, Clone)]
pub struct Policy {
    pub(crate) mode: SecurityMode,
    pub(crate) grants: Vec<Rule>,
    pub(crate) denies: Vec<Rule>,
    pub(crate) limits: Limits,
}
impl Default for Policy {
    fn default() -> Self {
        Self {
            mode: SecurityMode::Restricted,
            grants: Vec::new(),
            denies: Vec::new(),
            limits: Limits::default(),
        }
    }
}
impl Policy {
    pub fn restricted(
        grants: impl IntoIterator<Item = Rule>,
        denies: impl IntoIterator<Item = Rule>,
        limits: Limits,
    ) -> Result<Self, Error> {
        Self::new(SecurityMode::Restricted, grants, denies, limits)
    }
    pub fn unrestricted() -> Self {
        Self {
            mode: SecurityMode::Unrestricted,
            ..Self::default()
        }
    }
    pub fn new(
        mode: SecurityMode,
        grants: impl IntoIterator<Item = Rule>,
        denies: impl IntoIterator<Item = Rule>,
        limits: Limits,
    ) -> Result<Self, Error> {
        let mut policy = Self {
            mode,
            limits,
            ..Self::default()
        };
        let mut bytes = 0;
        for (rule, granting) in grants
            .into_iter()
            .map(|rule| (rule, true))
            .chain(denies.into_iter().map(|rule| (rule, false)))
        {
            if mode == SecurityMode::Unrestricted {
                return Err(Error::ConflictingMode);
            }
            if granting && rule.permission == Permission::Ffi {
                return Err(Error::Unsupported);
            }
            bytes = limits.check(policy.grants.len() + policy.denies.len(), bytes, &rule)?;
            let target = if granting {
                &mut policy.grants
            } else {
                &mut policy.denies
            };
            target.try_reserve(1).map_err(|_| Error::LimitExceeded)?;
            target.push(rule);
        }
        Ok(policy)
    }
    pub fn mode(&self) -> SecurityMode {
        self.mode
    }
    pub fn grants(&self) -> &[Rule] {
        &self.grants
    }
    pub fn denies(&self) -> &[Rule] {
        &self.denies
    }
    pub(crate) fn denied(&self, operation: Operation<'_>) -> bool {
        self.denies.iter().any(|rule| {
            if operation.resource.is_none() {
                rule.permission == operation.permission
            } else {
                rule.matches(operation)
            }
        })
    }
    pub(crate) fn decide_rule(&self, requested: &Rule) -> Decision {
        if requested.permission == Permission::Ffi {
            return Decision::Denied(DenialReason::Unsupported);
        }
        if self.denies.iter().any(|rule| rule.overlaps(requested)) {
            Decision::Denied(DenialReason::ExplicitDeny)
        } else if self.mode == SecurityMode::Unrestricted
            || self.grants.iter().any(|rule| rule.covers(requested))
        {
            Decision::Allowed
        } else {
            Decision::PromptRequired
        }
    }
    pub fn decide(&self, operation: Operation<'_>) -> Decision {
        if operation.permission == Permission::Ffi {
            return Decision::Denied(DenialReason::Unsupported);
        }
        if self.denied(operation) {
            Decision::Denied(DenialReason::ExplicitDeny)
        } else if self.mode == SecurityMode::Unrestricted
            || self.grants.iter().any(|rule| rule.matches(operation))
        {
            Decision::Allowed
        } else {
            Decision::PromptRequired
        }
    }
}
