use scr_runtime::{
    PermissionConfig, PermissionPrompt, PermissionPromptChoice as Choice, PermissionPromptRequest,
    Runtime, RuntimeOptions, Value,
    permissions::{Limits, Permission, PermissionManager, Policy, Resource, Rule, Scope},
};
use std::sync::{Arc, Mutex, atomic::AtomicBool};
struct Host {
    calls: Mutex<Vec<Rule>>,
    choice: Choice,
    revoke: Option<PermissionManager>,
}
impl PermissionPrompt for Host {
    fn request(&self, request: &PermissionPromptRequest) -> scr_runtime::NativeResult<Choice> {
        self.calls.lock().unwrap().push(request.rule.clone());
        if let Some(manager) = &self.revoke {
            manager.revoke(request.rule.clone()).unwrap();
        }
        Ok(self.choice)
    }
}
fn env(name: &str) -> Rule {
    Rule::new(
        Permission::Env,
        Scope::Exact(Resource::environment(name).unwrap()),
    )
    .unwrap()
}
fn runtime(
    policy: Policy,
    ceiling: Policy,
    choice: Choice,
) -> (Runtime, Arc<Host>, PermissionManager) {
    let manager = PermissionManager::new(policy, ceiling).unwrap();
    let host = Arc::new(Host {
        calls: Mutex::new(vec![]),
        choice,
        revoke: None,
    });
    let mut options = RuntimeOptions::default();
    options.context.environment.clear();
    options
        .context
        .environment
        .insert("PUBLIC".into(), "value".into());
    options
        .context
        .environment
        .insert("PRIVATE".into(), "secret".into());
    options.context.permissions =
        PermissionConfig::from_manager(manager.clone()).with_prompt_service(host.clone(), None);
    let mut rt = Runtime::with_options(options);
    scr_stdlib::register(&mut rt).unwrap();
    (rt, host, manager)
}
fn run(rt: &mut Runtime, source: &str) {
    rt.execute_source(source, &mut Vec::new()).unwrap();
}
fn restricted(grants: Vec<Rule>, denies: Vec<Rule>) -> Policy {
    Policy::restricted(grants, denies, Limits::default()).unwrap()
}
#[test]
fn inspection_has_no_prompts_and_cannot_self_grant_or_expose_environment_values() {
    let (mut rt, host, manager) = runtime(Policy::default(), Policy::unrestricted(), Choice::Deny);
    run(
        &mut rt,
        "$before=permission_check('env','PUBLIC'); $mode=permission_mode(); $rules=permission_list(); $requested=permission_request('env','PUBLIC'); $after=permission_check('env','PUBLIC');",
    );
    assert_eq!(rt.get_global("before"), Some(&Value::Bool(false)));
    assert_eq!(rt.get_global("after"), Some(&Value::Bool(false)));
    assert_eq!(
        rt.get_global("mode"),
        Some(&Value::String("restricted".into()))
    );
    assert_eq!(host.calls.lock().unwrap().len(), 1);
    assert_eq!(manager.generation(), Some(0));
    let display = format!("{:?}", rt.get_global("rules"));
    assert!(!display.contains("secret"));
    assert!(!display.contains("PUBLIC"));
    for source in [
        "permission_check('unknown');",
        "permission_check('ENV');",
        "permission_request('net','https://user:secret@host/');",
        "permission_revoke('env','NAME=value');",
        "permission_check('run','program');",
        "permission_check('sys','cpu');",
        "permission_list(1);",
        "permission_request('read',null);",
        "permission_check('read','../secret');",
    ] {
        assert!(
            rt.execute_source(source, &mut Vec::new())
                .unwrap_err()
                .message
                .starts_with("TypeError:"),
            "{source}"
        );
    }
    assert_eq!(host.calls.lock().unwrap().len(), 1);
}
#[test]
fn exact_and_category_requests_are_host_authorized_and_checks_mean_all_resources() {
    let (mut rt, host, _) = runtime(Policy::default(), Policy::unrestricted(), Choice::Resource);
    run(
        &mut rt,
        "$ok=permission_request('env','PUBLIC'); $again=permission_request('env','PUBLIC'); $all=permission_check('env'); $value=Env::get('PUBLIC'); $filtered=Env::all();",
    );
    assert_eq!(rt.get_global("ok"), Some(&Value::Bool(true)));
    assert_eq!(rt.get_global("all"), Some(&Value::Bool(false)));
    assert_eq!(rt.get_global("value"), Some(&Value::String("value".into())));
    assert_eq!(host.calls.lock().unwrap().len(), 1);
    assert!(!format!("{:?}", rt.get_global("filtered")).contains("secret"));
    let (mut rt, host, _) = runtime(Policy::default(), Policy::unrestricted(), Choice::Category);
    run(
        &mut rt,
        "$ok=permission_request('env','PUBLIC'); $all=permission_check('env'); $mode=permission_mode();",
    );
    assert_eq!(rt.get_global("all"), Some(&Value::Bool(true)));
    assert_eq!(
        rt.get_global("mode"),
        Some(&Value::String("selective".into()))
    );
    assert_eq!(host.calls.lock().unwrap().len(), 1);
}
#[test]
fn startup_denies_host_ceilings_and_unavailable_hosts_never_prompt_or_grant() {
    let (mut rt, host, _) = runtime(
        restricted(vec![], vec![env("PRIVATE")]),
        restricted(vec![env("PUBLIC")], vec![]),
        Choice::Category,
    );
    run(
        &mut rt,
        "$denied=permission_request('env','PRIVATE'); $outside=permission_request('net'); $category=permission_request('env'); $ffi=permission_request('ffi');",
    );
    for key in ["denied", "outside", "category", "ffi"] {
        assert_eq!(rt.get_global(key), Some(&Value::Bool(false)));
    }
    assert!(host.calls.lock().unwrap().is_empty());
    let mut options = RuntimeOptions::default();
    options.context.permissions = PermissionConfig::from_manager(PermissionManager::default());
    let mut rt = Runtime::with_options(options);
    scr_stdlib::register(&mut rt).unwrap();
    run(&mut rt, "$ok=permission_request('env','PUBLIC');");
    assert_eq!(rt.get_global("ok"), Some(&Value::Bool(false)));
}
#[test]
fn revocation_reduces_startup_and_unrestricted_authority_and_is_monotonic() {
    let (mut rt, host, _) = runtime(
        restricted(vec![env("PUBLIC")], vec![]),
        Policy::unrestricted(),
        Choice::Category,
    );
    run(
        &mut rt,
        "permission_revoke('env','PUBLIC'); $ok=permission_check('env','PUBLIC'); $again=permission_request('env','PUBLIC'); $mode=permission_mode();",
    );
    assert_eq!(rt.get_global("ok"), Some(&Value::Bool(false)));
    assert_eq!(rt.get_global("again"), Some(&Value::Bool(false)));
    assert_eq!(
        rt.get_global("mode"),
        Some(&Value::String("restricted".into()))
    );
    assert!(host.calls.lock().unwrap().is_empty());
    let (mut rt, host, _) = runtime(
        Policy::unrestricted(),
        Policy::unrestricted(),
        Choice::Category,
    );
    run(
        &mut rt,
        "$before=permission_mode(); permission_revoke('env','PRIVATE'); $after=permission_mode(); $public=permission_check('env','PUBLIC'); $private=permission_check('env','PRIVATE'); $all=permission_check('env'); $net=permission_check('net');",
    );
    assert_eq!(
        rt.get_global("before"),
        Some(&Value::String("unrestricted".into()))
    );
    assert_eq!(
        rt.get_global("after"),
        Some(&Value::String("selective".into()))
    );
    assert_eq!(rt.get_global("public"), Some(&Value::Bool(true)));
    assert_eq!(rt.get_global("private"), Some(&Value::Bool(false)));
    assert_eq!(rt.get_global("all"), Some(&Value::Bool(false)));
    assert_eq!(rt.get_global("net"), Some(&Value::Bool(true)));
    assert!(host.calls.lock().unwrap().is_empty());
}
#[test]
fn pending_approval_cannot_survive_reduction_or_cancellation_and_forks_have_no_prompt() {
    let manager = PermissionManager::default();
    let host = Arc::new(Host {
        calls: Mutex::new(vec![]),
        choice: Choice::Resource,
        revoke: Some(manager.clone()),
    });
    let permissions =
        PermissionConfig::from_manager(manager.clone()).with_prompt_service(host.clone(), None);
    assert!(!permissions.request_permission(env("PUBLIC")).unwrap());
    assert!(manager.snapshot().unwrap().execution_grants.is_empty());
    let manager = PermissionManager::default();
    let cancelled = Arc::new(AtomicBool::new(true));
    let permissions =
        PermissionConfig::from_manager(manager).with_prompt_service(host.clone(), Some(cancelled));
    assert_eq!(
        permissions
            .request_permission(env("PUBLIC"))
            .unwrap_err()
            .kind,
        "Interrupted"
    );
    assert!(
        !permissions
            .fork()
            .unwrap()
            .request_permission(env("PUBLIC"))
            .unwrap()
    );
    assert_eq!(host.calls.lock().unwrap().len(), 1);
}
#[test]
#[cfg(unix)]
fn approved_regular_file_scope_is_pinned_and_revocation_preserves_other_broad_resources() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::write(root.join("allowed"), "data").unwrap();
    std::fs::write(root.join("blocked"), "secret").unwrap();
    let (mut rt, host, _) = runtime(Policy::default(), Policy::unrestricted(), Choice::Resource);
    rt.set_global(
        "path",
        Value::String(root.join("allowed").to_str().unwrap().into()),
    )
    .unwrap();
    run(
        &mut rt,
        "$data=File::read($path); $checked=permission_check('read',$path);",
    );
    assert_eq!(rt.get_global("data"), Some(&Value::String("data".into())));
    assert_eq!(host.calls.lock().unwrap().len(), 1);
    assert_eq!(
        host.calls.lock().unwrap()[0].scope(),
        &Scope::Exact(Resource::Path(
            scr_runtime::permissions::PathResource::new(root.join("allowed")).unwrap()
        ))
    );
    let (mut rt, _, _) = runtime(Policy::unrestricted(), Policy::unrestricted(), Choice::Deny);
    rt.set_global(
        "allowed",
        Value::String(root.join("allowed").to_str().unwrap().into()),
    )
    .unwrap();
    rt.set_global(
        "blocked",
        Value::String(root.join("blocked").to_str().unwrap().into()),
    )
    .unwrap();
    run(
        &mut rt,
        "permission_revoke('read',$blocked); $data=File::read($allowed);",
    );
    assert_eq!(rt.get_global("data"), Some(&Value::String("data".into())));
    let err = rt
        .execute_source("File::read($blocked);", &mut Vec::new())
        .unwrap_err();
    assert!(err.message.starts_with("PermissionError:"));
}
#[test]
fn list_output_exact_budget_and_plus_one_include_descriptors_and_slots() {
    let (mut rt, _, _) = runtime(
        restricted(vec![env("PUBLIC")], vec![env("PRIVATE")]),
        Policy::unrestricted(),
        Choice::Deny,
    );
    run(&mut rt, "$list=permission_list();");
    fn size(value: &Value) -> usize {
        std::mem::size_of::<Value>()
            + match value {
                Value::String(s) => s.len(),
                Value::List(xs) => xs.iter().map(size).sum(),
                Value::Map(xs) => xs
                    .iter()
                    .map(|(key, v)| MapKeyBytes::key(key) + size(v))
                    .sum(),
                _ => 0,
            }
    }
    struct MapKeyBytes;
    impl MapKeyBytes {
        fn key(k: &scr_runtime::MapKey) -> usize {
            scr_runtime::MapKey::LOGICAL_BYTES
                + match k {
                    scr_runtime::MapKey::String(s) => s.len(),
                    _ => 0,
                }
        }
    }
    let bytes = size(rt.get_global("list").unwrap());
    for (limit, ok) in [(bytes, true), (bytes - 1, false)] {
        let mut options = RuntimeOptions {
            max_value_bytes: Some(limit),
            ..Default::default()
        };
        options.context.permissions = PermissionConfig::from_manager(
            PermissionManager::new(
                restricted(vec![env("PUBLIC")], vec![env("PRIVATE")]),
                Policy::unrestricted(),
            )
            .unwrap(),
        );
        let mut rt = Runtime::with_options(options);
        scr_stdlib::register(&mut rt).unwrap();
        assert_eq!(
            rt.execute_source("$list=permission_list();", &mut Vec::new())
                .is_ok(),
            ok
        );
    }
}

