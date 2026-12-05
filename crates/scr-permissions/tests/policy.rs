use scr_permissions::{
    Decision, DenialReason, Endpoint, Error, ExecutableIdentity, Limits, NetworkOperation,
    Operation, PathResource, Permission, PermissionManager, Policy, Resource, Rule, Scope,
    SecurityMode,
};
use std::{
    net::IpAddr,
    path::PathBuf,
    sync::{Arc, Barrier},
};

fn path(name: &str) -> PathResource {
    #[cfg(windows)]
    let root = PathBuf::from("C:\\capability-tests");
    #[cfg(not(windows))]
    let root = PathBuf::from("/capability-tests");
    PathResource::new(root.join(name)).unwrap()
}
fn exact(permission: Permission, resource: Resource) -> Rule {
    Rule::new(permission, Scope::Exact(resource)).unwrap()
}
fn restricted(grants: Vec<Rule>, denies: Vec<Rule>) -> Policy {
    Policy::restricted(grants, denies, Limits::default()).unwrap()
}
fn decision(manager: &PermissionManager, permission: Permission, resource: &Resource) -> Decision {
    manager.authorize(Operation::resource(permission, resource).unwrap())
}
fn network(host: &str, port: u16, peer: &str) -> Resource {
    Resource::Network {
        endpoint: Endpoint::new(host, Some(port)).unwrap(),
        peer: peer.parse::<IpAddr>().unwrap(),
        operation: NetworkOperation::Connect,
    }
}

#[test]
fn pure_defaults_deny_and_categories_and_resource_kinds_are_strict() {
    let manager = PermissionManager::default();
    for category in Permission::ALL {
        assert_eq!(category.as_str().parse::<Permission>().unwrap(), category);
        assert!(
            !manager
                .authorize(Operation::category(category))
                .is_allowed()
        );
    }
    for invalid in [
        "",
        "Read",
        "http.request",
        "read,write",
        "read ",
        "secret\u{1b}[2J",
    ] {
        assert_eq!(invalid.parse::<Permission>(), Err(Error::UnknownCategory));
    }
    let env = Resource::environment("TOKEN").unwrap();
    assert!(Operation::resource(Permission::Read, &env).is_err());
    assert!(Rule::new(Permission::Sys, Scope::Exact(env)).is_err());
    assert!(Resource::environment("").is_err());
    assert!(Resource::environment("X=Y").is_err());
    assert!(Resource::environment("X\0Y").is_err());
    assert!(Resource::database("inventory/other").is_err());
    assert!(Resource::database("Inventory").is_err());
    assert!(Resource::database(&format!("a{}", "b".repeat(64))).is_err());
    assert!(PathResource::new("relative/data").is_err());
    assert!(PathResource::new(path("data").as_path().join("../private")).is_err());
}

#[test]
fn tree_and_exact_grants_have_deny_precedence_and_no_sibling_expansion() {
    let allowed = Resource::Path(path("data/file"));
    let private = Resource::Path(path("data/private/key"));
    let sibling = Resource::Path(path("data-other/file"));
    let policy = restricted(
        vec![Rule::new(Permission::Read, Scope::Tree(path("data"))).unwrap()],
        vec![Rule::new(Permission::Read, Scope::Tree(path("data/private"))).unwrap()],
    );
    let manager = PermissionManager::new(policy, Policy::unrestricted()).unwrap();
    assert_eq!(
        decision(&manager, Permission::Read, &allowed),
        Decision::Allowed
    );
    assert_eq!(
        decision(&manager, Permission::Read, &private),
        Decision::Denied(DenialReason::ExplicitDeny)
    );
    assert_eq!(
        decision(&manager, Permission::Read, &sibling),
        Decision::PromptRequired
    );
    assert!(!decision(&manager, Permission::Write, &allowed).is_allowed());
    assert!(
        !manager
            .authorize(Operation::category(Permission::Read))
            .is_allowed()
    );
    manager.grant(Rule::all(Permission::Read)).unwrap();
    assert_eq!(
        decision(&manager, Permission::Read, &private),
        Decision::Denied(DenialReason::ExplicitDeny)
    );
    let manager = PermissionManager::new(
        restricted(vec![exact(Permission::Read, allowed.clone())], vec![]),
        Policy::unrestricted(),
    )
    .unwrap();
    assert_eq!(
        decision(&manager, Permission::Read, &allowed),
        Decision::Allowed
    );
    assert_eq!(
        decision(
            &manager,
            Permission::Read,
            &Resource::Path(path("data/other"))
        ),
        Decision::PromptRequired
    );
    assert_eq!(
        manager.authorize(Operation::category(Permission::Read)),
        Decision::PromptRequired
    );
}

