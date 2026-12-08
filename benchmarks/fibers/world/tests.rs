use super::*;
use crate::ScriptOutput;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

#[test]
fn synchronous_coroutine_never_transfers_the_world() {
    let (mut owner, shared, root) = setup(
        "function work(){return 42;}",
        RuntimeOptions::default(),
        2,
        true,
    );
    let callable = owner.get_callable("work").unwrap();
    let mut backing = stack();
    ScopedCoroutine::with_stack(&mut backing, |yielder, _| {
        run(&mut owner, &root, callable, &[], Some(yielder))
    })
    .scope(|mut task| {
        assert_eq!(
            task.resume(Resume::Value(Value::Null))
                .as_return()
                .unwrap()
                .unwrap(),
            Value::Int(42)
        )
    });
    assert!(!shared.ever_suspended.get());
    assert_eq!(shared.transfers.get(), 0);
    assert!(owner.get_callable("work").is_some());
    shared.restore(&mut owner);
}

#[test]
fn separate_stacks_share_objects_and_closures_with_non_lifo_gc_roots() {
    for newline in ["\n", "\r\n"] {
        let source = "class Box{$n=0;}\nfunction make($n){return function(){return $n;};}\nfunction left($read,$object){$local=71;$object->n+=1;$x=Probe::suspend($read());Probe::collect();$object->n+=1;return [$local,$object->n,$x,$read()];}\nfunction right($object){$local=19;$object->n+=10;Probe::collect();$x=Probe::suspend(20);return $local+$object->n+$x;}\n$object=new Box();$read=make(7);".replace('\n',newline);
        let (mut owner, shared, root) = setup(&source, RuntimeOptions::default(), 2, true);
        let identity = owner.native_identity();
        let left = owner.get_callable("left").unwrap();
        let right = owner.get_callable("right").unwrap();
        let object = owner.get_global("object").unwrap().clone();
        let reader = owner.get_global("read").unwrap().clone();
        let peer = shared.admit().unwrap();
        let mut other = Runtime::new();
        let mut a_stack = stack();
        let mut b_stack = stack();
        ScopedCoroutine::with_stack(&mut a_stack, |yielder, _| {
            run(
                &mut owner,
                &root,
                left,
                &[reader, object.clone()],
                Some(yielder),
            )
        })
        .scope(|mut a| {
            ScopedCoroutine::with_stack(&mut b_stack, |yielder, _| {
                run(
                    &mut other,
                    &peer,
                    right,
                    std::slice::from_ref(&object),
                    Some(yielder),
                )
            })
            .scope(|mut b| {
                assert_eq!(
                    a.resume(Resume::Value(Value::Null)).as_yield(),
                    Some(Value::Int(7))
                );
                shared.collect_idle();
                assert_eq!(
                    b.resume(Resume::Value(Value::Null)).as_yield(),
                    Some(Value::Int(20))
                );
                shared.collect_idle();
                // Resume the older stack while the newer stack remains parked.
                assert_eq!(
                    a.resume(Resume::Value(Value::Int(30)))
                        .as_return()
                        .unwrap()
                        .unwrap(),
                    Value::list(vec![
                        Value::Int(71),
                        Value::Int(12),
                        Value::Int(30),
                        Value::Int(7)
                    ])
                );
                shared.collect_idle();
                assert_eq!(
                    b.resume(Resume::Value(Value::Int(40)))
                        .as_return()
                        .unwrap()
                        .unwrap(),
                    Value::Int(71)
                );
            });
        });
        shared.restore(&mut owner);
        assert!(Rc::ptr_eq(&identity, &owner.native_identity()));
        assert_eq!(owner.environments.cursor.active, [0]);
        assert!(owner.execution.stack.is_empty());
    }
}