#[test]
fn concurrent_requests_debounce_and_cancelled_approvals_do_not_add_grants() {
    let manager = PermissionManager::default();
    let host = Arc::new(Host {
        calls: Mutex::new(vec![]),
        choice: Choice::Resource,
        revoke: None,
    });
    let permissions =
        PermissionConfig::from_manager(manager.clone()).with_prompt_service(host.clone(), None);
    let a = permissions.clone();
    let b = permissions;
    let one = std::thread::spawn(move || a.request_permission(env("PUBLIC")).unwrap());
    let two = std::thread::spawn(move || b.request_permission(env("PUBLIC")).unwrap());
    assert!(one.join().unwrap());
    assert!(two.join().unwrap());
    assert_eq!(host.calls.lock().unwrap().len(), 1);
    struct Cancel(Arc<AtomicBool>);
    impl PermissionPrompt for Cancel {
        fn request(&self, _: &PermissionPromptRequest) -> scr_runtime::NativeResult<Choice> {
            self.0.store(true, std::sync::atomic::Ordering::Relaxed);
            Ok(Choice::Resource)
        }
    }
    let flag = Arc::new(AtomicBool::new(false));
    let manager = PermissionManager::default();
    let permissions = PermissionConfig::from_manager(manager.clone())
        .with_prompt_service(Arc::new(Cancel(flag.clone())), Some(flag));
    assert_eq!(
        permissions
            .request_permission(env("PRIVATE"))
            .unwrap_err()
            .kind,
        "Interrupted"
    );
    assert!(manager.snapshot().unwrap().execution_grants.is_empty());
}

