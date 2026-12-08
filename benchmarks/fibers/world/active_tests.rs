use super::*;
use lifecycle::Event;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

fn complete(event: Event) -> InvocationResult {
    match event {
        Event::Returned(result) => result,
        Event::Suspended(_) => panic!("expected return"),
    }
}
fn yielded(event: Event) -> Value {
    match event {
        Event::Suspended(value) => value,
        Event::Returned(result) => panic!("expected yield: {result:?}"),
    }
}

fn register_single(
    owner: &mut Runtime,
    root: &Rc<Permit>,
    throw: bool,
) -> Rc<Cell<Option<Box<PreparedFiber>>>> {
    let weak = Rc::downgrade(root);
    let slot = Rc::new(Cell::new(Some(PreparedFiber::new())));
    let prepared = slot.clone();
    owner
        .register(
            "Probe::active",
            NativeFunction::reentrant(
                NativeSignature::new(vec![NativeType::Callable, NativeType::Any], NativeType::Any),
                move |context, args| {
                    let root = weak
                        .upgrade()
                        .ok_or_else(|| context.error(limit("parent scope ended")))?;
                    let mut lease =
                        Lease::checkout(&prepared).map_err(|error| context.error(error))?;
                    let prepared = lease.prepared.as_mut().unwrap();
                    prepared.peer.poisoned = true;
                    let result = super::super::loan::run(
                        context,
                        &root,
                        &mut prepared.stack,
                        args[0].clone(),
                        &args[1..],
                        |mut fiber| {
                            let mut event = fiber.start().unwrap();
                            loop {
                                match event {
                                    Event::Suspended(value) => {
                                        event = if throw {
                                            fiber.throw("injected").unwrap()
                                        } else {
                                            fiber.resume(value).unwrap()
                                        }
                                    }
                                    Event::Returned(result) => break result,
                                }
                            }
                        },
                    );
                    prepared.peer.poisoned = false;
                    result?
                },
            ),
        )
        .unwrap();
    slot
}

#[test]
fn active_parent_locals_and_temporary_roots_survive_non_lifo_children() {
    for newline in ["\n", "\r\n"] {
        let (mut owner, shared, root) = setup("", RuntimeOptions::default(), 3, true);
        let root = Rc::new(root);
        let weak = Rc::downgrade(&root);
        owner
            .register(
                "Probe::active",
                NativeFunction::reentrant(
                    NativeSignature::new(
                        vec![NativeType::Callable, NativeType::Callable, NativeType::Any],
                        NativeType::Any,
                    ),
                    move |context, args| {
                        let root = weak.upgrade().unwrap();
                        let mut a = PreparedFiber::new();
                        let mut b = PreparedFiber::new();
                        scope(context, &root, |scope| {
                            let mut left = scope.child(&mut a.peer).unwrap();
                            let mut right = scope.child(&mut b.peer).unwrap();
                            left.run(args[0].clone(), &args[2..], &mut a.stack, |mut left| {
                                assert_eq!(yielded(left.start().unwrap()), Value::Int(7));
                                right
                                    .run(args[1].clone(), &args[2..], &mut b.stack, |mut right| {
                                        assert_eq!(yielded(right.start().unwrap()), Value::Int(19));
                                        assert_eq!(
                                            complete(left.resume(Value::Int(3)).unwrap()).unwrap(),
                                            Value::Int(10)
                                        );
                                        complete(right.resume(Value::Int(4)).unwrap())
                                    })
                                    .unwrap()
                            })
                            .unwrap()
                        })?
                    },
                ),
            )
            .unwrap();
        let source = "class Box{$n=0;}\nfunction make($n){return function(){return $n;};}\nfunction left($box){$read=make(7);Probe::collect();$v=Probe::suspend($read());Probe::collect();$box->n+=1;return $read()+$v;}\nfunction right($box){$local=19;Probe::suspend($local);Probe::collect();$box->n+=10;return $local;}\nfunction parent(){$local=71;$read=make(8);$box=new Box();$v=Probe::active(left,right,$box);Probe::collect();return [$local,$read(),$box->n,$v];}\n$answer=parent();".replace('\n',newline);
        owner.execute_source(&source, &mut Vec::new()).unwrap();
        assert_eq!(
            owner.get_global("answer"),
            Some(&Value::list(vec![
                Value::Int(71),
                Value::Int(8),
                Value::Int(11),
                Value::Int(19)
            ]))
        );
        assert_eq!(shared.admitted_count.get(), 1);
        shared.restore(&mut owner);
        assert_eq!(owner.environments.cursor.active, [0]);
        assert!(owner.execution.stack.is_empty());
    }
}

