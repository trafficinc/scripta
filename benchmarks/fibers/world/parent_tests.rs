use super::*;
use lifecycle::{Event, Status};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

fn returned(event: Event) -> InvocationResult {
    match event {
        Event::Returned(result) => result,
        Event::Suspended(_) => panic!("expected return"),
    }
}

fn suspended(event: Event) -> Value {
    match event {
        Event::Suspended(value) => value,
        Event::Returned(result) => panic!("expected suspension, got {result:?}"),
    }
}

fn metrics(owner: &mut Runtime) {
    owner
        .register(
            "Probe::metrics",
            NativeFunction::new(
                NativeSignature::new(vec![], NativeType::List),
                |context, _| {
                    Ok(Value::list(vec![
                        Value::Int(context.output.generated_bytes().unwrap() as i64),
                        Value::Int(context.output.remaining_bytes().unwrap() as i64),
                    ]))
                },
            ),
        )
        .unwrap();
}

#[test]
fn adopts_existing_utf8_budget_and_refreshes_hints_across_peer_writes() {
    let options = RuntimeOptions {
        max_output_bytes: Some(7),
        ..Default::default()
    };
    let (mut owner, shared, root) = setup(
        "function left(){echo 'é';$before=Probe::metrics();Probe::suspend($before);return Probe::metrics();}function right(){echo 'x';return Probe::metrics();}",
        options.clone(),
        2,
        true,
    );
    metrics(&mut owner);
    let left = owner.get_callable("left").unwrap();
    let right = owner.get_callable("right").unwrap();
    let identity = owner.native_identity();
    let mut bytes = b"seed:".to_vec();
    let mut output = ExecutionOutput::new(&mut bytes, &options);
    output.write_all(b"ab").unwrap();
    scope(&mut owner, root, &mut output, |scope| {
        let mut peer = scope.peer().unwrap();
        scope
            .root(left, &[], &mut stack(), |mut a| {
                assert_eq!(
                    suspended(a.start().unwrap()),
                    Value::list(vec![Value::Int(4), Value::Int(3)])
                );
                peer.run(right, &[], &mut stack(), |mut b| {
                    assert_eq!(
                        returned(b.start().unwrap()).unwrap(),
                        Value::list(vec![Value::Int(5), Value::Int(2)])
                    );
                })
                .unwrap();
                assert_eq!(
                    returned(a.resume(Value::Null).unwrap()).unwrap(),
                    Value::list(vec![Value::Int(5), Value::Int(2)])
                );
            })
            .unwrap();
    })
    .unwrap();
    assert!(Rc::ptr_eq(&identity, &owner.native_identity()));
    assert!(shared.state.borrow().restored);
    assert_eq!(shared.admitted_count.get(), 0);
    assert!(shared.bytes.borrow().is_empty());
    output.write_all(b"cd").unwrap();
    assert_eq!(output.generated_bytes(), Some(7));
    assert_eq!(output.remaining_bytes(), Some(0));
    assert!(output.write_all(b"!").is_err());
    drop(output);
    assert_eq!(bytes, "seed:abéxcd".as_bytes());
}

#[test]
fn ignored_child_write_failure_poisoning_survives_scope_exit() {
    let options = RuntimeOptions {
        max_output_bytes: Some(0),
        ..Default::default()
    };
    let (mut owner, shared, root) = setup(
        "function bad(){Probe::ignored();return 1;}function quiet(){return 42;}",
        options.clone(),
        1,
        true,
    );
    owner
        .register(
            "Probe::ignored",
            NativeFunction::new(
                NativeSignature::new(vec![], NativeType::Null),
                |context, _| {
                    let _ = context.output.write_all(b"x");
                    Ok(Value::Null)
                },
            ),
        )
        .unwrap();
    let bad = owner.get_callable("bad").unwrap();
    let quiet = owner.get_callable("quiet").unwrap();
    let mut bytes = b"unchanged".to_vec();
    let mut output = ExecutionOutput::new(&mut bytes, &options);
    scope(&mut owner, root, &mut output, |scope| {
        for work in [bad, quiet] {
            scope
                .root(work, &[], &mut stack(), |mut fiber| {
                    assert_eq!(
                        returned(fiber.start().unwrap())
                            .unwrap_err()
                            .exception_kind(),
                        Some("OutputError")
                    );
                    assert_eq!(fiber.status(), Status::Failed);
                })
                .unwrap();
        }
    })
    .unwrap();
    assert_eq!(output.finish().unwrap_err().kind, "OutputError");
    assert!(output.flush().is_err());
    assert_eq!(shared.admitted_count.get(), 0);
    drop(output);
    assert_eq!(bytes, b"unchanged");
}