#[test]
fn declined_requests_debounce_without_revoking_existing_narrow_grants() {
    let manager = PermissionManager::new(
        restricted(vec![env("PUBLIC")], vec![]),
        Policy::unrestricted(),
    )
    .unwrap();
    let host = Arc::new(Host {
        calls: Mutex::new(vec![]),
        choice: Choice::Deny,
        revoke: None,
    });
    let permissions =
        PermissionConfig::from_manager(manager.clone()).with_prompt_service(host.clone(), None);
    for _ in 0..2 {
        assert!(
            !permissions
                .request_permission(Rule::all(Permission::Env))
                .unwrap()
        );
    }
    assert!(permissions.check_permission(&env("PUBLIC")));
    assert_eq!(host.calls.lock().unwrap().len(), 1);
    assert!(manager.snapshot().unwrap().revocations.is_empty());
    for n in 0..63 {
        assert!(
            !permissions
                .request_permission(env(&format!("DENIED_{n}")))
                .unwrap()
        );
    }
    assert_eq!(host.calls.lock().unwrap().len(), 64);
    assert!(!permissions.request_permission(env("PLUS_ONE")).unwrap());
    assert_eq!(host.calls.lock().unwrap().len(), 64);
    manager.grant(env("PLUS_ONE")).unwrap();
    assert!(permissions.request_permission(env("PLUS_ONE")).unwrap());
}

#[test]
#[cfg(unix)]
fn later_file_approvals_cannot_replace_an_existing_pinned_directory() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let selected = root.join("selected");
    std::fs::create_dir(&selected).unwrap();
    std::fs::write(selected.join("one"), "one").unwrap();
    std::fs::write(selected.join("two"), "original").unwrap();
    let (mut rt, host, _) = runtime(Policy::default(), Policy::unrestricted(), Choice::Resource);
    rt.set_global(
        "one",
        Value::String(selected.join("one").to_str().unwrap().into()),
    )
    .unwrap();
    rt.set_global(
        "two",
        Value::String(selected.join("two").to_str().unwrap().into()),
    )
    .unwrap();
    run(&mut rt, "$one_value=File::read($one);");
    std::fs::rename(&selected, root.join("retained")).unwrap();
    std::fs::create_dir(&selected).unwrap();
    std::fs::write(selected.join("two"), "replacement").unwrap();
    run(&mut rt, "$two_value=File::read($two);");
    assert_eq!(
        rt.get_global("two_value"),
        Some(&Value::String("original".into()))
    );
    assert_eq!(host.calls.lock().unwrap().len(), 2);
}