#[test]
fn constructor_rights_remain_with_the_suspended_execution() {
    let source = "class Vault{private readonly $value:int;function __construct(){Probe::suspend($this);$this->value=7;}function read(){return $this->value;}}function make(){return (new Vault())->read();}function attack($object){$saved=5;try{$saved=$object->__construct();}catch(PropertyError $e){}return $saved;}";
    let (mut owner, shared, root) = setup(source, RuntimeOptions::default(), 2, true);
    let make = owner.get_callable("make").unwrap();
    let attack = owner.get_callable("attack").unwrap();
    let peer = shared.admit().unwrap();
    let mut other = Runtime::new();
    let mut a_stack = stack();
    let mut b_stack = stack();
    ScopedCoroutine::with_stack(&mut a_stack, |yielder, _| {
        run(&mut owner, &root, make, &[], Some(yielder))
    })
    .scope(|mut a| {
        let object = a.resume(Resume::Value(Value::Null)).as_yield().unwrap();
        ScopedCoroutine::with_stack(&mut b_stack, |yielder, _| {
            run(&mut other, &peer, attack, &[object], Some(yielder))
        })
        .scope(|mut b| {
            assert!(b.resume(Resume::Value(Value::Null)).as_yield().is_some());
            // Explicit constructor entry has no readonly initialization grant,
            // even while the original constructor is paused before its write.
            assert_eq!(
                b.resume(Resume::Value(Value::Null))
                    .as_return()
                    .unwrap()
                    .unwrap(),
                Value::Int(5)
            );
        });
        assert_eq!(
            a.resume(Resume::Value(Value::Null))
                .as_return()
                .unwrap()
                .unwrap(),
            Value::Int(7)
        );
    });
    shared.restore(&mut owner);
}

#[test]
fn dropped_suspended_stack_returns_world_and_releases_orphaned_scopes() {
    let (mut owner, shared, root) = setup(
        "function work(){ $local=19; return Probe::suspend($local); }",
        RuntimeOptions::default(),
        2,
        true,
    );
    let callable = owner.get_callable("work").unwrap();
    let mut backing = stack();
    ScopedCoroutine::with_stack(&mut backing, |yielder, _| {
        run(&mut owner, &root, callable, &[], Some(yielder))
    })
    .scope(|mut task| {
        assert_eq!(
            task.resume(Resume::Value(Value::Null)).as_yield(),
            Some(Value::Int(19))
        );
        task.force_unwind();
        shared.collect_idle();
        assert!(
            shared
                .state
                .borrow()
                .entries
                .iter()
                .all(|e| e.cursor.is_none())
        );
        assert_eq!(shared.state.borrow().carrier.environments.live, 1);
    });
    shared.restore(&mut owner);
    assert!(owner.execution.stack.is_empty());
    assert_eq!(owner.environments.cursor.active, [0]);
}

#[test]
fn resume_errors_and_cancellation_preserve_assignment_and_cleanup() {
    for cancelled in [false, true] {
        let flag = Arc::new(AtomicBool::new(false));
        let (mut owner, shared, root) = setup(
            "function work(){ $saved=7;try{$saved=Probe::suspend(1);}catch(ProbeError $e){}finally{echo 'done';}return $saved; }",
            RuntimeOptions {
                interrupt_flag: Some(flag.clone()),
                ..Default::default()
            },
            1,
            true,
        );
        let callable = owner.get_callable("work").unwrap();
        let mut backing = stack();
        ScopedCoroutine::with_stack(&mut backing, |yielder, _| {
            run(&mut owner, &root, callable, &[], Some(yielder))
        })
        .scope(|mut task| {
            assert_eq!(
                task.resume(Resume::Value(Value::Null)).as_yield(),
                Some(Value::Int(1))
            );
            flag.store(cancelled, Ordering::Relaxed);
            let result = task.resume(Resume::Throw("injected")).as_return().unwrap();
            if cancelled {
                assert!(result.unwrap_err().is_interrupted());
            } else {
                assert_eq!(result.unwrap(), Value::Int(7));
            }
        });
        shared.restore(&mut owner);
        if !cancelled {
            assert_eq!(*shared.bytes.borrow(), b"done");
        }
        assert_eq!(owner.environments.cursor.active, [0]);
    }
}

#[test]
fn admission_and_generations_reject_busy_and_stale_tasks() {
    let owner = Runtime::new();
    for capacity in [0, MAX_TASKS + 1] {
        assert!(Shared::new(&owner, capacity, true).is_err());
    }
    let (shared, root) = Shared::new(&owner, 2, true).unwrap();
    let peer = shared.admit().unwrap();
    let stale = peer.ticket;
    assert!(shared.admit().is_err());
    drop(peer);
    let replacement = shared.admit().unwrap();
    assert_ne!(replacement.ticket, stale);
    assert!(Shared::validate(&shared.state.borrow(), stale).is_err());
    assert!(shared.admit().is_err());
    drop(replacement);
    drop(root);
}