#[test]
fn failed_or_cancelled_parent_rejects_scope_before_body() {
    for cancelled in [false, true] {
        let flag = Arc::new(AtomicBool::new(false));
        let options = RuntimeOptions {
            max_output_bytes: Some(0),
            interrupt_flag: Some(flag.clone()),
            ..Default::default()
        };
        let (mut owner, shared, root) = setup("", options.clone(), 1, true);
        let mut bytes = Vec::new();
        let mut output = ExecutionOutput::new(&mut bytes, &options);
        if cancelled {
            flag.store(true, Ordering::Release);
        } else {
            assert!(output.write_all(b"x").is_err());
        }
        let error = scope(&mut owner, root, &mut output, |_| {
            panic!("unhealthy parent must not enter")
        })
        .unwrap_err();
        assert_eq!(
            error.kind,
            if cancelled {
                "Interrupted"
            } else {
                "OutputError"
            }
        );
        assert_eq!(shared.transfers.get(), 0);
        assert!(bytes.is_empty());
    }
}

#[test]
fn suspension_does_not_flush_host_and_explicit_flush_keeps_sticky_failure() {
    struct Writer {
        flushes: usize,
        bytes: Vec<u8>,
    }
    impl Write for Writer {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.bytes.extend_from_slice(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            self.flushes += 1;
            Err(io::Error::other("fixture flush failure"))
        }
    }
    let options = RuntimeOptions::default();
    let (mut owner, shared, root) = setup(
        "function work(){echo 'a';Probe::suspend(1);Probe::ignoredFlush();return 42;}",
        options.clone(),
        1,
        true,
    );
    owner
        .register(
            "Probe::ignoredFlush",
            NativeFunction::new(
                NativeSignature::new(vec![], NativeType::Null),
                |context, _| {
                    let _ = context.output.flush();
                    Ok(Value::Null)
                },
            ),
        )
        .unwrap();
    let work = owner.get_callable("work").unwrap();
    let mut writer = Writer {
        flushes: 0,
        bytes: Vec::new(),
    };
    let mut output = ExecutionOutput::new(&mut writer, &options);
    scope(&mut owner, root, &mut output, |scope| {
        scope
            .root(work, &[], &mut stack(), |mut fiber| {
                assert_eq!(suspended(fiber.start().unwrap()), Value::Int(1));
                assert_eq!(
                    returned(fiber.resume(Value::Null).unwrap())
                        .unwrap_err()
                        .exception_kind(),
                    Some("OutputError")
                );
            })
            .unwrap();
    })
    .unwrap();
    assert_eq!(output.finish().unwrap_err().kind, "OutputError");
    assert_eq!(shared.admitted_count.get(), 0);
    drop(output);
    assert_eq!(writer.flushes, 1);
    assert_eq!(writer.bytes, b"a");
}

