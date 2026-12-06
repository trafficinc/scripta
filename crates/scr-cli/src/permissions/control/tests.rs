use super::*;
#[cfg(unix)]
use scr_runtime::permissions::PathResource;
use scr_runtime::{
    Runtime, Value,
    permissions::{Decision, DenialReason, Limits, PermissionManager, Policy, Resource, Scope},
};
use std::sync::{Barrier, atomic::AtomicUsize};
fn env(name: &str) -> Rule {
    Rule::new(
        Permission::Env,
        Scope::Exact(Resource::environment(name).unwrap()),
    )
    .unwrap()
}
fn factory(grants: Vec<Rule>, denies: Vec<Rule>) -> Factory {
    Factory {
        base: PermissionConfig::from_manager(
            PermissionManager::new(
                Policy::restricted(grants, denies, Limits::default()).unwrap(),
                Policy::unrestricted(),
            )
            .unwrap(),
        ),
        audit: None,
        script: PathBuf::from("controller.scripta"),
        no_prompt: false,
        web: false,
    }
}
struct Host {
    calls: AtomicUsize,
    pause: Option<(Arc<Barrier>, Arc<Barrier>)>,
}
impl PermissionPrompt for Host {
    fn request(&self, _: &PermissionPromptRequest) -> NativeResult<Choice> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        if let Some((enter, leave)) = &self.pause {
            enter.wait();
            leave.wait();
        }
        Ok(Choice::Resource)
    }
}
fn connect(
    factory: &Factory,
    service: Option<Arc<dyn PermissionPrompt>>,
) -> (scr_web::ExecutionControlLease, RuntimeOptions) {
    let lease = factory.begin_authorized(&factory.script, service).unwrap();
    let mut options = RuntimeOptions::default();
    options.context.permissions = factory.base.fork().unwrap();
    install(&lease.startup, &mut options).unwrap();
    (lease, options)
}
fn until(mut predicate: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while !predicate() {
        assert!(Instant::now() < deadline, "control update timed out");
        thread::sleep(Duration::from_millis(5));
    }
}
#[test]
fn executions_keep_grants_and_reductions_private_but_observe_parent_reductions() {
    let f = factory(vec![Rule::all(Permission::Sys)], vec![]);
    let host = Arc::new(Host {
        calls: AtomicUsize::new(0),
        pause: None,
    });
    let (one, a) = connect(&f, Some(host.clone()));
    let (two, b) = connect(&f, Some(host.clone()));
    let ka: Bootstrap = serde_json::from_slice(&one.startup).unwrap();
    let kb: Bootstrap = serde_json::from_slice(&two.startup).unwrap();
    assert_ne!(ka.execution, kb.execution);
    assert!(
        a.context
            .permissions
            .request_permission(env("PUBLIC"))
            .unwrap()
    );
    assert!(!b.context.permissions.check_permission(&env("PUBLIC")));
    a.context
        .permissions
        .revoke_permission(env("PUBLIC"))
        .unwrap();
    assert!(
        b.context
            .permissions
            .request_permission(env("PUBLIC"))
            .unwrap()
    );
    assert!(!a.context.permissions.check_permission(&env("PUBLIC")));
    assert_eq!(host.calls.load(Ordering::Relaxed), 2);
    f.base
        .revoke_permission(Rule::all(Permission::Sys))
        .unwrap();
    until(|| {
        !a.context
            .permissions
            .check_permission(&Rule::all(Permission::Sys))
            && !b
                .context
                .permissions
                .check_permission(&Rule::all(Permission::Sys))
    });
    assert!(b.context.permissions.check_permission(&env("PUBLIC")));
    drop(one);
    until(|| a.context.permissions.manager().generation().is_none());
    assert!(b.context.permissions.check_permission(&env("PUBLIC")));
    drop(two);
}
#[test]
fn parent_revoke_rejects_pending_approval_and_disconnect_interrupts_execution() {
    let f = factory(vec![], vec![]);
    let entered = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    let host = Arc::new(Host {
        calls: AtomicUsize::new(0),
        pause: Some((entered.clone(), release.clone())),
    });
    let (lease, options) = connect(&f, Some(host));
    let config = options.context.permissions.clone();
    let task = config.clone();
    let waiting = thread::spawn(move || task.request_permission(env("PUBLIC")).unwrap());
    entered.wait();
    f.base.revoke_permission(env("PUBLIC")).unwrap();
    until(|| {
        matches!(
            config.manager().authorize_rule(&env("PUBLIC")),
            Decision::Denied(DenialReason::Revoked)
        )
    });
    release.wait();
    assert!(!waiting.join().unwrap());
    assert!(
        config
            .manager()
            .snapshot()
            .unwrap()
            .execution_grants
            .is_empty()
    );
    let flag = options.interrupt_flag.clone().unwrap();
    drop(lease);
    until(|| flag.load(Ordering::Acquire));
    assert!(config.manager().generation().is_none());
}
#[test]
fn parent_policy_still_rejects_requests_from_a_weaker_or_forged_worker_view() {
    let f = factory(vec![], vec![env("SECRET")]);
    let host = Arc::new(Host {
        calls: AtomicUsize::new(0),
        pause: None,
    });
    let lease = f.begin_authorized(&f.script, Some(host.clone())).unwrap();
    let mut options = RuntimeOptions::default();
    options.context.permissions = PermissionConfig::from_manager(PermissionManager::default());
    install(&lease.startup, &mut options).unwrap();
    assert!(
        !options
            .context
            .permissions
            .request_permission(env("SECRET"))
            .unwrap()
    );
    assert_eq!(host.calls.load(Ordering::Relaxed), 0);
    assert!(
        !options
            .context
            .permissions
            .request_permission(Rule::all(Permission::Ffi))
            .unwrap()
    );
    drop(lease);
}
#[test]
#[cfg(unix)]
fn parent_reduction_blocks_buffered_file_reads_and_owned_cleanup_survives() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    std::fs::write(root.join("data"), "one\ntwo\n").unwrap();
    let f = factory(
        vec![
            Rule::new(
                Permission::Read,
                Scope::Tree(PathResource::new(&root).unwrap()),
            )
            .unwrap(),
        ],
        vec![],
    );
    let (lease, options) = connect(&f, None);
    let config = options.context.permissions.clone();
    let mut runtime = Runtime::with_options(options);
    scr_stdlib::register(&mut runtime).unwrap();
    runtime
        .set_global(
            "path",
            Value::String(root.join("data").to_str().unwrap().into()),
        )
        .unwrap();
    runtime
        .execute_source(
            "$file=File::openLines($path);$one=File::readLine($file);",
            &mut Vec::new(),
        )
        .unwrap();
    f.base
        .revoke_permission(Rule::all(Permission::Read))
        .unwrap();
    until(|| {
        !config.check_permission(&Rule::all(Permission::Read))
            && matches!(
                config.manager().authorize_rule(
                    &Rule::new(
                        Permission::Read,
                        Scope::Exact(Resource::Path(
                            PathResource::new(root.join("data")).unwrap()
                        ))
                    )
                    .unwrap()
                ),
                Decision::Denied(DenialReason::Revoked)
            )
    });
    let error = runtime
        .execute_source("File::readLine($file);", &mut Vec::new())
        .unwrap_err();
    assert!(error.message.starts_with("PermissionError:"));
    runtime
        .execute_source("File::close($file);", &mut Vec::new())
        .unwrap();
    drop(lease);
}
#[test]
#[cfg(unix)]
fn imported_file_roots_cannot_be_retargeted_between_parent_approval_and_child_use() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let selected = root.join("selected");
    std::fs::create_dir(&selected).unwrap();
    let parent = PermissionConfig::from_manager(PermissionManager::default());
    let rule = Rule::new(
        Permission::Read,
        Scope::Exact(Resource::Path(
            PathResource::new(selected.join("data")).unwrap(),
        )),
    )
    .unwrap();
    let roots = parent.prepare_permission_roots(&rule).unwrap();
    std::fs::rename(&selected, root.join("retained")).unwrap();
    std::fs::create_dir(&selected).unwrap();
    let child = PermissionConfig::from_manager(PermissionManager::default());
    assert!(child.install_permission_roots(&roots).is_err());
    assert!(!child.check_permission(&rule));
}
#[test]
fn frame_bounds_authentication_and_replayed_sequences_fail_closed() {
    let f = factory(vec![], vec![]);
    let host = Arc::new(Host {
        calls: AtomicUsize::new(0),
        pause: None,
    });
    let lease = f.begin_authorized(&f.script, Some(host.clone())).unwrap();
    let b: Bootstrap = serde_json::from_slice(&lease.startup).unwrap();
    let mut wrong_token = b.token;
    wrong_token[0] ^= 1;
    let mut bad = Frames::new(TcpStream::connect(b.address).unwrap(), 1024).unwrap();
    bad.send(&ToParent::Hello {
        execution: b.execution,
        token: wrong_token,
    })
    .unwrap();
    until(|| bad.read::<ToChild>().is_err());
    let mut valid = Frames::new(TcpStream::connect(b.address).unwrap(), MAX).unwrap();
    valid
        .send(&ToParent::Hello {
            execution: b.execution,
            token: b.token,
        })
        .unwrap();
    until(|| matches!(valid.read::<ToChild>(), Ok(Some(ToChild::Update { .. }))));
    valid
        .send(&ToParent::Ask {
            sequence: 2,
            rule: RuleData::new(&env("PUBLIC")).unwrap(),
        })
        .unwrap();
    until(|| valid.read::<ToChild>().is_err());
    assert_eq!(host.calls.load(Ordering::Relaxed), 0);
    let rule = RuleData::new(&env("PUBLIC")).unwrap();
    let exact = ToParent::Reduce {
        sequence: 1,
        revoked: vec![rule.clone(); 1024],
    };
    let bytes = encode(&exact).unwrap();
    assert!(serde_json::from_slice::<ToParent>(&bytes).is_ok());
    let excess = ToParent::Reduce {
        sequence: 1,
        revoked: vec![rule; 1025],
    };
    assert!(serde_json::from_slice::<ToParent>(&encode(&excess).unwrap()).is_err());
    assert!(serde_json::from_slice::<ToParent>(br#"{"kind":"Ask","sequence":1,"rule":{"category":"env","scope":"all","resource":null},"allowed":true}"#).is_err());
}

#[test]
fn no_prompt_overrides_the_host_service() {
    let mut f = factory(vec![], vec![]);
    f.no_prompt = true;
    let host = Arc::new(Host {
        calls: AtomicUsize::new(0),
        pause: None,
    });
    let (_lease, options) = connect(&f, Some(host.clone()));
    assert!(
        !options
            .context
            .permissions
            .request_permission(env("PUBLIC"))
            .unwrap()
    );
    assert_eq!(host.calls.load(Ordering::Relaxed), 0);
}

#[test]
fn partial_frames_survive_timeouts_and_oversized_headers_are_rejected() {
    use std::io::Write;
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let mut writer = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let mut reader = Frames::new(listener.accept().unwrap().0, 1024).unwrap();
    let bytes = encode(&ToParent::Hello {
        execution: [1; 16],
        token: [2; 32],
    })
    .unwrap();
    let prefix = (bytes.len() as u32).to_be_bytes();
    writer.write_all(&prefix[..2]).unwrap();
    assert!(reader.read::<ToParent>().unwrap().is_none());
    assert!(reader.read::<ToParent>().unwrap().is_none());
    writer.write_all(&prefix[2..]).unwrap();
    writer.write_all(&bytes).unwrap();
    until(|| matches!(reader.read::<ToParent>(), Ok(Some(ToParent::Hello { .. }))));
    writer.write_all(&1025u32.to_be_bytes()).unwrap();
    until(|| reader.read::<ToParent>().is_err());
}

#[test]
fn parent_disconnect_stops_a_running_pure_loop() {
    let f = factory(vec![], vec![]);
    let (lease, options) = connect(&f, None);
    let entered = Arc::new(Barrier::new(2));
    let ready = entered.clone();
    let task = thread::spawn(move || {
        let mut runtime = Runtime::with_options(options);
        ready.wait();
        runtime
            .execute_source("while (true) {}", &mut Vec::new())
            .unwrap_err()
    });
    entered.wait();
    drop(lease);
    let error = task.join().unwrap();
    assert!(error.message.contains("interrupt"), "{}", error.message);
}

#[test]
fn parent_reduction_blocks_cached_socket_writes_but_close_remains_available() {
    let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
    let f = factory(vec![Rule::all(Permission::Net)], vec![]);
    let (_lease, options) = connect(&f, None);
    let config = options.context.permissions.clone();
    let mut runtime = Runtime::with_options(options);
    scr_stdlib::register(&mut runtime).unwrap();
    runtime
        .set_global(
            "url",
            Value::String(format!("tcp://{}", listener.local_addr().unwrap())),
        )
        .unwrap();
    runtime
        .execute_source("$socket=Stream::open($url);", &mut Vec::new())
        .unwrap();
    let (_peer, _) = listener.accept().unwrap();
    f.base
        .revoke_permission(Rule::all(Permission::Net))
        .unwrap();
    until(|| !config.check_permission(&Rule::all(Permission::Net)));
    let error = runtime
        .execute_source(
            "Stream::write($socket,Bytes::encodeUtf8('x'));",
            &mut Vec::new(),
        )
        .unwrap_err();
    assert!(
        error.message.starts_with("PermissionError:"),
        "{}",
        error.message
    );
    runtime
        .execute_source("Stream::close($socket);", &mut Vec::new())
        .unwrap();
}

#[test]
fn controlled_child_fixture() {
    if std::env::var("SCR_CONTROL_CHILD").as_deref() == Ok("sleep") {
        thread::sleep(Duration::from_secs(10));
    }
}

#[test]
fn parent_run_reduction_preserves_owned_child_cleanup_and_rejects_foreign_handles() {
    let f = factory(
        vec![
            Rule::all(Permission::Run),
            Rule::all(Permission::Env),
            Rule::all(Permission::Sys),
        ],
        vec![],
    );
    let (_lease, options) = connect(&f, None);
    let config = options.context.permissions.clone();
    let mut runtime = Runtime::with_options(options);
    scr_stdlib::register(&mut runtime).unwrap();
    runtime
        .set_global(
            "program",
            Value::String(std::env::current_exe().unwrap().to_str().unwrap().into()),
        )
        .unwrap();
    runtime.execute_source("Env::set('SCR_CONTROL_CHILD','sleep'); $child=Process::spawn($program,['--exact','permissions::control::tests::controlled_child_fixture']); $pid=$child->pid;", &mut Vec::new()).unwrap();
    let child = runtime.get_global("child").unwrap().clone();
    let mut foreign = Runtime::new();
    scr_stdlib::register(&mut foreign).unwrap();
    foreign.set_global("child", child).unwrap();
    assert!(
        foreign
            .execute_source("Process::kill($child);", &mut Vec::new())
            .is_err()
    );
    f.base
        .revoke_permission(Rule::all(Permission::Run))
        .unwrap();
    until(|| !config.check_permission(&Rule::all(Permission::Run)));
    let error = runtime
        .execute_source("Process::poll($child);", &mut Vec::new())
        .unwrap_err();
    assert!(
        error.message.starts_with("PermissionError:"),
        "{}",
        error.message
    );
    runtime
        .execute_source(
            "Process::kill($child); $alive=Process::exists($pid);",
            &mut Vec::new(),
        )
        .unwrap();
    assert_eq!(runtime.get_global("alive"), Some(&Value::Bool(false)));
}

#[test]
#[cfg(feature = "sqlite")]
fn parent_db_reduction_reaches_existing_sessions_and_disconnect_cancels_native_sql() {
    let f = factory(vec![Rule::all(Permission::Db)], vec![]);
    let (lease, options) = connect(&f, None);
    let config = options.context.permissions.clone();
    let mut runtime = Runtime::with_options(options);
    scr_ext_sqlite::register_with_options(
        &mut runtime,
        scr_ext_sqlite::SqliteOptions {
            max_steps: usize::MAX,
            statement_timeout: Duration::from_secs(30),
            ..Default::default()
        },
    )
    .unwrap();
    runtime
        .execute_source("$db=Sqlite::open(':memory:');", &mut Vec::new())
        .unwrap();
    f.base.revoke_permission(Rule::all(Permission::Db)).unwrap();
    until(|| !config.check_permission(&Rule::all(Permission::Db)));
    let error = runtime
        .execute_source("Sqlite::query($db,'SELECT 1');", &mut Vec::new())
        .unwrap_err();
    assert!(
        error.message.starts_with("PermissionError:"),
        "{}",
        error.message
    );
    runtime
        .execute_source("Sqlite::close($db);", &mut Vec::new())
        .unwrap();
    drop(lease);

    let f = factory(vec![Rule::all(Permission::Db)], vec![]);
    let (lease, options) = connect(&f, None);
    let mut runtime = Runtime::with_options(options);
    scr_ext_sqlite::register_with_options(
        &mut runtime,
        scr_ext_sqlite::SqliteOptions {
            max_steps: usize::MAX,
            statement_timeout: Duration::from_secs(30),
            ..Default::default()
        },
    )
    .unwrap();
    runtime
        .execute_source("$db=Sqlite::open(':memory:');", &mut Vec::new())
        .unwrap();
    let parent = thread::spawn(move || {
        thread::sleep(Duration::from_millis(30));
        drop(lease);
    });
    let mut output = Vec::new();
    let error = runtime.execute_source("try { Sqlite::query($db,'WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<1000000000) SELECT sum(x) FROM n'); } catch ($e) { echo 'caught'; }", &mut output).unwrap_err();
    parent.join().unwrap();
    assert!(error.message.contains("interrupt"), "{}", error.message);
    assert!(output.is_empty());
}