#[test]
fn native_cleanup_waits_for_the_world_and_callbacks_do_not_form_a_cycle() {
    let (mut owner, shared, root) = setup(
        "function work(){return Probe::suspend(1);}",
        RuntimeOptions::default(),
        1,
        true,
    );
    let calls = Rc::new(Cell::new(0));
    let count = calls.clone();
    owner.add_execution_cleanup(move || {
        count.set(count.get() + 1);
        Ok(())
    });
    let weak = Rc::downgrade(&shared);
    let callable = owner.get_callable("work").unwrap();
    let mut backing = stack();
    ScopedCoroutine::with_stack(&mut backing, |yielder, _| {
        run(&mut owner, &root, callable, &[], Some(yielder))
    })
    .scope(|mut task| {
        task.resume(Resume::Value(Value::Null));
        assert_eq!(calls.get(), 0);
        assert!(
            task.resume(Resume::Value(Value::Int(7)))
                .as_return()
                .unwrap()
                .is_ok()
        );
        assert_eq!(calls.get(), 0);
    });
    shared.restore(&mut owner);
    drop(root);
    drop(shared);
    assert!(weak.upgrade().is_none());
    drop(owner);
    assert_eq!(calls.get(), 1);
}

#[test]
fn suspended_root_exact_limit_and_plus_one_fail_before_handoff() {
    for count in [MAX_ROOTS - 1, MAX_ROOTS] {
        let (mut owner, shared, root) = setup("", RuntimeOptions::default(), 1, true);
        let identity = owner.native_identity();
        owner.environments.cursor.active = vec![0; count];
        let result = shared.detach(&mut owner, root.ticket, true);
        if count == MAX_ROOTS - 1 {
            result.unwrap();
            shared.collect_idle();
            shared.attach(&mut owner, root.ticket).unwrap();
            owner.environments.cursor.active.truncate(1);
            shared.detach(&mut owner, root.ticket, false).unwrap();
        } else {
            assert!(result.is_err());
            assert_eq!(shared.transfers.get(), 0);
            assert!(!shared.ever_suspended.get());
            assert!(Rc::ptr_eq(&identity, &owner.native_identity()));
            owner.environments.cursor.active.truncate(1);
        }
        shared.restore(&mut owner);
        assert!(Rc::ptr_eq(&identity, &owner.native_identity()));
    }
}

#[test]
fn output_ceiling_is_cumulative_across_tasks_with_exact_and_plus_one_bytes() {
    for ceiling in [4, 5] {
        let source = "function left(){echo 'ab';Probe::suspend(0);echo 'c';}function right(){echo 'd';Probe::suspend(1);echo 'e';}";
        let (mut owner, shared, root) = setup(
            source,
            RuntimeOptions {
                max_output_bytes: Some(ceiling),
                ..Default::default()
            },
            2,
            true,
        );
        let left = owner.get_callable("left").unwrap();
        let right = owner.get_callable("right").unwrap();
        let peer = shared.admit().unwrap();
        let mut other = Runtime::new();
        let mut sa = stack();
        let mut sb = stack();
        ScopedCoroutine::with_stack(&mut sa, |y, _| run(&mut owner, &root, left, &[], Some(y)))
            .scope(|mut a| {
                ScopedCoroutine::with_stack(&mut sb, |y, _| {
                    run(&mut other, &peer, right, &[], Some(y))
                })
                .scope(|mut b| {
                    assert!(a.resume(Resume::Value(Value::Null)).as_yield().is_some());
                    assert!(b.resume(Resume::Value(Value::Null)).as_yield().is_some());
                    assert!(
                        a.resume(Resume::Value(Value::Null))
                            .as_return()
                            .unwrap()
                            .is_ok()
                    );
                    let result = b.resume(Resume::Value(Value::Null)).as_return().unwrap();
                    if ceiling == 4 {
                        assert!(result.unwrap_err().to_string().contains("output"));
                        assert_eq!(*shared.bytes.borrow(), b"abdc");
                    } else {
                        result.unwrap();
                        assert_eq!(*shared.bytes.borrow(), b"abdce");
                    }
                });
            });
        shared.restore(&mut owner);
    }
}