#[test]
fn diagnostic_ancestry_and_failed_assignment_survive_child_exception() {
    for newline in ["\n", "\r\n"] {
        let (mut owner, shared, root) = setup("", RuntimeOptions::default(), 2, true);
        let root = Rc::new(root);
        let _slot = register_single(&mut owner, &root, false);
        owner.execute_source(&"function explode($v){Probe::suspend(1);throw new Error('failure');}\nfunction parent(){$saved=7;try{$saved=Probe::active(explode,null);}catch(Error $e){}return $saved;}\n$answer=parent();".replace('\n',newline),&mut Vec::new()).unwrap();
        assert_eq!(owner.get_global("answer"), Some(&Value::Int(7)));
        let err = owner
            .execute_source(
                &"function outer(){return Probe::active(explode,null);}\nouter();"
                    .replace('\n', newline),
                &mut Vec::new(),
            )
            .unwrap_err();
        assert!(err.trace.iter().any(|f| f.function == "outer"));
        assert!(err.trace.iter().any(|f| f.function == "explode"));
        shared.restore(&mut owner);
    }
}

#[test]
fn parent_private_and_readonly_rights_do_not_leak_to_children() {
    let (mut owner, shared, root) = setup("", RuntimeOptions::default(), 2, true);
    let root = Rc::new(root);
    let _slot = register_single(&mut owner, &root, false);
    owner.execute_source("class Vault{private readonly $n:int;$entered=false;$denied=0;function __construct(){if(!$this->entered){$this->entered=true;$this->denied=Probe::active(attack,$this);}$this->n=7;}function read(){return $this->n;}}function attack($object){try{$object->__construct();}catch(PropertyError $e){return 5;}return 0;}$object=new Vault();$answer=[$object->read(),$object->denied];",&mut Vec::new()).unwrap();
    assert_eq!(
        owner.get_global("answer"),
        Some(&Value::list(vec![Value::Int(7), Value::Int(5)]))
    );
    shared.restore(&mut owner);
}

#[test]
fn active_output_uses_existing_parent_bytes_and_resume_exception() {
    let options = RuntimeOptions {
        max_output_bytes: Some(4),
        ..Default::default()
    };
    let (mut owner, shared, root) = setup("", options, 2, true);
    let root = Rc::new(root);
    let _slot = register_single(&mut owner, &root, true);
    let mut output = Vec::new();
    owner.execute_source("function work($v){$saved=7;echo 'é';try{$saved=Probe::suspend(1);}catch(ProbeError $e){}return $saved;}echo 'a';$answer=Probe::active(work,null);echo 'b';",&mut output).unwrap();
    assert_eq!(output, "aéb".as_bytes());
    assert_eq!(owner.get_global("answer"), Some(&Value::Int(7)));
    shared.restore(&mut owner);
}

#[test]
fn cancellation_and_exit_propagate_to_parent_without_finishing_assignment() {
    for cancel in [false, true] {
        let flag = Arc::new(AtomicBool::new(false));
        let (mut owner, shared, root) = setup(
            "",
            RuntimeOptions {
                interrupt_flag: Some(flag.clone()),
                ..Default::default()
            },
            2,
            true,
        );
        let root = Rc::new(root);
        let _slot = register_single(&mut owner, &root, false);
        owner
            .register(
                "Probe::cancel",
                NativeFunction::new(
                    NativeSignature::new(vec![], NativeType::Null),
                    move |_, _| {
                        flag.store(cancel, Ordering::Release);
                        Ok(Value::Null)
                    },
                ),
            )
            .unwrap();
        let result=owner.execute_source_outcome("function work($v){Probe::suspend(1);Probe::cancel();exit 23;}$saved=7;$saved=Probe::active(work,null);",&mut Vec::new());
        if cancel {
            assert!(result.unwrap_err().message.contains("interrupted"));
        } else {
            assert_eq!(result.unwrap(), crate::ExecutionOutcome::Exited(23));
        }
        assert_eq!(owner.get_global("saved"), Some(&Value::Int(7)));
        shared.restore(&mut owner);
    }
}

#[test]
fn host_panic_returns_world_and_discards_prepared_child() {
    let (mut owner, shared, root) = setup("", RuntimeOptions::default(), 2, true);
    let root = Rc::new(root);
    let slot = register_single(&mut owner, &root, false);
    owner
        .register(
            "Probe::panic",
            NativeFunction::new(NativeSignature::new(vec![], NativeType::Null), |_, _| {
                panic!("fixture host panic")
            }),
        )
        .unwrap();
    let calls = Rc::new(Cell::new(0));
    let count = calls.clone();
    owner.add_execution_cleanup(move || {
        count.set(count.get() + 1);
        Ok(())
    });
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| owner.execute_source(
            "function work($v){Probe::suspend(1);Probe::panic();}Probe::active(work,null);",
            &mut Vec::new()
        )))
        .is_err()
    );
    assert!(slot.take().is_none());
    assert_eq!(shared.admitted_count.get(), 1);
    assert!(Rc::ptr_eq(&owner.native_identity(), &shared.identity));
    // Parent frames were never lent to the child; only the ordinary parent's
    // host-unwind state remains. The caller is not resumed after a host panic.
    assert!(!owner.execution.stack.is_empty());
    drop(owner);
    assert_eq!(calls.get(), 1);
}