#[test]
fn unrestricted_mode_respects_host_ceiling_and_cannot_hide_selective_rules() {
    let ceiling = restricted(
        vec![Rule::new(Permission::Read, Scope::Tree(path("data"))).unwrap()],
        vec![exact(
            Permission::Read,
            Resource::Path(path("data/private")),
        )],
    );
    let manager = PermissionManager::new(Policy::unrestricted(), ceiling).unwrap();
    assert_eq!(
        decision(
            &manager,
            Permission::Read,
            &Resource::Path(path("data/file"))
        ),
        Decision::Allowed
    );
    for resource in [
        Resource::Path(path("data/private")),
        Resource::Path(path("outside")),
    ] {
        assert_eq!(
            decision(&manager, Permission::Read, &resource),
            Decision::Denied(DenialReason::HostCeiling)
        );
    }
    manager.grant(Rule::all(Permission::Write)).unwrap();
    assert_eq!(
        manager.authorize(Operation::category(Permission::Write)),
        Decision::Denied(DenialReason::HostCeiling)
    );
    for (grants, denies) in [
        (vec![Rule::all(Permission::Read)], vec![]),
        (vec![], vec![Rule::all(Permission::Read)]),
    ] {
        assert_eq!(
            Policy::new(
                SecurityMode::Unrestricted,
                grants,
                denies,
                Limits::default()
            )
            .unwrap_err(),
            Error::ConflictingMode
        );
    }
    assert_eq!(restricted(vec![], vec![]).mode(), SecurityMode::Restricted);
}

#[test]
fn category_only_checks_require_broad_grants_without_any_exclusion() {
    let manager = PermissionManager::new(
        restricted(
            vec![Rule::all(Permission::Env)],
            vec![exact(
                Permission::Env,
                Resource::environment("SECRET").unwrap(),
            )],
        ),
        Policy::unrestricted(),
    )
    .unwrap();
    assert_eq!(
        decision(
            &manager,
            Permission::Env,
            &Resource::environment("PUBLIC").unwrap()
        ),
        Decision::Allowed
    );
    assert_eq!(
        manager.authorize(Operation::category(Permission::Env)),
        Decision::Denied(DenialReason::ExplicitDeny)
    );
}