#[test]
fn instruction_budget_cannot_reset_when_another_stack_runs() {
    let source =
        "function work($n){$sum=0;for($i=0;$i<$n;$i+=1){$sum+=Probe::suspend($i);}return $sum;}";
    let (mut reference, control, permit) = setup(source, RuntimeOptions::default(), 2, false);
    let work = reference.get_callable("work").unwrap();
    for _ in 0..2 {
        assert_eq!(
            run(
                &mut reference,
                &permit,
                work.clone(),
                &[Value::Int(3)],
                None
            )
            .unwrap(),
            Value::Int(3)
        );
    }
    let total = reference.execution.steps;
    drop(permit);
    drop(control);
    for budget in [total - 1, total] {
        let (mut owner, shared, root) = setup(source, RuntimeOptions::default(), 2, true);
        owner.options.instruction_limit = Some(budget);
        let work = owner.get_callable("work").unwrap();
        let peer = shared.admit().unwrap();
        let mut other = Runtime::new();
        let mut sa = stack();
        let mut sb = stack();
        let mut results = Vec::new();
        ScopedCoroutine::with_stack(&mut sa, |y, _| {
            run(&mut owner, &root, work.clone(), &[Value::Int(3)], Some(y))
        })
        .scope(|mut a| {
            ScopedCoroutine::with_stack(&mut sb, |y, _| {
                run(&mut other, &peer, work.clone(), &[Value::Int(3)], Some(y))
            })
            .scope(|mut b| {
                let mut ar = Resume::Value(Value::Null);
                let mut br = Resume::Value(Value::Null);
                for _ in 0..4 {
                    if !a.done() {
                        match a.resume(ar) {
                            corosensei::CoroutineResult::Yield(v) => ar = Resume::Value(v),
                            corosensei::CoroutineResult::Return(r) => {
                                results.push(r);
                                ar = Resume::Value(Value::Null);
                            }
                        }
                    }
                    if !b.done() {
                        match b.resume(br) {
                            corosensei::CoroutineResult::Yield(v) => br = Resume::Value(v),
                            corosensei::CoroutineResult::Return(r) => {
                                results.push(r);
                                br = Resume::Value(Value::Null);
                            }
                        }
                    }
                }
                assert!(a.done() && b.done());
            });
        });
        shared.restore(&mut owner);
        assert_eq!(owner.execution.steps, budget);
        if budget == total {
            assert_eq!(
                results.into_iter().map(Result::unwrap).collect::<Vec<_>>(),
                [Value::Int(3), Value::Int(3)]
            );
        } else {
            assert!(results.iter().any(|r| {
                r.as_ref()
                    .is_err_and(|e| e.to_string().contains("instruction"))
            }));
        }
    }
}

#[test]
fn original_source_and_trace_survive_suspension_for_both_newline_forms() {
    for newline in ["\n", "\r\n"] {
        let (mut owner, shared, root) = setup("", RuntimeOptions::default(), 1, true);
        let text =
            "function explode(){\nProbe::suspend(1);\nreturn 1/0;\n}\n".replace('\n', newline);
        let source = Arc::new(crate::SourceFile {
            path: std::env::current_dir().unwrap().join("suspended.scripta"),
            text: text.clone(),
        });
        let program = scr_parser::parse(&scr_lexer::lex(&text).unwrap()).unwrap();
        owner
            .execute_program_with_source(&program, source.clone(), &mut Vec::new())
            .unwrap();
        owner.execution.steps = 0;
        let callable = owner.get_callable("explode").unwrap();
        let mut backing = stack();
        ScopedCoroutine::with_stack(&mut backing, |y, _| {
            run(&mut owner, &root, callable, &[], Some(y))
        })
        .scope(|mut task| {
            task.resume(Resume::Value(Value::Null));
            let error = task
                .resume(Resume::Value(Value::Null))
                .as_return()
                .unwrap()
                .unwrap_err();
            assert_eq!(error.exception_kind(), Some("ArithmeticError"));
            let diagnostic = error.diagnostic().unwrap();
            assert_eq!(diagnostic.source.as_ref().unwrap().path, source.path);
            assert_eq!(diagnostic.source.as_ref().unwrap().text, text);
            assert!(
                diagnostic
                    .trace
                    .iter()
                    .any(|frame| frame.function == "explode")
            );
        });
        shared.restore(&mut owner);
    }
}

