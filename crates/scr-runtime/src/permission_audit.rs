//! Optional host diagnostics. Predicates and the pure manager never invoke I/O.
use crate::{NativeResult, PermissionConfig};
use scr_permissions::{Decision, DenialReason, Permission, Resource, Rule, Scope};
use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    sync::Arc,
};

/// A descriptor fingerprint is a correlation hint, never authority or a secret hash.
/// Raw paths, names, addresses, arguments and executable tokens are omitted.
#[derive(Debug, Clone)]
pub struct PermissionAuditEvent {
    pub category: Permission,
    pub operation: &'static str,
    pub allowed: bool,
    pub source: &'static str,
    pub resource_kind: &'static str,
    pub resource_id: Option<u64>,
}
/// Trusted sink. Return an error on failure; never grant authority or recurse into
/// permission checks here. Hosts must bound their outputs and isolate diagnostics.
pub trait PermissionAudit: Send + Sync {
    fn record(&self, event: &PermissionAuditEvent) -> NativeResult<()>;
}
impl PermissionConfig {
    pub fn with_audit_service(mut self, service: Arc<dyn PermissionAudit>) -> Self {
        self.audit = Some(service);
        self
    }
    pub fn without_audit_service(mut self) -> Self {
        self.audit = None;
        self
    }
    pub(crate) fn audit_decision(
        &self,
        category: Permission,
        resource: Option<&Resource>,
        operation: &str,
        decision: Decision,
        source: Option<&'static str>,
    ) -> NativeResult<()> {
        let Some(audit) = &self.audit else {
            return Ok(());
        };
        let (kind, id) = identity(resource);
        audit.record(&PermissionAuditEvent {
            category,
            operation: operation_label(operation),
            allowed: decision.is_allowed(),
            source: source.unwrap_or_else(|| decision_source(decision)),
            resource_kind: kind,
            resource_id: id,
        })
    }
    pub(crate) fn audit_rule(
        &self,
        rule: &Rule,
        operation: &str,
        allowed: bool,
        source: &'static str,
    ) -> NativeResult<()> {
        let Some(audit) = &self.audit else {
            return Ok(());
        };
        if let Scope::Endpoint(endpoint) = rule.scope() {
            let mut hash = DefaultHasher::new();
            endpoint.to_string().hash(&mut hash);
            return audit.record(&PermissionAuditEvent {
                category: rule.permission(),
                operation: operation_label(operation),
                allowed,
                source,
                resource_kind: "endpoint",
                resource_id: Some(hash.finish()),
            });
        }
        let resource = match rule.scope() {
            Scope::Exact(r) => Some(r.clone()),
            Scope::Tree(p) => Some(Resource::Path(p.clone())),
            // Endpoint scopes were handled without resolving a peer above.
            Scope::Endpoint(_) | Scope::All => None,
        };
        self.audit_decision(
            rule.permission(),
            resource.as_ref(),
            operation,
            if allowed {
                Decision::Allowed
            } else {
                Decision::PromptRequired
            },
            Some(source),
        )
    }
}
pub(crate) fn decision_source(decision: Decision) -> &'static str {
    match decision {
        Decision::Allowed => "policy",
        Decision::PromptRequired => "missing",
        Decision::Denied(DenialReason::ExplicitDeny) => "explicit_deny",
        Decision::Denied(DenialReason::HostCeiling) => "host_ceiling",
        Decision::Denied(DenialReason::Revoked) => "revoked",
        Decision::Denied(DenialReason::Unsupported) => "unsupported",
        Decision::Denied(DenialReason::Unavailable) => "unavailable",
    }
}
fn identity(resource: Option<&Resource>) -> (&'static str, Option<u64>) {
    let mut hash = DefaultHasher::new();
    let kind = match resource {
        None => return ("category", None),
        Some(Resource::Path(p)) => {
            p.as_path().hash(&mut hash);
            "path"
        }
        Some(Resource::Environment(n)) => {
            n.hash(&mut hash);
            "environment"
        }
        Some(Resource::Database(n)) => {
            n.hash(&mut hash);
            "database"
        }
        Some(Resource::Executable(e)) => {
            e.path().as_path().hash(&mut hash);
            "executable"
        }
        Some(Resource::Network { endpoint, peer, .. }) => {
            endpoint.to_string().hash(&mut hash);
            peer.hash(&mut hash);
            "network"
        }
    };
    (kind, Some(hash.finish()))
}
/// Only fixed labels cross the diagnostic boundary, including for custom natives.
pub fn permission_audit_operation(value: &str) -> bool {
    matches!(
        value,
        "native"
            | "permission_request"
            | "permission_revoke"
            | "database"
            | "filesystem.read"
            | "filesystem.write"
            | "environment.read"
            | "environment.write"
            | "process.execute"
            | "process.inspect"
            | "process.shell"
            | "system.inspect"
            | "log.write"
            | "http.request"
            | "network.connect"
            | "network.datagram"
            | "network.bind"
            | "network.listen"
    )
}
fn operation_label(value: &str) -> &'static str {
    const LABELS: &[&str] = &[
        "permission_request",
        "permission_revoke",
        "database",
        "filesystem.read",
        "filesystem.write",
        "environment.read",
        "environment.write",
        "process.execute",
        "process.inspect",
        "process.shell",
        "system.inspect",
        "log.write",
        "http.request",
        "network.connect",
        "network.datagram",
        "network.bind",
        "network.listen",
    ];
    LABELS
        .iter()
        .copied()
        .find(|label| *label == value)
        .unwrap_or("native")
}