#[test]
fn partial_writer_error_remains_visible_to_parent_after_child_completion() {
    struct ShortWriter(Vec<u8>);
    impl Write for ShortWriter {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            if !self.0.is_empty() {
                return Err(io::Error::other("fixture write failure"));
            }
            self.0.push(bytes[0]);
            Ok(1)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let options = RuntimeOptions::default();
    let (mut owner, _, root) = setup("function work(){echo 'abc';}", options.clone(), 1, true);
    let work = owner.get_callable("work").unwrap();
    let mut writer = ShortWriter(Vec::new());
    let mut output = ExecutionOutput::new(&mut writer, &options);
    scope(&mut owner, root, &mut output, |scope| {
        scope
            .root(work, &[], &mut stack(), |mut fiber| {
                assert!(returned(fiber.start().unwrap()).is_err());
            })
            .unwrap();
    })
    .unwrap();
    assert_eq!(output.finish().unwrap_err().kind, "OutputError");
    assert_eq!(output.generated_bytes(), Some(0));
    drop(output);
    // Host I/O can partially emit before failure; adoption must retain that
    // policy instead of inventing rollback or silently accepting completion.
    assert_eq!(writer.0, b"a");
}

#[test]
fn cancellation_after_suspension_preserves_parent_output_and_identity() {
    let flag = Arc::new(AtomicBool::new(false));
    let options = RuntimeOptions {
        interrupt_flag: Some(flag.clone()),
        ..Default::default()
    };
    let (mut owner, shared, root) = setup(
        "function work(){echo 'a';Probe::suspend(1);echo 'never';}",
        options.clone(),
        1,
        true,
    );
    let work = owner.get_callable("work").unwrap();
    let identity = owner.native_identity();
    let mut bytes = Vec::new();
    let mut output = ExecutionOutput::new(&mut bytes, &options);
    scope(&mut owner, root, &mut output, |scope| {
        scope
            .root(work, &[], &mut stack(), |mut fiber| {
                suspended(fiber.start().unwrap());
                flag.store(true, Ordering::Release);
                assert!(
                    returned(fiber.resume(Value::Null).unwrap())
                        .unwrap_err()
                        .is_interrupted()
                );
            })
            .unwrap();
    })
    .unwrap();
    assert_eq!(output.finish().unwrap_err().kind, "Interrupted");
    assert!(Rc::ptr_eq(&identity, &owner.native_identity()));
    assert_eq!(shared.admitted_count.get(), 0);
    drop(output);
    assert_eq!(bytes, b"a");
}

#[test]
fn scope_unwinds_fibers_and_restores_owner_before_world_cleanup() {
    for panic in [false, true] {
        let options = RuntimeOptions::default();
        let (mut owner, shared, root) = setup(
            "function work(){Probe::suspend(1);}",
            options.clone(),
            2,
            true,
        );
        let calls = Rc::new(Cell::new(0));
        let count = calls.clone();
        owner.add_execution_cleanup(move || {
            count.set(count.get() + 1);
            Ok(())
        });
        let work = owner.get_callable("work").unwrap();
        let mut bytes = Vec::new();
        let mut output = ExecutionOutput::new(&mut bytes, &options);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            scope(&mut owner, root, &mut output, |scope| {
                let mut peer = scope.peer().unwrap();
                scope
                    .root(work.clone(), &[], &mut stack(), |mut a| {
                        suspended(a.start().unwrap());
                        peer.run(work, &[], &mut stack(), |mut b| {
                            suspended(b.start().unwrap());
                            if panic {
                                panic!("host leaves parent scope");
                            }
                            std::mem::forget(b);
                        })
                        .unwrap();
                        std::mem::forget(a);
                    })
                    .unwrap();
            })
            .unwrap();
        }));
        assert_eq!(result.is_err(), panic);
        assert_eq!(calls.get(), 0);
        assert_eq!(shared.admitted_count.get(), 0);
        assert!(shared.state.borrow().restored);
        owner.collect_garbage();
        assert_eq!(owner.environments.live, 1);
        assert_eq!(owner.environments.cursor.active, [0]);
        output.write_all(b"parent").unwrap();
        drop(output);
        assert_eq!(bytes, b"parent");
        drop(owner);
        assert_eq!(calls.get(), 1);
    }
}

#[test]
fn scope_rejects_foreign_runtime_and_active_module_without_mutation() {
    for foreign in [false, true] {
        let options = RuntimeOptions::default();
        let (mut owner, shared, root) = setup("", options.clone(), 1, true);
        let mut other = Runtime::new();
        if !foreign {
            owner
                .execution
                .active_modules
                .push("fixture.scripta".into());
        }
        let mut bytes = Vec::new();
        let mut output = ExecutionOutput::new(&mut bytes, &options);
        assert_eq!(
            scope(
                if foreign { &mut other } else { &mut owner },
                root,
                &mut output,
                |_| { panic!("invalid owner cannot enter") }
            )
            .unwrap_err()
            .kind,
            "ProbeLimitError"
        );
        assert_eq!(shared.transfers.get(), 0);
        assert!(!shared.state.borrow().restored);
        assert_eq!(owner.execution.active_modules.len(), usize::from(!foreign));
    }
}

#[test]
fn prior_instruction_charges_and_peer_work_share_exact_parent_budget() {
    for short in [false, true] {
        let options = RuntimeOptions::default();
        let (mut owner, shared, root) =
            setup("function work(){return 42;}", options.clone(), 2, true);
        let work = owner.get_callable("work").unwrap();
        owner.invoke(work.clone(), &[], &mut Vec::new()).unwrap();
        let charged = owner.execution.steps;
        assert!(charged > 0);
        // One ordinary invocation is already charged. Two more fit exactly;
        // one fewer permitted instruction must fail in the second fiber.
        owner.options.instruction_limit = Some(3 * charged - u64::from(short));
        let mut bytes = Vec::new();
        let mut output = ExecutionOutput::new(&mut bytes, &options);
        scope(&mut owner, root, &mut output, |scope| {
            let mut peer = scope.peer().unwrap();
            scope
                .root(work.clone(), &[], &mut stack(), |mut fiber| {
                    assert_eq!(returned(fiber.start().unwrap()).unwrap(), Value::Int(42));
                })
                .unwrap();
            peer.run(work, &[], &mut stack(), |mut fiber| {
                let result = returned(fiber.start().unwrap());
                if short {
                    assert!(
                        result
                            .unwrap_err()
                            .diagnostic()
                            .unwrap()
                            .message
                            .contains("instruction limit")
                    );
                } else {
                    assert_eq!(result.unwrap(), Value::Int(42));
                }
            })
            .unwrap();
        })
        .unwrap();
        // Rejected checkpoints do not increment the existing runtime counter.
        assert_eq!(owner.execution.steps, 3 * charged - u64::from(short));
        assert_eq!(shared.admitted_count.get(), 0);
    }
}