#[test]
fn direct_and_fiber_invocation_keep_exact_instruction_and_recursion_limits() {
    let source = "function work($v){return 42;}function parent(){$saved=7;$saved=Probe::active(work,null);return $saved;}$answer=parent();";
    let build = |active, options| {
        let (mut owner, shared, root) = setup("", options, 2, true);
        let root = Rc::new(root);
        let slot = if active {
            Some(register_single(&mut owner, &root, false))
        } else {
            owner
                .register(
                    "Probe::active",
                    NativeFunction::reentrant(
                        NativeSignature::new(
                            vec![NativeType::Callable, NativeType::Any],
                            NativeType::Any,
                        ),
                        |context, args| context.invoke(args[0].clone(), &args[1..]),
                    ),
                )
                .unwrap();
            None
        };
        (owner, shared, root, slot)
    };
    let (mut baseline, _, _, _) = build(false, RuntimeOptions::default());
    baseline.execute_source(source, &mut Vec::new()).unwrap();
    let exact = baseline.execution.steps;
    for options in [
        RuntimeOptions {
            instruction_limit: Some(exact),
            ..Default::default()
        },
        RuntimeOptions {
            instruction_limit: Some(exact - 1),
            ..Default::default()
        },
        RuntimeOptions {
            recursion_limit: 3,
            ..Default::default()
        },
        RuntimeOptions {
            recursion_limit: 2,
            ..Default::default()
        },
    ] {
        let (mut direct, _, _, _) = build(false, options.clone());
        let (mut fibers, shared, _root, _slot) = build(true, options);
        assert_eq!(
            direct.execute_source(source, &mut Vec::new()),
            fibers.execute_source(source, &mut Vec::new())
        );
        assert_eq!(direct.execution.steps, fibers.execution.steps);
        assert_eq!(direct.get_global("answer"), fibers.get_global("answer"));
        assert_eq!(shared.admitted_count.get(), 1);
        shared.restore(&mut fibers);
    }
}

#[test]
fn failed_parent_output_rejects_active_scope_without_world_transfer() {
    let (mut owner, shared, root) = setup(
        "",
        RuntimeOptions {
            max_output_bytes: Some(0),
            ..Default::default()
        },
        2,
        true,
    );
    let root = Rc::new(root);
    let _slot = register_single(&mut owner, &root, false);
    owner
        .register(
            "Probe::ignore",
            NativeFunction::new(
                NativeSignature::new(vec![], NativeType::Null),
                |context, _| {
                    let _ = context.output.write_all(b"x");
                    Ok(Value::Null)
                },
            ),
        )
        .unwrap();
    let mut output = b"seed".to_vec();
    assert!(
        owner
            .execute_source(
                "function work($v){return 42;}Probe::ignore();Probe::active(work,null);",
                &mut output
            )
            .is_err()
    );
    assert_eq!(shared.transfers.get(), 0);
    assert_eq!(output, b"seed");
    shared.restore(&mut owner);
}

#[test]
fn module_initialization_and_child_capacity_fail_without_losing_the_caller() {
    // Exercise real require initialization. The module and parent both remain
    // usable after the native boundary refuses to transfer the world.
    struct File(std::path::PathBuf);
    impl Drop for File {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    let file = File(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(format!("active-module-{}.scripta", std::process::id())),
    );
    std::fs::write(
        &file.0,
        "try{Probe::active(work,null);}catch(ProbeLimitError $e){} $loaded=7;",
    )
    .unwrap();
    let (mut owner, shared, root) = setup(
        "function work($v){return 42;}",
        RuntimeOptions::default(),
        2,
        true,
    );
    let root = Rc::new(root);
    let _slot = register_single(&mut owner, &root, false);
    owner
        .set_global(
            "module",
            Value::String(file.0.to_string_lossy().into_owned()),
        )
        .unwrap();
    owner
        .execute_source("require $module; $answer=9;", &mut Vec::new())
        .unwrap();
    assert_eq!(owner.get_global("answer"), Some(&Value::Int(9)));
    assert_eq!(shared.transfers.get(), 0);
    shared.restore(&mut owner);

    let (mut owner, shared, root) = setup("", RuntimeOptions::default(), 1, true);
    let root = Rc::new(root);
    let weak = Rc::downgrade(&root);
    owner
        .register(
            "Probe::capacity",
            NativeFunction::reentrant(
                NativeSignature::new(vec![], NativeType::Null),
                move |context, _| {
                    let root = weak.upgrade().unwrap();
                    let mut peer = PreparedPeer::new();
                    let result = scope(context, &root, |scope| {
                        scope.child(&mut peer).err().unwrap()
                    })?;
                    Err(context.error(result))
                },
            ),
        )
        .unwrap();
    owner
        .execute_source(
            "$saved=7;try{$saved=Probe::capacity();}catch(ProbeLimitError $e){} $answer=$saved;",
            &mut Vec::new(),
        )
        .unwrap();
    assert_eq!(owner.get_global("answer"), Some(&Value::Int(7)));
    assert_eq!(shared.admitted_count.get(), 1);
    shared.restore(&mut owner);
}
