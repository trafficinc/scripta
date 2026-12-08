use super::*;

fn returned(event: Event) -> InvocationResult {
    match event {
        Event::Returned(result) => result,
        Event::Suspended(_) => panic!("expected completion"),
    }
}

fn suspended(event: Event) -> Value {
    match event {
        Event::Suspended(value) => value,
        Event::Returned(result) => panic!("expected suspension, got {result:?}"),
    }
}

fn assert_terminal(fiber: &mut Fiber<'_, '_>, status: Status) {
    assert_eq!(fiber.status(), status);
    assert_eq!(fiber.start().err().unwrap().status, status);
    assert_eq!(fiber.resume(Value::Null).err().unwrap().status, status);
    assert_eq!(fiber.throw("late").err().unwrap().status, status);
    assert_eq!(fiber.cancel().unwrap_err().status, status);
}

#[test]
fn checked_start_resume_and_completion_preserve_messages() {
    let (mut owner, shared, root) = setup(
        "function work($n){$a=Probe::suspend($n);$b=Probe::suspend($a);return $b;}",
        RuntimeOptions::default(),
        1,
        true,
    );
    let work = owner.get_callable("work").unwrap();
    scope(
        &mut owner,
        &root,
        work,
        &[Value::Int(7)],
        &mut stack(),
        |mut fiber| {
            assert_eq!(fiber.status(), Status::New);
            assert_eq!(fiber.resume(Value::Null).err().unwrap().status, Status::New);
            assert_eq!(fiber.throw("early").err().unwrap().status, Status::New);
            assert_eq!(suspended(fiber.start().unwrap()), Value::Int(7));
            assert_eq!(fiber.status(), Status::Suspended);
            assert_eq!(fiber.start().err().unwrap().status, Status::Suspended);
            assert_eq!(
                suspended(fiber.resume(Value::String("é".into())).unwrap()),
                Value::String("é".into())
            );
            let message = Value::list(vec![Value::Int(1), Value::Bool(true)]);
            assert_eq!(
                returned(fiber.resume(message.clone()).unwrap()).unwrap(),
                message
            );
            assert_terminal(&mut fiber, Status::Completed);
        },
    )
    .unwrap();
    shared.restore(&mut owner);
    assert_eq!(owner.environments.cursor.active, [0]);
}

#[test]
fn thrown_resume_is_catchable_and_preserves_failed_assignment() {
    let (mut owner, shared, root) = setup(
        "function work(){ $saved=7;try{$saved=Probe::suspend(1);}catch(ProbeError $e){}finally{echo 'done';}return $saved;}",
        RuntimeOptions::default(),
        1,
        true,
    );
    let work = owner.get_callable("work").unwrap();
    scope(&mut owner, &root, work, &[], &mut stack(), |mut fiber| {
        assert_eq!(suspended(fiber.start().unwrap()), Value::Int(1));
        assert_eq!(
            returned(fiber.throw("injected").unwrap()).unwrap(),
            Value::Int(7)
        );
        assert_terminal(&mut fiber, Status::Completed);
    })
    .unwrap();
    assert_eq!(&*shared.bytes.borrow(), b"done");
    shared.restore(&mut owner);
}

#[test]
fn script_failures_and_exit_keep_original_control_signals() {
    for (body, status) in [
        ("throw new Error('failure');", Status::Failed),
        ("exit 23;", Status::Exited(23)),
    ] {
        let (mut owner, shared, root) = setup(
            &format!("function work(){{Probe::suspend(1);{body}}}"),
            RuntimeOptions::default(),
            1,
            true,
        );
        let work = owner.get_callable("work").unwrap();
        scope(&mut owner, &root, work, &[], &mut stack(), |mut fiber| {
            suspended(fiber.start().unwrap());
            let error = returned(fiber.resume(Value::Null).unwrap()).unwrap_err();
            if status == Status::Failed {
                assert_eq!(error.exception_kind(), Some("Error"));
                assert!(error.diagnostic().is_some());
            } else {
                assert_eq!(error.exit_code(), Some(23));
                assert!(error.diagnostic().is_none());
            }
            assert_terminal(&mut fiber, status);
        })
        .unwrap();
        shared.restore(&mut owner);
    }
}

#[test]
fn cancelling_new_fiber_does_not_execute_script() {
    let (mut owner, shared, root) = setup(
        "function work(){echo 'unexpected';return 1;}",
        RuntimeOptions::default(),
        1,
        true,
    );
    let work = owner.get_callable("work").unwrap();
    scope(&mut owner, &root, work, &[], &mut stack(), |mut fiber| {
        fiber.cancel().unwrap();
        assert_terminal(&mut fiber, Status::Cancelled);
    })
    .unwrap();
    assert!(shared.bytes.borrow().is_empty());
    assert_eq!(shared.transfers.get(), 0);
    shared.restore(&mut owner);
}