#[test]
fn dropping_scope_without_explicit_restore_still_closes_world_resources() {
    let (mut owner, shared, root) = setup(
        "function work(){return Probe::suspend(1);}",
        RuntimeOptions::default(),
        1,
        true,
    );
    let calls = Rc::new(Cell::new(0));
    let count = calls.clone();
    owner.add_execution_cleanup(move || {
        count.set(count.get() + 1);
        Ok(())
    });
    let callable = owner.get_callable("work").unwrap();
    let mut backing = stack();
    let weak = Rc::downgrade(&shared);
    ScopedCoroutine::with_stack(&mut backing, |y, _| {
        run(&mut owner, &root, callable, &[], Some(y))
    })
    .scope(|mut task| {
        task.resume(Resume::Value(Value::Null));
    });
    drop(owner);
    assert_eq!(calls.get(), 0);
    drop(root);
    drop(shared);
    assert_eq!(calls.get(), 1);
    assert!(weak.upgrade().is_none());
}

#[test]
fn completed_suspension_does_not_tax_later_synchronous_invocations() {
    let (mut owner, shared, root) = setup(
        "function yielding(){return Probe::suspend(1);}function plain(){return 42;}",
        RuntimeOptions::default(),
        1,
        true,
    );
    let yielding = owner.get_callable("yielding").unwrap();
    let plain = owner.get_callable("plain").unwrap();
    let mut backing = stack();
    ScopedCoroutine::with_stack(&mut backing, |y, _| {
        run(&mut owner, &root, yielding, &[], Some(y))
    })
    .scope(|mut task| {
        task.resume(Resume::Value(Value::Null));
        assert!(
            task.resume(Resume::Value(Value::Int(1)))
                .as_return()
                .unwrap()
                .is_ok()
        );
    });
    assert_eq!(shared.transfers.get(), 2);
    ScopedCoroutine::with_stack(&mut backing, |y, _| {
        run(&mut owner, &root, plain, &[], Some(y))
    })
    .scope(|mut task| {
        assert_eq!(
            task.resume(Resume::Value(Value::Null))
                .as_return()
                .unwrap()
                .unwrap(),
            Value::Int(42)
        );
    });
    assert_eq!(shared.transfers.get(), 2);
    shared.restore(&mut owner);
}

#[test]
fn queued_tasks_without_yields_handoff_on_completion() {
    let (mut owner, shared, root) = setup(
        "function work($n){return $n;}",
        RuntimeOptions::default(),
        2,
        true,
    );
    let work = owner.get_callable("work").unwrap();
    let peer = shared.admit().unwrap();
    let mut other = Runtime::new();
    let mut sa = stack();
    let mut sb = stack();
    ScopedCoroutine::with_stack(&mut sa, |y, _| {
        run(&mut owner, &root, work.clone(), &[Value::Int(1)], Some(y))
    })
    .scope(|mut a| {
        ScopedCoroutine::with_stack(&mut sb, |y, _| {
            run(&mut other, &peer, work.clone(), &[Value::Int(2)], Some(y))
        })
        .scope(|mut b| {
            assert_eq!(
                a.resume(Resume::Value(Value::Null))
                    .as_return()
                    .unwrap()
                    .unwrap(),
                Value::Int(1)
            );
            assert_eq!(
                b.resume(Resume::Value(Value::Null))
                    .as_return()
                    .unwrap()
                    .unwrap(),
                Value::Int(2)
            );
        });
    });
    assert!(!shared.ever_suspended.get());
    assert_eq!(shared.transfers.get(), 3);
    shared.restore(&mut owner);
}