#[test]
fn endpoint_normalization_ports_and_selected_peer_denies_compose() {
    assert_eq!(
        Endpoint::parse("EXAMPLE.COM.:443").unwrap(),
        Endpoint::new("example.com", Some(443)).unwrap()
    );
    assert_eq!(
        Endpoint::parse("[::ffff:127.0.0.1]:443").unwrap(),
        Endpoint::parse("127.0.0.1:443").unwrap()
    );
    let grant = Rule::new(
        Permission::Net,
        Scope::Endpoint(Endpoint::parse("example.com:443").unwrap()),
    )
    .unwrap();
    let deny = Rule::new(
        Permission::Net,
        Scope::Endpoint(Endpoint::parse("127.0.0.1").unwrap()),
    )
    .unwrap();
    let manager =
        PermissionManager::new(restricted(vec![grant], vec![deny]), Policy::unrestricted())
            .unwrap();
    assert_eq!(
        decision(
            &manager,
            Permission::Net,
            &network("example.com", 443, "192.0.2.1")
        ),
        Decision::Allowed
    );
    assert_eq!(
        decision(
            &manager,
            Permission::Net,
            &network("example.com", 80, "192.0.2.1")
        ),
        Decision::PromptRequired
    );
    assert_eq!(
        decision(
            &manager,
            Permission::Net,
            &network("alias.example.com", 443, "192.0.2.1")
        ),
        Decision::PromptRequired
    );
    for peer in ["127.0.0.1", "::ffff:127.0.0.1"] {
        assert_eq!(
            decision(
                &manager,
                Permission::Net,
                &network("example.com", 443, peer)
            ),
            Decision::Denied(DenialReason::ExplicitDeny)
        );
    }
    let all_ports = PermissionManager::new(
        restricted(
            vec![
                Rule::new(
                    Permission::Net,
                    Scope::Endpoint(Endpoint::parse("example.com").unwrap()),
                )
                .unwrap(),
            ],
            vec![],
        ),
        Policy::unrestricted(),
    )
    .unwrap();
    assert_eq!(
        decision(
            &all_ports,
            Permission::Net,
            &network("example.com", 8443, "192.0.2.1")
        ),
        Decision::Allowed
    );
    assert!(Operation::resource(Permission::Net, &network("127.0.0.1", 443, "192.0.2.1")).is_err());
    // Host/IDNA adapters normalize Unicode and URL/default ports before calling this pure core.
    for malformed in [
        "https://example.com",
        "user:password@example.com",
        "*.example.com",
        "example.com/path",
        "example.com:0",
        "example.com:",
        "example.com:65536",
        "[::1]extra",
        "[example.com]",
        "[127.0.0.1]",
        "::1",
        "127.1",
        "münich.example",
    ] {
        assert!(Endpoint::parse(malformed).is_err(), "{malformed}");
    }
    assert!(Endpoint::parse("xn--mnich-kva.example").is_ok());
}

#[test]
fn executable_and_database_identity_cannot_be_relabelled_by_resources() {
    let executable = Resource::Executable(ExecutableIdentity::new(path("bin/git"), [1; 32]));
    let database = Resource::database("inventory").unwrap();
    let manager = PermissionManager::new(
        restricted(
            vec![
                exact(Permission::Run, executable.clone()),
                exact(Permission::Db, database.clone()),
            ],
            vec![],
        ),
        Policy::unrestricted(),
    )
    .unwrap();
    assert_eq!(
        decision(&manager, Permission::Run, &executable),
        Decision::Allowed
    );
    assert_eq!(
        decision(&manager, Permission::Db, &database),
        Decision::Allowed
    );
    assert_eq!(
        decision(
            &manager,
            Permission::Run,
            &Resource::Executable(ExecutableIdentity::new(path("bin/git"), [2; 32]))
        ),
        Decision::PromptRequired
    );
    assert_eq!(
        decision(
            &manager,
            Permission::Db,
            &Resource::database("other").unwrap()
        ),
        Decision::PromptRequired
    );
    assert!(Operation::resource(Permission::Db, &executable).is_err());
}

#[test]
fn environment_name_case_follows_supported_native_equivalence() {
    let original = Resource::environment("Token").unwrap();
    let other_case = Resource::environment("TOKEN").unwrap();
    let manager = PermissionManager::new(
        restricted(vec![exact(Permission::Env, original)], vec![]),
        Policy::unrestricted(),
    )
    .unwrap();
    #[cfg(windows)]
    {
        assert_eq!(
            decision(&manager, Permission::Env, &other_case),
            Decision::Allowed
        );
        assert_eq!(Resource::environment("Tökén"), Err(Error::Unsupported));
    }
    #[cfg(not(windows))]
    assert_eq!(
        decision(&manager, Permission::Env, &other_case),
        Decision::PromptRequired
    );
}

#[test]
fn foreign_loading_is_reserved_even_under_unrestricted_authority() {
    assert_eq!(
        Policy::restricted([Rule::all(Permission::Ffi)], [], Limits::default()).unwrap_err(),
        Error::Unsupported
    );
    let manager = PermissionManager::new(Policy::unrestricted(), Policy::unrestricted()).unwrap();
    assert_eq!(
        manager.grant(Rule::all(Permission::Ffi)),
        Err(Error::Unsupported)
    );
    assert_eq!(
        manager.authorize(Operation::category(Permission::Ffi)),
        Decision::Denied(DenialReason::Unsupported)
    );
    assert!(Policy::restricted([], [Rule::all(Permission::Ffi)], Limits::default()).is_ok());
}

