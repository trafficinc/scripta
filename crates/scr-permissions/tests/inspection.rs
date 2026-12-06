use scr_permissions::{
    Decision, DenialReason, Endpoint, Limits, Permission, PermissionManager, Policy, Rule, Scope,
};
fn net(value: &str) -> Rule {
    Rule::new(
        Permission::Net,
        Scope::Endpoint(Endpoint::parse(value).unwrap()),
    )
    .unwrap()
}
#[test]
fn scope_checks_require_coverage_and_reject_any_possible_exclusion_without_dns() {
    let manager = PermissionManager::new(
        Policy::restricted([net("example.test:443")], [], Limits::default()).unwrap(),
        Policy::unrestricted(),
    )
    .unwrap();
    assert_eq!(
        manager.authorize_rule(&net("example.test:443")),
        Decision::Allowed
    );
    assert_eq!(
        manager.authorize_rule(&net("example.test")),
        Decision::PromptRequired
    );
    assert_eq!(
        manager.authorize_rule(&Rule::all(Permission::Net)),
        Decision::PromptRequired
    );
    manager.grant(net("example.test")).unwrap();
    assert_eq!(
        manager.authorize_rule(&net("example.test")),
        Decision::Allowed
    );
    manager.revoke(net("127.0.0.1:443")).unwrap();
    assert_eq!(
        manager.authorize_rule(&net("example.test")),
        Decision::Denied(DenialReason::Revoked)
    );
    assert_eq!(
        manager.authorize_rule(&net("example.test:80")),
        Decision::Allowed
    );
    assert_eq!(
        Endpoint::parse("[::ffff:127.0.0.1]:443")
            .unwrap()
            .to_string(),
        "127.0.0.1:443"
    );
}
#[test]
fn startup_denies_and_ceilings_cannot_be_overridden_by_scope_grants() {
    let manager = PermissionManager::new(
        Policy::restricted([], [net("blocked.test")], Limits::default()).unwrap(),
        Policy::restricted([net("allowed.test:443")], [], Limits::default()).unwrap(),
    )
    .unwrap();
    manager.grant(Rule::all(Permission::Net)).unwrap();
    assert_eq!(
        manager.authorize_rule(&net("allowed.test:443")),
        Decision::Allowed
    );
    assert_eq!(
        manager.authorize_rule(&net("allowed.test:80")),
        Decision::Denied(DenialReason::HostCeiling)
    );
    assert_eq!(
        manager.authorize_rule(&Rule::all(Permission::Ffi)),
        Decision::Denied(DenialReason::Unsupported)
    );
}