#[test]
fn cancelling_the_older_stack_keeps_the_newer_stack_roots_alive() {
    let (mut owner, shared, root) = setup(
        "function work($n){$local=$n;Probe::suspend($local);return $local;}",
        RuntimeOptions::default(),
        2,
        true,
    );
    let work = owner.get_callable("work").unwrap();
    let peer = shared.admit().unwrap();
    let mut other = Runtime::new();
    let mut sa = stack();
    let mut sb = stack();
    ScopedCoroutine::with_stack(&mut sa, |y, _| {
        run(&mut owner, &root, work.clone(), &[Value::Int(71)], Some(y))
    })
    .scope(|mut a| {
        ScopedCoroutine::with_stack(&mut sb, |y, _| {
            run(&mut other, &peer, work.clone(), &[Value::Int(19)], Some(y))
        })
        .scope(|mut b| {
            a.resume(Resume::Value(Value::Null));
            b.resume(Resume::Value(Value::Null));
            a.force_unwind();
            shared.collect_idle();
            assert_eq!(
                b.resume(Resume::Value(Value::Null))
                    .as_return()
                    .unwrap()
                    .unwrap(),
                Value::Int(19)
            );
        });
    });
    shared.restore(&mut owner);
}

#[test]
fn maximum_admission_survives_parked_collection_completion_and_unwind() {
    for cancel in [false, true] {
        super::benchmark::group(MAX_TASKS, cancel);
    }
}

#[test]
fn module_initialization_cannot_transfer_its_partially_initialized_world() {
    struct File(std::path::PathBuf);
    impl Drop for File {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let file = File(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("module-probe-{}.scripta", std::process::id())),
    );
    std::fs::write(&file.0, "Probe::suspend(1);").unwrap();
    let (mut owner, shared, root) = setup(
        "function work($module){try{require $module;}catch(ProbeLimitError $e){return 7;}return 9;}",
        RuntimeOptions::default(),
        1,
        true,
    );
    let work = owner.get_callable("work").unwrap();
    let mut backing = stack();
    ScopedCoroutine::with_stack(&mut backing, |y, _| {
        run(
            &mut owner,
            &root,
            work,
            &[Value::String(file.0.to_string_lossy().into_owned())],
            Some(y),
        )
    })
    .scope(|mut task| {
        assert_eq!(
            task.resume(Resume::Value(Value::Null))
                .as_return()
                .unwrap()
                .unwrap(),
            Value::Int(7)
        );
    });
    assert_eq!(shared.transfers.get(), 0);
    assert!(owner.execution.active_modules.is_empty());
    shared.restore(&mut owner);
}

#[test]
fn suspension_outside_a_coroutine_is_a_typed_error_without_world_transfer() {
    let (mut owner, shared, _root) = setup("", RuntimeOptions::default(), 1, true);
    let identity = owner.native_identity();
    let error = owner
        .execute_source("Probe::suspend(1);", &mut Vec::new())
        .unwrap_err();
    assert!(error.message.contains("ProbeLimitError"));
    assert_eq!(shared.transfers.get(), 0);
    assert!(Rc::ptr_eq(&identity, &owner.native_identity()));
    shared.restore(&mut owner);
}

#[test]
fn closed_scope_rejects_the_root_fast_path_and_generation_overflow_is_bounded() {
    let (mut owner, shared, root) = setup(
        "function work(){return Probe::tick();}",
        RuntimeOptions::default(),
        2,
        true,
    );
    let calls = Rc::new(Cell::new(0));
    let count = calls.clone();
    owner
        .register(
            "Probe::tick",
            NativeFunction::new(
                NativeSignature::new(vec![], NativeType::Int),
                move |_, _| {
                    count.set(count.get() + 1);
                    Ok(Value::Int(42))
                },
            ),
        )
        .unwrap();
    {
        let mut state = shared.state.borrow_mut();
        state.entries[1].generation = u64::MAX;
    }
    assert!(shared.admit().is_err());
    assert_eq!(shared.admitted_count.get(), 1);
    let work = owner.get_callable("work").unwrap();
    shared.restore(&mut owner);
    let error = run(&mut owner, &root, work, &[], None).unwrap_err();
    assert_eq!(error.exception_kind(), Some("ProbeLimitError"));
    assert_eq!(calls.get(), 0);
    assert_eq!(shared.transfers.get(), 0);
}