#[test]
fn revocation_reduces_unrestricted_and_shared_state_without_self_regrant() {
    let manager = PermissionManager::new(Policy::unrestricted(), Policy::unrestricted()).unwrap();
    let resource = Resource::Path(path("data/key"));
    let old = manager.generation().unwrap();
    let worker = manager.clone();
    let barrier = Arc::new(Barrier::new(2));
    let child_barrier = barrier.clone();
    let child_resource = resource.clone();
    let thread = std::thread::spawn(move || {
        child_barrier.wait();
        assert_eq!(
            decision(&worker, Permission::Read, &child_resource),
            Decision::Denied(DenialReason::Revoked)
        );
        assert!(worker.generation().unwrap() > old);
    });
    assert!(
        manager
            .revoke(exact(Permission::Read, resource.clone()))
            .unwrap()
    );
    barrier.wait();
    thread.join().unwrap();
    assert_eq!(manager.mode().unwrap(), SecurityMode::Restricted);
    let snapshot = manager.snapshot().unwrap();
    assert_eq!(snapshot.mode, SecurityMode::Restricted);
    assert_eq!(snapshot.startup_mode, SecurityMode::Unrestricted);
    let reduced = manager.fork().unwrap();
    assert_eq!(
        reduced.authorize(Operation::category(Permission::Write)),
        Decision::Allowed
    );
    assert_eq!(
        decision(&reduced, Permission::Read, &resource),
        Decision::Denied(DenialReason::Revoked)
    );
    assert_eq!(
        manager.authorize(Operation::category(Permission::Read)),
        Decision::Denied(DenialReason::Revoked)
    );
    assert_eq!(
        manager.authorize(Operation::category(Permission::Write)),
        Decision::Allowed
    );
    assert!(!manager.grant(Rule::all(Permission::Read)).unwrap());
    assert_eq!(
        decision(&manager, Permission::Read, &resource),
        Decision::Denied(DenialReason::Revoked)
    );
    let generation = manager.generation();
    assert!(!manager.revoke(exact(Permission::Read, resource)).unwrap());
    assert_eq!(manager.generation(), generation);
}

#[test]
fn delayed_grants_cannot_cross_revocation_and_forks_do_not_share_new_grants() {
    let manager = PermissionManager::default();
    let generation = manager.generation().unwrap();
    let child = manager.fork().unwrap();
    manager.revoke(Rule::all(Permission::Write)).unwrap();
    assert!(
        !manager
            .grant_if_generation(Rule::all(Permission::Read), generation)
            .unwrap()
    );
    assert_eq!(
        manager.authorize(Operation::category(Permission::Read)),
        Decision::PromptRequired
    );
    assert!(
        manager
            .grant_if_generation(Rule::all(Permission::Read), manager.generation().unwrap())
            .unwrap()
    );
    assert_eq!(
        manager.authorize(Operation::category(Permission::Read)),
        Decision::Allowed
    );
    assert_eq!(
        child.authorize(Operation::category(Permission::Read)),
        Decision::PromptRequired
    );
    let reduced_child = manager.fork().unwrap();
    reduced_child.grant(Rule::all(Permission::Write)).unwrap();
    assert_eq!(
        reduced_child.authorize(Operation::category(Permission::Write)),
        Decision::Denied(DenialReason::Revoked)
    );
}

