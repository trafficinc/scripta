use scr_runtime::{
    ContextOptions, NativeError, NativeFunction, NativeSignature, NativeType, PermissionConfig,
    Runtime, RuntimeOptions, Value,
    permissions::{
        Decision, Error, Limits, Operation, PathResource, Permission, PermissionManager, Policy,
        Resource, Rule, Scope,
    },
};
use std::path::PathBuf;

fn resource(name: &str) -> Resource {
    #[cfg(windows)]
    let root = PathBuf::from("C:\\permission-tests");
    #[cfg(not(windows))]
    let root = PathBuf::from("/permission-tests");
    Resource::Path(PathResource::new(root.join(name)).unwrap())
}
fn manager(grants: Vec<Rule>, denies: Vec<Rule>, ceiling: Policy) -> PermissionManager {
    PermissionManager::new(
        Policy::restricted(grants, denies, Limits::default()).unwrap(),
        ceiling,
    )
    .unwrap()
}

#[test]
fn permissive_default_is_explicit_legacy_migration_with_shell_opt_in() {
    let defaults = PermissionConfig::default();
    let named = PermissionConfig::legacy_automation();
    for capability in [
        "sleep",
        "filesystem.read",
        "filesystem.write",
        "environment.read",
        "environment.write",
        "process.execute",
        "process.inspect",
        "system.inspect",
        "log.write",
        "http.request",
        "network.connect",
        "network.datagram",
        "network.bind",
        "network.listen",
        "cli.prompt",
        "cli.read",
    ] {
        defaults.require(capability).unwrap();
        named.require(capability).unwrap();
    }
    assert_eq!(
        defaults.require("process.shell").unwrap_err().kind,
        "PermissionError"
    );
    assert_eq!(
        defaults.require("web.session").unwrap_err().kind,
        "PermissionError"
    );
    let empty = PermissionConfig::deny_all();
    assert!(!empty.allows_legacy("sleep"));
    assert!(!empty.allows_legacy("filesystem.read"));
    let restricted = PermissionConfig::from_manager(PermissionManager::default());
    restricted.require("sleep").unwrap();
    assert!(!restricted.allows_legacy("filesystem.read"));
}

#[test]
fn legacy_switches_never_override_scoped_rules_revocation_or_host_ceiling() {
    let data = resource("data");
    let state = manager(
        vec![Rule::new(Permission::Read, Scope::Exact(data.clone())).unwrap()],
        vec![],
        Policy::unrestricted(),
    );
    let mut config = PermissionConfig::from_manager(state.clone());
    assert!(!config.allows_legacy("filesystem.read"));
    config.require_resource("filesystem.read", &data).unwrap();
    assert_eq!(
        config
            .require_resource("filesystem.read", &resource("other"))
            .unwrap_err()
            .kind,
        "PermissionError"
    );
    config.deny_legacy("filesystem.read");
    assert!(config.require_resource("filesystem.read", &data).is_err());
    config.allow_legacy("filesystem.read").unwrap();
    config.require_resource("filesystem.read", &data).unwrap();
    state.revoke(Rule::all(Permission::Read)).unwrap();
    assert!(config.require_resource("filesystem.read", &data).is_err());
    let mut config = PermissionConfig::from_manager(
        PermissionManager::new(Policy::unrestricted(), Policy::default()).unwrap(),
    );
    config.allow_legacy("process.shell").unwrap();
    assert!(!config.allows_legacy("process.shell"));
}

#[test]
fn facade_clone_shares_reductions_and_fork_creates_distinct_execution() {
    let original = PermissionConfig::legacy_automation();
    let shared = original.clone();
    let independent = original.fork().unwrap();
    shared.manager().revoke(Rule::all(Permission::Net)).unwrap();
    assert!(!original.allows_legacy("http.request"));
    assert!(!shared.allows_legacy("network.connect"));
    independent.require("http.request").unwrap();
    assert_eq!(original.manager().generation(), Some(1));
    assert_eq!(independent.manager().generation(), Some(0));
}

#[test]
fn denials_remain_catchable_with_span_trace_and_failed_assignment_intact() {
    let state = manager(
        vec![Rule::new(Permission::Read, Scope::Exact(resource("allowed"))).unwrap()],
        vec![],
        Policy::unrestricted(),
    );
    let mut runtime = Runtime::with_options(RuntimeOptions {
        context: ContextOptions {
            permissions: PermissionConfig::from_manager(state),
            ..Default::default()
        },
        ..Default::default()
    });
    runtime
        .register(
            "Host::read",
            NativeFunction::new(
                NativeSignature::new(vec![], NativeType::Int),
                |context, _| {
                    context
                        .permissions
                        .require_resource("filesystem.read", &resource("denied"))?;
                    panic!("denied operation must not run")
                },
            ),
        )
        .unwrap();
    runtime.execute_source("$saved = 42; $caught = ''; try { $saved = Host::read(); } catch (PermissionError $e) { $caught = $e->name; }", &mut Vec::new()).unwrap();
    assert_eq!(runtime.get_global("saved"), Some(&Value::Int(42)));
    assert_eq!(
        runtime.get_global("caught"),
        Some(&Value::String("PermissionError".into()))
    );
    let source = "function inner() { return Host::read(); } $saved = inner();";
    let error = runtime.execute_source(source, &mut Vec::new()).unwrap_err();
    assert!(error.message.starts_with("PermissionError:"));
    assert_eq!(error.span.start, source.find("Host::read()").unwrap());
    assert!(!error.trace.is_empty());
    assert_eq!(runtime.get_global("saved"), Some(&Value::Int(42)));
}

#[test]
fn malformed_resources_unknown_legacy_names_and_core_errors_do_not_echo_secrets() {
    let mut config = PermissionConfig::legacy_automation();
    let secret = "password=secret\u{1b}[2J";
    assert!(config.allow_legacy(secret).is_err());
    let error = config.require(secret).unwrap_err();
    assert_eq!(error.kind, "PermissionError");
    assert!(!error.message.contains("secret"));
    assert!(!error.message.contains('\u{1b}'));
    assert_eq!(
        config
            .require_resource("filesystem.read", &Resource::environment("TOKEN").unwrap())
            .unwrap_err()
            .kind,
        "TypeError"
    );
    for (error, kind) in [
        (Error::InvalidResource, "TypeError"),
        (Error::UnknownCategory, "TypeError"),
        (Error::Unsupported, "TypeError"),
        (Error::LimitExceeded, "ResourceLimitError"),
        (Error::Unavailable, "PermissionError"),
    ] {
        assert_eq!(NativeError::from(error).kind, kind);
    }
    assert_eq!(
        config
            .manager()
            .authorize(Operation::category(Permission::Ffi)),
        Decision::Denied(scr_runtime::permissions::DenialReason::Unsupported)
    );
}