#[cfg(test)]
mod tests {
    use super::*;
    use scr_permissions::{Limits, PermissionManager, Policy};
    use std::sync::Mutex;
    #[derive(Default)]
    struct Capture(Mutex<Vec<PermissionAuditEvent>>);
    impl PermissionAudit for Capture {
        fn record(&self, event: &PermissionAuditEvent) -> NativeResult<()> {
            self.0.lock().unwrap().push(event.clone());
            Ok(())
        }
    }
    #[test]
    fn records_decisions_and_reductions_without_probing_or_logging_descriptors() {
        let sink = Arc::new(Capture::default());
        let secret = Resource::environment("PRIVATE_NAME_SECRET").unwrap();
        let config = PermissionConfig::from_manager(
            PermissionManager::new(
                Policy::restricted(
                    [Rule::new(Permission::Env, Scope::Exact(secret.clone())).unwrap()],
                    [],
                    Limits::default(),
                )
                .unwrap(),
                Policy::unrestricted(),
            )
            .unwrap(),
        )
        .with_audit_service(sink.clone());
        assert!(config.allows_resource("environment.read", &secret));
        assert!(!config.check_permission(&Rule::all(Permission::Env)));
        assert!(sink.0.lock().unwrap().is_empty());
        config
            .require_resource("environment.read", &secret)
            .unwrap();
        config
            .revoke_permission(Rule::all(Permission::Env))
            .unwrap();
        assert!(
            config
                .require_resource("environment.read", &secret)
                .is_err()
        );
        let records = sink.0.lock().unwrap();
        assert_eq!(records.len(), 3);
        assert!(records[0].allowed);
        assert_eq!(records[2].source, "revoked");
        assert_eq!(records[0].resource_id, records[2].resource_id);
        assert!(!format!("{records:?}").contains("PRIVATE_NAME_SECRET"));
    }

    #[test]
    fn all_resource_classes_omit_raw_identities_and_executable_tokens() {
        use scr_permissions::{Endpoint, ExecutableIdentity, NetworkOperation, PathResource};
        let sink = Arc::new(Capture::default());
        let config = PermissionConfig::legacy_automation().with_audit_service(sink.clone());
        let path = PathResource::new(std::env::current_dir().unwrap().join("PRIVATE_PATH_SECRET"))
            .unwrap();
        let resources = [
            ("filesystem.read", Resource::Path(path.clone())),
            (
                "environment.read",
                Resource::environment("PRIVATE_ENV_SECRET").unwrap(),
            ),
            (
                "process.execute",
                Resource::Executable(ExecutableIdentity::new(path, [0x5a; 32])),
            ),
            (
                "network.connect",
                Resource::Network {
                    endpoint: Endpoint::parse("private.example:443").unwrap(),
                    peer: "127.0.0.1".parse().unwrap(),
                    operation: NetworkOperation::Connect,
                },
            ),
        ];
        for (operation, resource) in resources {
            config.require_resource(operation, &resource).unwrap();
        }
        config.require_database(Some("private_db_secret")).unwrap();
        assert!(
            config
                .request_permission(
                    Rule::new(
                        Permission::Net,
                        Scope::Endpoint(Endpoint::parse("private.example:443").unwrap())
                    )
                    .unwrap()
                )
                .unwrap()
        );
        let records = sink.0.lock().unwrap();
        assert_eq!(records.len(), 6);
        let debug = format!("{records:?}");
        for secret in [
            "PRIVATE_",
            "private_db_secret",
            "private.example",
            "127.0.0.1",
            "5a5a",
        ] {
            assert!(!debug.contains(secret), "{debug}");
        }
        assert!(records.iter().all(|event| event.resource_id.is_some()));
    }
    #[test]
    fn cancellation_and_fatal_limits_bypass_audit_output() {
        struct Service(&'static str);
        impl crate::PermissionPrompt for Service {
            fn request(
                &self,
                _: &crate::PermissionPromptRequest,
            ) -> NativeResult<crate::PermissionPromptChoice> {
                Err(crate::NativeError::new(self.0, "host interrupted"))
            }
        }
        struct Never;
        impl PermissionAudit for Never {
            fn record(&self, _: &PermissionAuditEvent) -> NativeResult<()> {
                panic!("fatal result attempted audit I/O")
            }
        }
        for kind in ["Interrupted", "ResourceLimitError"] {
            let config = PermissionConfig::from_manager(PermissionManager::default())
                .with_audit_service(Arc::new(Never))
                .with_prompt_service(Arc::new(Service(kind)), None);
            let rule = Rule::new(
                Permission::Env,
                Scope::Exact(Resource::environment("PUBLIC").unwrap()),
            )
            .unwrap();
            assert_eq!(config.request_permission(rule).unwrap_err().kind, kind);
            assert_eq!(
                config
                    .require_resource(
                        "environment.read",
                        &Resource::environment("PUBLIC").unwrap()
                    )
                    .unwrap_err()
                    .kind,
                kind
            );
        }
    }

    #[test]
    fn host_switch_denials_and_sink_errors_do_not_grant_authority() {
        struct Broken;
        impl PermissionAudit for Broken {
            fn record(&self, _: &PermissionAuditEvent) -> NativeResult<()> {
                Err(crate::NativeError::new("AuditError", "broken host sink"))
            }
        }
        let mut config = PermissionConfig::legacy_automation().with_audit_service(Arc::new(Broken));
        let error = config.require("environment.read").unwrap_err();
        assert_eq!(error.kind, "AuditError");
        config.deny_legacy("environment.read");
        assert_eq!(
            config.require("environment.read").unwrap_err().kind,
            "AuditError"
        );
        assert!(!config.allows_legacy("environment.read"));
    }
}