#[test]
fn native_emitter_uses_parent_remainder_before_allocating() {
    let options = RuntimeOptions {
        max_output_bytes: Some(3),
        ..Default::default()
    };
    let (mut owner, _, root) = setup(
        "function work(){return Probe::emit();}",
        options.clone(),
        1,
        true,
    );
    let allocations = Rc::new(Cell::new(0));
    let allocated = allocations.clone();
    owner
        .register(
            "Probe::emit",
            NativeFunction::new(
                NativeSignature::new(vec![], NativeType::Null),
                move |context, _| {
                    if context.output.remaining_bytes().is_some_and(|n| n < 2) {
                        return Err(NativeError::new(
                            "ProbeBudgetError",
                            "insufficient output budget",
                        ));
                    }
                    allocated.set(allocated.get() + 1);
                    let bytes = vec![b'x'; 2];
                    context
                        .output
                        .write_all(&bytes)
                        .map_err(|error| NativeError::new("OutputError", error.to_string()))?;
                    Ok(Value::Null)
                },
            ),
        )
        .unwrap();
    let work = owner.get_callable("work").unwrap();
    let mut bytes = Vec::new();
    let mut output = ExecutionOutput::new(&mut bytes, &options);
    output.write_all(b"ab").unwrap();
    scope(&mut owner, root, &mut output, |scope| {
        scope
            .root(work, &[], &mut stack(), |mut fiber| {
                assert_eq!(
                    returned(fiber.start().unwrap())
                        .unwrap_err()
                        .exception_kind(),
                    Some("ProbeBudgetError")
                );
            })
            .unwrap();
    })
    .unwrap();
    assert_eq!(allocations.get(), 0);
    // Rejection before writing leaves the parent policy healthy.
    output.write_all(b"c").unwrap();
    output.finish().unwrap();
    drop(output);
    assert_eq!(bytes, b"abc");
}

#[test]
fn peer_can_run_first_or_after_a_completed_solitary_root() {
    for first in [false, true] {
        let options = RuntimeOptions::default();
        let (mut owner, shared, root) =
            setup("function work(){return 42;}", options.clone(), 2, true);
        let work = owner.get_callable("work").unwrap();
        let mut bytes = Vec::new();
        let mut output = ExecutionOutput::new(&mut bytes, &options);
        scope(&mut owner, root, &mut output, |scope| {
            if !first {
                scope
                    .root(work.clone(), &[], &mut stack(), |mut fiber| {
                        assert_eq!(returned(fiber.start().unwrap()).unwrap(), Value::Int(42));
                    })
                    .unwrap();
            }
            let mut peer = scope.peer().unwrap();
            assert!(scope.peer().is_err());
            peer.run(work.clone(), &[], &mut stack(), |mut fiber| {
                assert_eq!(returned(fiber.start().unwrap()).unwrap(), Value::Int(42));
            })
            .unwrap();
            drop(peer);
            scope
                .root(work, &[], &mut stack(), |mut fiber| {
                    assert_eq!(returned(fiber.start().unwrap()).unwrap(), Value::Int(42));
                })
                .unwrap();
        })
        .unwrap();
        assert_eq!(shared.admitted_count.get(), 0);
        assert!(owner.get_callable("work").is_some());
        assert_eq!(owner.environments.cursor.active, [0]);
    }
}

#[test]
fn parent_scope_rejects_preexisting_peer_admissions() {
    let options = RuntimeOptions::default();
    let (mut owner, shared, root) = setup("", options.clone(), 2, true);
    let peer = shared.admit().unwrap();
    let mut bytes = Vec::new();
    let mut output = ExecutionOutput::new(&mut bytes, &options);
    assert_eq!(
        scope(&mut owner, root, &mut output, |_| {
            panic!("an external peer must not outlive the borrowed parent scope")
        })
        .unwrap_err()
        .kind,
        "ProbeLimitError"
    );
    assert_eq!(shared.transfers.get(), 0);
    assert_eq!(shared.admitted_count.get(), 1);
    drop(peer);
    assert_eq!(shared.admitted_count.get(), 0);
}