#[test]
fn cancellation_during_flush_preserves_the_fatal_interrupted_signal() {
    struct CancelOnFlush(Arc<AtomicBool>);
    impl std::io::Write for CancelOnFlush {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            self.0.store(true, Ordering::Relaxed);
            Err(std::io::Error::other("cancelled while flushing"))
        }
    }
    let flag = Arc::new(AtomicBool::new(false));
    let (mut owner, shared, root) = setup(
        "function work(){return Probe::suspend(1);}",
        RuntimeOptions {
            interrupt_flag: Some(flag.clone()),
            ..Default::default()
        },
        1,
        true,
    );
    let work = owner.get_callable("work").unwrap();
    let result = {
        let mut task = Task {
            runtime: &mut owner,
            permit: &root,
            completed: false,
        };
        shared.active_adapter.set(Some(root.ticket));
        let result = task.runtime.invoke(work, &[], &mut CancelOnFlush(flag));
        task.completed = true;
        result
    };
    assert!(result.unwrap_err().is_interrupted());
    assert!(shared.pending.take().is_none());
    shared.restore(&mut owner);
}

fn register_metrics(owner: &mut Runtime) {
    owner
        .register(
            "Probe::metrics",
            NativeFunction::new(
                NativeSignature::new(vec![], NativeType::List),
                |context, _| {
                    Ok(Value::list(vec![
                        Value::Int(context.output.generated_bytes().unwrap() as i64),
                        context
                            .output
                            .remaining_bytes()
                            .map_or(Value::Null, |n| Value::Int(n as i64)),
                    ]))
                },
            ),
        )
        .unwrap();
}

#[test]
fn native_output_hints_refresh_after_another_task_writes() {
    let source = "function left(){echo 'é';$before=Probe::metrics();Probe::suspend(0);return [$before,Probe::metrics()];}function right(){echo 'x';return Probe::metrics();}";
    let (mut owner, shared, root) = setup(
        source,
        RuntimeOptions {
            max_output_bytes: Some(4),
            ..Default::default()
        },
        2,
        true,
    );
    register_metrics(&mut owner);
    let left = owner.get_callable("left").unwrap();
    let right = owner.get_callable("right").unwrap();
    let peer = shared.admit().unwrap();
    let mut other = Runtime::new();
    let mut sa = stack();
    let mut sb = stack();
    ScopedCoroutine::with_stack(&mut sa, |y, _| run(&mut owner, &root, left, &[], Some(y))).scope(
        |mut a| {
            ScopedCoroutine::with_stack(&mut sb, |y, _| {
                run(&mut other, &peer, right, &[], Some(y))
            })
            .scope(|mut b| {
                a.resume(Resume::Value(Value::Null));
                let after = Value::list(vec![Value::Int(3), Value::Int(1)]);
                assert_eq!(
                    b.resume(Resume::Value(Value::Null))
                        .as_return()
                        .unwrap()
                        .unwrap(),
                    after
                );
                assert_eq!(
                    a.resume(Resume::Value(Value::Null))
                        .as_return()
                        .unwrap()
                        .unwrap(),
                    Value::list(vec![Value::list(vec![Value::Int(2), Value::Int(2)]), after])
                );
            });
        },
    );
    assert_eq!(*shared.bytes.borrow(), "éx".as_bytes());
    shared.restore(&mut owner);
}

