//! Trusted host authorization. Script requests never manufacture approval.
use crate::{NativeError, NativeResult, PermissionConfig};
use scr_permissions::{Decision, Operation, Permission, Resource, Rule, Scope};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionPromptChoice {
    Resource,
    Category,
    Deny,
}
#[derive(Debug, Clone)]
pub struct PermissionPromptRequest {
    pub rule: Rule,
    pub operation: String,
}
/// Host-only service. Never source answers from script/request input. A handler
/// may reduce the manager but must not recursively request through this service.
pub trait PermissionPrompt: Send + Sync {
    fn request(&self, request: &PermissionPromptRequest) -> NativeResult<PermissionPromptChoice>;
}
pub(crate) struct PromptState {
    service: Arc<dyn PermissionPrompt>,
    gate: Mutex<Vec<Rule>>,
    cancellation: Option<Arc<AtomicBool>>,
}
impl std::fmt::Debug for PromptState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TrustedPermissionPrompt")
    }
}
impl PromptState {
    fn check(&self) -> NativeResult<()> {
        if self
            .cancellation
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            Err(NativeError::new("Interrupted", "execution interrupted"))
        } else {
            Ok(())
        }
    }
}
impl PermissionConfig {
    pub fn with_prompt_service(
        mut self,
        service: Arc<dyn PermissionPrompt>,
        cancellation: Option<Arc<AtomicBool>>,
    ) -> Self {
        self.prompt = Some(Arc::new(PromptState {
            service,
            gate: Mutex::new(Vec::new()),
            cancellation,
        }));
        self
    }
    pub fn without_prompt_service(mut self) -> Self {
        self.prompt = None;
        self
    }
    /// Snapshot only: this does not prompt, acquire a file, resolve DNS or prove
    /// native feature/legacy-switch availability.
    pub fn check_permission(&self, rule: &Rule) -> bool {
        self.alias_check(rule).is_ok() && self.manager().authorize_rule(rule).is_allowed()
    }
    pub fn request_permission(&self, rule: Rule) -> NativeResult<bool> {
        if self.audit.is_none() {
            return self.ask(rule.clone(), "permission_request", || {
                self.manager().authorize_rule(&rule)
            });
        }
        let initial = self.manager().authorize_rule(&rule);
        let result = self.ask(rule.clone(), "permission_request", || {
            self.manager().authorize_rule(&rule)
        });
        if matches!(&result, Err(error) if matches!(error.kind.as_str(), "Interrupted"|"ResourceLimitError"))
        {
            return result;
        }
        let source = if initial == Decision::PromptRequired && self.prompt.is_some() {
            "host_request"
        } else {
            crate::permission_audit::decision_source(initial)
        };
        self.audit_rule(
            &rule,
            "permission_request",
            result.as_ref().copied().unwrap_or(false),
            source,
        )?;
        result
    }
    pub fn revoke_permission(&self, rule: Rule) -> NativeResult<()> {
        // Retain safe traversal for the remainder of a previously broad grant.
        // Failure to prepare an anchor may only make later scoped I/O unavailable.
        if matches!(rule.permission(), Permission::Read | Permission::Write)
            && self
                .manager()
                .authorize(Operation::category(rule.permission()))
                .is_allowed()
        {
            let _ = self
                .file_authority
                .acquire_rule(&Rule::all(rule.permission()));
        }
        self.manager().revoke(rule.clone())?;
        self.audit_rule(&rule, "permission_revoke", false, "reduction")?;
        Ok(())
    }
    pub(crate) fn authorize_native(
        &self,
        category: Permission,
        resource: Option<&Resource>,
        operation: &str,
    ) -> NativeResult<()> {
        let op = match resource {
            Some(r) => Operation::resource(category, r)?,
            None => Operation::category(category),
        };
        let initial = self.manager().authorize(op);
        match initial {
            Decision::Allowed => {
                self.audit_decision(category, resource, operation, initial, None)?;
                return Ok(());
            }
            Decision::Denied(_) => {
                self.audit_decision(category, resource, operation, initial, None)?;
                return Err(NativeError::new(
                    "PermissionError",
                    format!("permission denied: {category}"),
                ));
            }
            Decision::PromptRequired if self.prompt.is_none() => {
                self.audit_decision(category, resource, operation, initial, None)?;
                return Err(NativeError::new(
                    "PermissionError",
                    format!("permission denied: {category}"),
                ));
            }
            Decision::PromptRequired => {}
        }
        let rule = match resource {
            Some(Resource::Network { endpoint, .. }) => {
                Rule::new(category, Scope::Endpoint(endpoint.clone()))?
            }
            Some(resource) => Rule::new(category, Scope::Exact(resource.clone()))?,
            None => Rule::all(category),
        };
        let result = self.ask(rule, operation, || self.manager().authorize(op));
        if matches!(&result, Err(error) if matches!(error.kind.as_str(), "Interrupted"|"ResourceLimitError"))
        {
            return result.map(|_| ());
        }
        let allowed = result.as_ref().copied().unwrap_or(false);
        self.audit_decision(
            category,
            resource,
            operation,
            if allowed {
                Decision::Allowed
            } else {
                self.manager().authorize(op)
            },
            Some("host_request"),
        )?;
        if result? {
            Ok(())
        } else {
            Err(NativeError::new(
                "PermissionError",
                format!("permission denied: {category}"),
            ))
        }
    }
    fn alias_check(&self, rule: &Rule) -> NativeResult<()> {
        if let Scope::Exact(resource @ Resource::Path(_)) = rule.scope() {
            self.check_filesystem_aliases(rule.permission(), resource)?;
        } else if let Scope::Tree(root) = rule.scope() {
            let snapshot = self.manager().snapshot()?;
            for deny in snapshot
                .startup_denies
                .iter()
                .chain(&snapshot.revocations)
                .chain(snapshot.host_ceiling.denies())
            {
                if deny.permission() != rule.permission() {
                    continue;
                }
                let path = match deny.scope() {
                    Scope::Tree(path) | Scope::Exact(Resource::Path(path)) => path,
                    _ => continue,
                };
                let a = root
                    .as_path()
                    .to_str()
                    .ok_or_else(|| NativeError::type_error("invalid scope"))?;
                let b = path
                    .as_path()
                    .to_str()
                    .ok_or_else(|| NativeError::type_error("invalid scope"))?;
                if !a.is_ascii() || !b.is_ascii() {
                    return Err(NativeError::new(
                        "PermissionError",
                        "unproved filesystem alias",
                    ));
                }
                let a = std::path::PathBuf::from(a.to_ascii_lowercase());
                let b = std::path::PathBuf::from(b.to_ascii_lowercase());
                if a.starts_with(&b) || b.starts_with(&a) {
                    return Err(NativeError::new(
                        "PermissionError",
                        "filesystem scope has an exclusion",
                    ));
                }
            }
        }
        Ok(())
    }
    fn ask(
        &self,
        rule: Rule,
        operation: &str,
        decision: impl Fn() -> Decision,
    ) -> NativeResult<bool> {
        if self.alias_check(&rule).is_err() {
            return Ok(false);
        }
        match decision() {
            Decision::Allowed => return Ok(true),
            Decision::Denied(_) => return Ok(false),
            Decision::PromptRequired => {}
        }
        let Some(prompt) = &self.prompt else {
            return Ok(false);
        };
        let mut declined = loop {
            prompt.check()?;
            match prompt.gate.try_lock() {
                Ok(guard) => break guard,
                Err(std::sync::TryLockError::Poisoned(_)) => return Ok(false),
                Err(std::sync::TryLockError::WouldBlock) => {
                    std::thread::sleep(std::time::Duration::from_millis(10))
                }
            }
        };
        let Some(generation) = self.manager().generation() else {
            return Ok(false);
        };
        match decision() {
            Decision::Allowed => return Ok(true),
            Decision::Denied(_) => return Ok(false),
            Decision::PromptRequired => {}
        }
        if self.alias_check(&rule).is_err()
            || declined.contains(&rule)
            || declined.len() >= 64
            || self.manager().generation() != Some(generation)
        {
            return Ok(false);
        }
        let choice = prompt.service.request(&PermissionPromptRequest {
            rule: rule.clone(),
            operation: operation.to_owned(),
        })?;
        prompt.check()?;
        if choice == PermissionPromptChoice::Deny {
            declined.try_reserve(1).map_err(|_| {
                NativeError::new(
                    "ResourceLimitError",
                    "permission decline cache limit exceeded",
                )
            })?;
            declined.push(rule);
            return Ok(false);
        }
        if self.manager().generation() != Some(generation) || decision() != Decision::PromptRequired
        {
            return Ok(false);
        }
        let granted = if choice == PermissionPromptChoice::Category {
            Rule::all(rule.permission())
        } else {
            rule.clone()
        };
        if matches!(granted.permission(), Permission::Read | Permission::Write) {
            if let Err(error) = self.file_authority.acquire_rule(&granted) {
                return if error.kind == "ResourceLimitError" {
                    Err(error)
                } else {
                    Ok(false)
                };
            }
        }
        prompt.check()?;
        self.manager().grant_if_generation(granted, generation)?;
        prompt.check()?;
        Ok(self.alias_check(&rule).is_ok() && decision().is_allowed())
    }
}