#[test]
fn cancellation_and_scope_drop_unwind_before_world_restoration() {
    for action in ["cancel", "drop", "forget", "host-unwind"] {
        let (mut owner, shared, root) = setup(
            "function work(){try{$local=19;Probe::suspend($local);}finally{echo 'script-finally';}}",
            RuntimeOptions::default(),
            1,
            true,
        );
        let work = owner.get_callable("work").unwrap();
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            scope(&mut owner, &root, work, &[], &mut stack(), |mut fiber| {
                assert_eq!(suspended(fiber.start().unwrap()), Value::Int(19));
                match action {
                    "cancel" => {
                        fiber.cancel().unwrap();
                        assert_terminal(&mut fiber, Status::Cancelled);
                    }
                    "forget" => std::mem::forget(fiber),
                    "host-unwind" => panic!("host leaves scope"),
                    _ => drop(fiber),
                }
            })
            .unwrap();
        }));
        assert_eq!(result.is_err(), action == "host-unwind");
        shared.collect_idle();
        assert_eq!(shared.state.borrow().carrier.environments.live, 1);
        assert!(shared.bytes.borrow().is_empty());
        shared.restore(&mut owner);
        assert!(owner.execution.stack.is_empty());
        assert_eq!(owner.environments.cursor.active, [0]);
    }
}

#[test]
fn cancelling_older_fiber_keeps_parked_peer_roots_alive() {
    let (mut owner, shared, root) = setup(
        "function work($n){$read=function(){return $n;};Probe::suspend($n);Probe::collect();return $read();}",
        RuntimeOptions::default(),
        2,
        true,
    );
    let work = owner.get_callable("work").unwrap();
    let peer = shared.admit().unwrap();
    let mut other = Runtime::new();
    scope(
        &mut owner,
        &root,
        work.clone(),
        &[Value::Int(11)],
        &mut stack(),
        |mut a| {
            assert_eq!(suspended(a.start().unwrap()), Value::Int(11));
            scope(
                &mut other,
                &peer,
                work,
                &[Value::Int(29)],
                &mut stack(),
                |mut b| {
                    assert_eq!(suspended(b.start().unwrap()), Value::Int(29));
                    a.cancel().unwrap();
                    shared.collect_idle();
                    assert_eq!(
                        returned(b.resume(Value::Null).unwrap()).unwrap(),
                        Value::Int(29)
                    );
                },
            )
            .unwrap();
        },
    )
    .unwrap();
    drop(peer);
    shared.collect_idle();
    assert_eq!(shared.state.borrow().carrier.environments.live, 1);
    shared.restore(&mut owner);
}

#[test]
fn global_interruption_is_distinct_from_local_cancellation() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let flag = Arc::new(AtomicBool::new(false));
    let (mut owner, shared, root) = setup(
        "function work(){Probe::suspend(1);return 42;}",
        RuntimeOptions {
            interrupt_flag: Some(flag.clone()),
            ..Default::default()
        },
        1,
        true,
    );
    let work = owner.get_callable("work").unwrap();
    scope(&mut owner, &root, work, &[], &mut stack(), |mut fiber| {
        suspended(fiber.start().unwrap());
        flag.store(true, Ordering::Relaxed);
        assert!(
            returned(fiber.resume(Value::Null).unwrap())
                .unwrap_err()
                .is_interrupted()
        );
        assert_terminal(&mut fiber, Status::Interrupted);
    })
    .unwrap();
    shared.restore(&mut owner);
}

#[test]
fn host_panic_poisoning_rejects_reentry_and_releases_roots() {
    let (mut owner, shared, root) = setup(
        "function work(){Probe::suspend(1);Probe::panic();}",
        RuntimeOptions::default(),
        1,
        true,
    );
    owner
        .register(
            "Probe::panic",
            NativeFunction::new(NativeSignature::new(vec![], NativeType::Null), |_, _| {
                panic!("native host panic")
            }),
        )
        .unwrap();
    let work = owner.get_callable("work").unwrap();
    scope(&mut owner, &root, work, &[], &mut stack(), |mut fiber| {
        suspended(fiber.start().unwrap());
        assert!(
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| fiber.resume(Value::Null)))
                .is_err()
        );
        assert_terminal(&mut fiber, Status::Poisoned);
    })
    .unwrap();
    shared.collect_idle();
    assert_eq!(shared.state.borrow().carrier.environments.live, 1);
    shared.restore(&mut owner);
}

#[test]
fn permit_rejects_overlapping_fibers_and_releases_lease_after_scope() {
    let (mut owner, shared, root) = setup(
        "function work(){return 42;}",
        RuntimeOptions::default(),
        1,
        true,
    );
    let work = owner.get_callable("work").unwrap();
    let mut backing = stack();
    scope(
        &mut owner,
        &root,
        work.clone(),
        &[],
        &mut backing,
        |fiber| {
            // Even forgetting an unstarted wrapper must not release its lease
            // while the enclosing coroutine scope can still hold borrowed data.
            std::mem::forget(fiber);
            let error = scope(
                &mut Runtime::new(),
                &root,
                work.clone(),
                &[],
                &mut stack(),
                |_| panic!("duplicate fiber must be rejected before its body"),
            )
            .unwrap_err();
            assert_eq!(error.kind, "ProbeLimitError");
            assert!(root.fiber_active.get());
        },
    )
    .unwrap();
    assert!(!root.fiber_active.get());
    scope(
        &mut owner,
        &root,
        work.clone(),
        &[],
        &mut backing,
        |mut fiber| {
            assert_eq!(returned(fiber.start().unwrap()).unwrap(), Value::Int(42));
        },
    )
    .unwrap();
    shared.restore(&mut owner);
    let error = scope(&mut owner, &root, work, &[], &mut backing, |_| {
        panic!("closed scope must reject creation")
    })
    .unwrap_err();
    assert_eq!(error.kind, "ProbeLimitError");
    assert!(!root.fiber_active.get());
}
