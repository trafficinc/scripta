use crate::{Decision, DenialReason, Error, Operation, Permission, Policy, Rule, SecurityMode};
use std::sync::{
    Arc, RwLock,
    atomic::{AtomicU64, Ordering},
};

#[derive(Debug)]
struct State {
    grants: Vec<Rule>,
    revoked: Vec<Rule>,
    bytes: usize,
    unavailable: bool,
}
#[derive(Debug)]
struct Shared {
    policy: Policy,
    ceiling: Policy,
    state: RwLock<State>,
    // MAX is reserved for an uncacheable failed-closed terminal state.
    generation: AtomicU64,
}

/// Clones share one execution. Use fork() for a distinct execution; host policy and
/// ceiling are immutable, while execution grants/reductions live behind one lock.
#[derive(Debug, Clone)]
pub struct PermissionManager(Arc<Shared>);
impl Default for PermissionManager {
    fn default() -> Self {
        Self::new(Policy::default(), Policy::unrestricted())
            .expect("empty default policy fits host limits")
    }
}

/// Bounded descriptors only. No registry credentials, environment values or DSNs.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub mode: SecurityMode,
    /// Preserve the grant-all baseline when an unrestricted execution is reduced.
    /// Effective `mode` alone is insufficient to reconstruct its remaining authority.
    pub startup_mode: SecurityMode,
    pub generation: u64,
    pub startup_grants: Vec<Rule>,
    pub startup_denies: Vec<Rule>,
    pub execution_grants: Vec<Rule>,
    pub revocations: Vec<Rule>,
    pub host_ceiling: Policy,
}
impl PermissionManager {
    pub fn new(mut policy: Policy, host_ceiling: Policy) -> Result<Self, Error> {
        policy.limits = policy.limits.intersect(host_ceiling.limits);
        let mut bytes = 0;
        for (count, rule) in policy.grants.iter().chain(&policy.denies).enumerate() {
            bytes = policy.limits.check(count, bytes, rule)?;
        }
        Ok(Self(Arc::new(Shared {
            policy,
            ceiling: host_ceiling,
            state: RwLock::new(State {
                grants: Vec::new(),
                revoked: Vec::new(),
                bytes: 0,
                unavailable: false,
            }),
            generation: AtomicU64::new(0),
        })))
    }
    /// None means no decision may be cached. A generation is never an authorization token.
    pub fn generation(&self) -> Option<u64> {
        let generation = self.0.generation.load(Ordering::Acquire);
        (generation != u64::MAX && !self.0.state.is_poisoned()).then_some(generation)
    }
    pub fn authorize(&self, operation: Operation<'_>) -> Decision {
        let Ok(state) = self.0.state.read() else {
            return Decision::Denied(DenialReason::Unavailable);
        };
        if state.unavailable {
            return Decision::Denied(DenialReason::Unavailable);
        }
        if operation.permission() == Permission::Ffi {
            return Decision::Denied(DenialReason::Unsupported);
        }
        if !self.0.ceiling.decide(operation).is_allowed() {
            return Decision::Denied(DenialReason::HostCeiling);
        }
        if self.0.policy.denied(operation) {
            return Decision::Denied(DenialReason::ExplicitDeny);
        }
        if state.revoked.iter().any(|rule| {
            if operation.resource.is_none() {
                rule.permission() == operation.permission()
            } else {
                rule.matches(operation)
            }
        }) {
            return Decision::Denied(DenialReason::Revoked);
        }
        if self.0.policy.decide(operation).is_allowed()
            || state.grants.iter().any(|rule| rule.matches(operation))
        {
            Decision::Allowed
        } else {
            Decision::PromptRequired
        }
    }
    /// Inspect an entire requested scope, including wildcard ports/trees, without
    /// performing its operation. Any overlapping exclusion prevents a true result.
    pub fn authorize_rule(&self, requested: &Rule) -> Decision {
        let Ok(state) = self.0.state.read() else {
            return Decision::Denied(DenialReason::Unavailable);
        };
        if state.unavailable {
            return Decision::Denied(DenialReason::Unavailable);
        }
        if requested.permission() == Permission::Ffi {
            return Decision::Denied(DenialReason::Unsupported);
        }
        if !self.0.ceiling.decide_rule(requested).is_allowed() {
            return Decision::Denied(DenialReason::HostCeiling);
        }
        if self
            .0
            .policy
            .denies
            .iter()
            .any(|rule| rule.overlaps(requested))
        {
            return Decision::Denied(DenialReason::ExplicitDeny);
        }
        if state.revoked.iter().any(|rule| rule.overlaps(requested)) {
            return Decision::Denied(DenialReason::Revoked);
        }
        if self.0.policy.decide_rule(requested).is_allowed()
            || state.grants.iter().any(|rule| rule.covers(requested))
        {
            Decision::Allowed
        } else {
            Decision::PromptRequired
        }
    }
    /// Irreversible transport/host failure. Existing clones fail closed too.
    pub fn invalidate(&self) {
        if let Ok(mut state) = self.0.state.write() {
            state.unavailable = true;
        }
        self.0.generation.store(u64::MAX, Ordering::Release);
    }
    pub fn mode(&self) -> Result<SecurityMode, Error> {
        let state = self.0.state.read().map_err(|_| Error::Unavailable)?;
        if state.unavailable {
            return Err(Error::Unavailable);
        }
        Ok(if state.revoked.is_empty() {
            self.0.policy.mode
        } else {
            SecurityMode::Restricted
        })
    }
    /// Trusted host authorization only. This records a grant; every use still intersects
    /// the immutable ceiling, startup denies and monotonic revocations. The result
    /// reports whether a record was added, not whether an operation is authorized.
    pub fn grant(&self, rule: Rule) -> Result<bool, Error> {
        self.change(rule, false, None)
    }
    /// A delayed host approval cannot restore authority across an intervening state change.
    pub fn grant_if_generation(&self, rule: Rule, generation: u64) -> Result<bool, Error> {
        self.change(rule, false, Some(generation))
    }
    /// Adds an execution deny. It cannot erase startup denies or immutable host ceilings.
    pub fn revoke(&self, rule: Rule) -> Result<bool, Error> {
        self.change(rule, true, None)
    }
    fn change(&self, rule: Rule, revoke: bool, expected: Option<u64>) -> Result<bool, Error> {
        if !revoke && rule.permission() == Permission::Ffi {
            return Err(Error::Unsupported);
        }
        let mut state = self.0.state.write().map_err(|_| Error::Unavailable)?;
        if state.unavailable {
            return Err(Error::Unavailable);
        }
        let generation = self.0.generation.load(Ordering::Relaxed);
        if expected.is_some_and(|expected| expected != generation) {
            return Ok(false);
        }
        let rules = if revoke {
            &state.revoked
        } else {
            &state.grants
        };
        if rules.contains(&rule) {
            return Ok(false);
        }
        if !revoke
            && (self.0.policy.grants.contains(&rule)
                || self.0.policy.mode == SecurityMode::Unrestricted)
        {
            return Ok(false);
        }
        let bytes = self.0.policy.limits.check(
            state.grants.len() + state.revoked.len(),
            state.bytes,
            &rule,
        )?;
        let rules = if revoke {
            &mut state.revoked
        } else {
            &mut state.grants
        };
        rules.try_reserve(1).map_err(|_| Error::LimitExceeded)?;
        if generation >= u64::MAX - 1 {
            state.unavailable = true;
            self.0.generation.store(u64::MAX, Ordering::Release);
            return Err(Error::Unavailable);
        }
        rules.push(rule);
        state.bytes = bytes;
        self.0.generation.store(generation + 1, Ordering::Release);
        Ok(true)
    }
    pub fn snapshot(&self) -> Result<Snapshot, Error> {
        let state = self.0.state.read().map_err(|_| Error::Unavailable)?;
        if state.unavailable {
            return Err(Error::Unavailable);
        }
        Ok(Snapshot {
            startup_mode: self.0.policy.mode,
            mode: if state.revoked.is_empty() {
                self.0.policy.mode
            } else {
                SecurityMode::Restricted
            },
            generation: self.0.generation.load(Ordering::Relaxed),
            startup_grants: self.0.policy.grants.clone(),
            startup_denies: self.0.policy.denies.clone(),
            execution_grants: state.grants.clone(),
            revocations: state.revoked.clone(),
            host_ceiling: self.0.ceiling.clone(),
        })
    }
    /// Independent execution inheriting the same or reduced authority, with no alias
    /// to future parent grants. In-flight workers should instead clone the manager.
    pub fn fork(&self) -> Result<Self, Error> {
        let state = self.0.state.read().map_err(|_| Error::Unavailable)?;
        if state.unavailable {
            return Err(Error::Unavailable);
        }
        let child = Self::new(self.0.policy.clone(), self.0.ceiling.clone())?;
        {
            let mut inherited = child.0.state.write().map_err(|_| Error::Unavailable)?;
            inherited.grants = state.grants.clone();
            inherited.revoked = state.revoked.clone();
            inherited.bytes = state.bytes;
        }
        Ok(child)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn poisoned_state_and_exhausted_generations_fail_closed() {
        let manager =
            PermissionManager::new(Policy::unrestricted(), Policy::unrestricted()).unwrap();
        let child = manager.clone();
        assert!(
            std::thread::spawn(move || {
                let _guard = child.0.state.write().unwrap();
                panic!("poison fixture");
            })
            .join()
            .is_err()
        );
        assert_eq!(
            manager.authorize(Operation::category(Permission::Read)),
            Decision::Denied(DenialReason::Unavailable)
        );
        assert!(manager.generation().is_none());
        assert_eq!(manager.snapshot().unwrap_err(), Error::Unavailable);
        let manager = PermissionManager::default();
        manager.0.generation.store(u64::MAX - 1, Ordering::Release);
        assert_eq!(
            manager.grant(Rule::all(Permission::Read)),
            Err(Error::Unavailable)
        );
        assert!(manager.generation().is_none());
        assert_eq!(
            manager.authorize(Operation::category(Permission::Read)),
            Decision::Denied(DenialReason::Unavailable)
        );
    }
}