#[test]
fn rule_count_bytes_and_resource_limits_fail_atomically_at_plus_one() {
    let limits = Limits::new(2, 16, 1024 * 1024).unwrap();
    assert!(
        Policy::restricted(
            [Rule::all(Permission::Read)],
            [Rule::all(Permission::Write)],
            limits
        )
        .is_ok()
    );
    assert_eq!(
        Policy::restricted(
            [Rule::all(Permission::Read), Rule::all(Permission::Write)],
            [Rule::all(Permission::Net)],
            limits
        )
        .unwrap_err(),
        Error::LimitExceeded
    );
    let exact_charge = size_of::<Rule>() + 4;
    let limits = Limits::new(1, 4, exact_charge).unwrap();
    let rule = exact(Permission::Env, Resource::environment("NAME").unwrap());
    assert!(Policy::restricted([rule.clone()], [], limits).is_ok());
    assert_eq!(
        Policy::restricted(
            [rule.clone()],
            [],
            Limits::new(1, 4, exact_charge - 1).unwrap()
        )
        .unwrap_err(),
        Error::LimitExceeded
    );
    assert_eq!(
        Policy::restricted(
            [exact(
                Permission::Env,
                Resource::environment("NAMES").unwrap()
            )],
            [],
            limits
        )
        .unwrap_err(),
        Error::LimitExceeded
    );
    assert!(Resource::environment(&"X".repeat(16 * 1024)).is_ok());
    assert_eq!(
        Resource::environment(&"X".repeat(16 * 1024 + 1)),
        Err(Error::LimitExceeded)
    );
    let forged = Resource::Environment("X".repeat(16 * 1024 + 1));
    assert_eq!(
        Operation::resource(Permission::Env, &forged).unwrap_err(),
        Error::LimitExceeded
    );
    let manager = PermissionManager::new(
        Policy::restricted([], [], limits).unwrap(),
        Policy::unrestricted(),
    )
    .unwrap();
    manager.grant(rule).unwrap();
    let generation = manager.generation();
    assert_eq!(
        manager.revoke(Rule::all(Permission::Env)),
        Err(Error::LimitExceeded)
    );
    assert_eq!(manager.generation(), generation);
    assert_eq!(
        decision(
            &manager,
            Permission::Env,
            &Resource::environment("NAME").unwrap()
        ),
        Decision::Allowed
    );
    assert_eq!(manager.snapshot().unwrap().execution_grants.len(), 1);
}

#[test]
fn default_rule_limit_is_checked_before_collecting_unbounded_input() {
    let rules = || std::iter::repeat_with(|| Rule::all(Permission::Read));
    assert!(Policy::restricted(rules().take(1024), [], Limits::default()).is_ok());
    assert_eq!(
        Policy::restricted(rules(), [], Limits::default()).unwrap_err(),
        Error::LimitExceeded
    );
    assert_eq!(
        Limits::new(1025, 16 * 1024, 1024 * 1024),
        Err(Error::LimitExceeded)
    );
    assert_eq!(
        Limits::new(1024, 16 * 1024 + 1, 1024 * 1024),
        Err(Error::LimitExceeded)
    );
    assert_eq!(
        Limits::new(1024, 16 * 1024, 1024 * 1024 + 1),
        Err(Error::LimitExceeded)
    );
}

#[test]
fn immutable_host_budget_caps_startup_and_later_execution_rules() {
    let ceiling = || {
        Policy::new(
            SecurityMode::Unrestricted,
            [],
            [],
            Limits::new(1, 4, size_of::<Rule>() + 4).unwrap(),
        )
        .unwrap()
    };
    assert_eq!(
        PermissionManager::new(
            restricted(
                vec![Rule::all(Permission::Read), Rule::all(Permission::Write)],
                vec![]
            ),
            ceiling()
        )
        .unwrap_err(),
        Error::LimitExceeded
    );
    let oversized = exact(Permission::Env, Resource::environment("NAMES").unwrap());
    assert_eq!(
        PermissionManager::new(restricted(vec![oversized.clone()], vec![]), ceiling()).unwrap_err(),
        Error::LimitExceeded
    );
    let manager = PermissionManager::new(Policy::default(), ceiling()).unwrap();
    assert_eq!(manager.grant(oversized), Err(Error::LimitExceeded));
    manager
        .grant(exact(
            Permission::Env,
            Resource::environment("NAME").unwrap(),
        ))
        .unwrap();
    assert_eq!(
        manager.grant(Rule::all(Permission::Read)),
        Err(Error::LimitExceeded)
    );
    let unrestricted = PermissionManager::new(Policy::unrestricted(), ceiling()).unwrap();
    unrestricted.revoke(Rule::all(Permission::Read)).unwrap();
    assert_eq!(
        unrestricted.revoke(Rule::all(Permission::Write)),
        Err(Error::LimitExceeded)
    );
    assert_eq!(unrestricted.snapshot().unwrap().revocations.len(), 1);
}