#[test]
fn native_preallocation_sees_the_actual_shared_remaining_budget() {
    let source = "function left(){echo 'ab';Probe::suspend(0);return Probe::bounded();}function right(){echo 'c';}";
    let (mut owner, shared, root) = setup(
        source,
        RuntimeOptions {
            max_output_bytes: Some(4),
            ..Default::default()
        },
        2,
        true,
    );
    let allocations = Rc::new(Cell::new(0));
    let count = allocations.clone();
    owner
        .register(
            "Probe::bounded",
            NativeFunction::new(
                NativeSignature::new(vec![], NativeType::Null),
                move |context, _| {
                    context.check_cancelled()?;
                    if context.output.remaining_bytes().is_some_and(|n| n < 2) {
                        return Err(NativeError::new(
                            "ProbeBudgetError",
                            "insufficient output budget",
                        ));
                    }
                    count.set(count.get() + 1);
                    let bytes = vec![b'x'; 2];
                    context
                        .output
                        .write_all(&bytes)
                        .map_err(|e| NativeError::new("OutputError", e.to_string()))?;
                    Ok(Value::Null)
                },
            ),
        )
        .unwrap();
    let left = owner.get_callable("left").unwrap();
    let right = owner.get_callable("right").unwrap();
    let peer = shared.admit().unwrap();
    let mut other = Runtime::new();
    let mut sa = stack();
    let mut sb = stack();
    ScopedCoroutine::with_stack(&mut sa, |y, _| run(&mut owner, &root, left, &[], Some(y))).scope(
        |mut a| {
            ScopedCoroutine::with_stack(&mut sb, |y, _| {
                run(&mut other, &peer, right, &[], Some(y))
            })
            .scope(|mut b| {
                a.resume(Resume::Value(Value::Null));
                assert!(
                    b.resume(Resume::Value(Value::Null))
                        .as_return()
                        .unwrap()
                        .is_ok()
                );
                let error = a
                    .resume(Resume::Value(Value::Null))
                    .as_return()
                    .unwrap()
                    .unwrap_err();
                assert_eq!(error.exception_kind(), Some("ProbeBudgetError"));
            });
        },
    );
    assert_eq!(allocations.get(), 0);
    assert_eq!(*shared.bytes.borrow(), b"abc");
    assert!(!shared.output_failed.get());
    shared.restore(&mut owner);
}

#[test]
fn output_failure_is_shared_sticky_and_cannot_be_hidden_by_a_native_callback() {
    let (mut owner, shared, root) = setup(
        "function bad(){return Probe::ignore();}function quiet(){return 42;}",
        RuntimeOptions {
            max_output_bytes: Some(0),
            ..Default::default()
        },
        1,
        true,
    );
    owner
        .register(
            "Probe::ignore",
            NativeFunction::new(
                NativeSignature::new(vec![], NativeType::Int),
                |context, _| {
                    let _ = context.output.write_all(b"x");
                    Ok(Value::Int(7))
                },
            ),
        )
        .unwrap();
    for name in ["bad", "quiet"] {
        let callable = owner.get_callable(name).unwrap();
        let mut backing = stack();
        ScopedCoroutine::with_stack(&mut backing, |y, _| {
            run(&mut owner, &root, callable, &[], Some(y))
        })
        .scope(|mut task| {
            assert!(
                task.resume(Resume::Value(Value::Null))
                    .as_return()
                    .unwrap()
                    .unwrap_err()
                    .to_string()
                    .contains("output")
            );
        });
    }
    assert!(shared.output_failed.get());
    assert!(shared.bytes.borrow().is_empty());
    shared.restore(&mut owner);
}

#[test]
fn shared_output_zero_unlimited_and_cancellation_keep_exact_accounting() {
    use std::io::Write;
    for ceiling in [Some(0), Some(2), None] {
        let flag = Arc::new(AtomicBool::new(false));
        let (mut owner, shared, root) = setup(
            "",
            RuntimeOptions {
                max_output_bytes: ceiling,
                interrupt_flag: Some(flag.clone()),
                ..Default::default()
            },
            1,
            true,
        );
        let mut output = Output {
            shared: &shared,
            ticket: root.ticket,
            yielder: None,
        };
        assert_eq!(output.generated_bytes(), Some(0));
        assert_eq!(output.remaining_bytes(), ceiling);
        output.write_all(b"").unwrap();
        if ceiling != Some(0) {
            output.write_all(b"ab").unwrap();
            assert_eq!(output.generated_bytes(), Some(2));
        }
        let before = shared.bytes.borrow().clone();
        if ceiling.is_some() {
            assert!(output.write_all(b"x").is_err());
            assert_eq!(*shared.bytes.borrow(), before);
            assert!(output.flush().is_err());
            assert_eq!(output.finish().unwrap_err().kind, "OutputError");
        }
        flag.store(true, Ordering::Relaxed);
        assert_eq!(output.finish().unwrap_err().kind, "Interrupted");
        assert!(output.write_all(b"x").is_err());
        assert_eq!(*shared.bytes.borrow(), before);
        shared.restore(&mut owner);
    }
}
