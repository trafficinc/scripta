use super::*;

#[test]
fn expired_negative_cache_does_not_retain_or_shadow_redeclared_callable() {
    let (mut owner, _, root) = setup(
        "function work($f){return $f();}",
        RuntimeOptions::default(),
        2,
        true,
    );
    let session = Session::new(&owner, root);
    let target = owner.get_callable("work").unwrap();
    let Value::Callable(callable) = &target else {
        panic!("fixture callable");
    };
    let weak = Rc::downgrade(&callable.0);
    assert!(session.prepare(&owner, &target).is_none());
    owner.environments.scope_mut(0).functions.remove("work");
    drop(target);
    owner.collect_garbage();
    assert!(
        weak.upgrade().is_none(),
        "negative decision must not retain callable data"
    );
    owner
        .execute_source("function work(){return 42;}", &mut Vec::new())
        .unwrap();
    let fresh = owner.get_callable("work").unwrap();
    let Value::Callable(callable) = &fresh else {
        panic!("fixture callable");
    };
    assert!(!std::ptr::eq(weak.as_ptr(), Rc::as_ptr(&callable.0)));
    let proof = session.prepare(&owner, &fresh).unwrap();
    assert!(proof.valid(&owner));
    assert!(Rc::ptr_eq(
        &proof,
        &session.prepare(&owner, &fresh).unwrap()
    ));
    assert_eq!(session.cache.borrow().len(), 2);
    assert!(session.cache.borrow()[0].target.upgrade().is_none());
    assert_eq!(
        owner.invoke(fresh, &[], &mut Vec::new()).unwrap(),
        Value::Int(42)
    );
}

#[test]
fn callable_cache_stays_bounded_and_full_cache_still_analyzes_new_targets() {
    let (mut owner, _, root) = setup("", RuntimeOptions::default(), 2, true);
    let session = Session::new(&owner, root);
    for index in 0..MAX_TASKS + 2 {
        let name = format!("work{index}");
        owner
            .execute_source(&format!("function {name}(){{return 42;}}"), &mut Vec::new())
            .unwrap();
        let target = owner.get_callable(&name).unwrap();
        let proof = session.prepare(&owner, &target).unwrap();
        assert!(proof.valid(&owner));
        assert_eq!(session.cache.borrow().len(), (index + 1).min(MAX_TASKS));
    }
    owner
        .execute_source("function dynamic($f){return $f();}", &mut Vec::new())
        .unwrap();
    assert!(
        session
            .prepare(&owner, &owner.get_callable("dynamic").unwrap())
            .is_none()
    );
    assert_eq!(session.cache.borrow().len(), MAX_TASKS);
}

#[test]
fn foreign_world_cannot_change_a_live_handle_or_admit_its_callable() {
    let source = "function work(){return 42;}";
    let (mut owner, shared, root) = setup(source, RuntimeOptions::default(), 2, true);
    let mut foreign = Runtime::new();
    foreign.execute_source(source, &mut Vec::new()).unwrap();
    let foreign_target = foreign.get_callable("work").unwrap();
    let target = owner.get_callable("work").unwrap();
    let session = Session::new(&owner, root);
    let mut bytes = Vec::new();
    let span = crate::Span::new(7, 11);
    let ticket = session
        .create(
            &InvocationContext {
                runtime: &mut owner,
                output: &mut bytes,
                span,
            },
            target.clone(),
        )
        .unwrap();
    {
        let mut context = InvocationContext {
            runtime: &mut foreign,
            output: &mut bytes,
            span,
        };
        assert_eq!(
            session.create(&context, target).unwrap_err().kind,
            "FiberStateError"
        );
        for result in [
            session.start(&mut context, ticket, &[]),
            session.resume(&mut context, ticket, Resume::Value(Value::Null)),
        ] {
            let error = match result {
                Err(error) => error,
                Ok(_) => panic!("foreign world entered handle"),
            };
            assert_eq!(error.exception_kind(), Some("FiberStateError"));
            assert_eq!(error.diagnostic().unwrap().span, span);
        }
        assert_eq!(
            session.cancel(&mut context, ticket).unwrap_err().kind,
            "FiberStateError"
        );
        assert_eq!(
            session.release(&mut context, ticket).unwrap_err().kind,
            "FiberStateError"
        );
    }
    assert_eq!(session.status(ticket).unwrap(), Status::New);
    assert_eq!(shared.admitted_count.get(), 2);
    assert_eq!(shared.transfers.get(), 0);
    {
        let mut context = InvocationContext {
            runtime: &mut owner,
            output: &mut bytes,
            span,
        };
        match session.start(&mut context, ticket, &[]).unwrap() {
            lifecycle::Event::Returned(result) => assert_eq!(result.unwrap(), Value::Int(42)),
            lifecycle::Event::Suspended(_) => panic!("plain callable suspended"),
        }
        session.release(&mut context, ticket).unwrap();
        assert_eq!(
            session.create(&context, foreign_target).unwrap_err().kind,
            "TypeError"
        );
    }
    assert_eq!(session.borrowed.get(), 1);
    assert_eq!(shared.admitted_count.get(), 1);
    assert!(bytes.is_empty());
    shared.restore(&mut owner);
}

fn program(source: &str) -> scr_ast::Program {
    scr_parser::parse(&scr_lexer::lex(source).unwrap()).unwrap()
}
fn execute(
    source: &str,
    options: RuntimeOptions,
    capacity: usize,
) -> (
    Runtime,
    Rc<Session>,
    Vec<u8>,
    Result<crate::ExecutionOutcome, crate::RuntimeError>,
) {
    let (mut owner, _, root) = setup("", options, capacity, true);
    let session = Session::new(&owner, root);
    session.bind(&mut owner);
    let mut output = Vec::new();
    let result = session.execute(&mut owner, &program(source), &mut output);
    (owner, session, output, result)
}

#[test]
fn parent_continues_between_start_and_resume_of_owned_stack() {
    let (owner, session, output, result) = execute(
        "class Box{$n=0;}function work($box){$local=71;$box->n+=1;$reply=Probe::suspend($local);$box->n+=10;return [$local,$reply,$box->n];}$box=new Box();$fiber=Probe::create(work);$first=Probe::start($fiber,[$box]);$box->n+=100;$status=$fiber->status;$second=Probe::resume($fiber,19);$done=$fiber->status;Probe::close($fiber);",
        RuntimeOptions::default(),
        3,
    );
    result.unwrap();
    assert!(output.is_empty());
    assert_eq!(
        owner.get_global("first"),
        Some(&Value::list(vec![
            Value::String("suspended".into()),
            Value::Int(71)
        ]))
    );
    assert_eq!(
        owner.get_global("status"),
        Some(&Value::String("Suspended".into()))
    );
    assert_eq!(
        owner.get_global("second"),
        Some(&Value::list(vec![
            Value::String("completed".into()),
            Value::list(vec![Value::Int(71), Value::Int(19), Value::Int(111)])
        ]))
    );
    assert_eq!(
        owner.get_global("done"),
        Some(&Value::String("Completed".into()))
    );
    assert_eq!(session.borrowed.get(), 0);
    assert_eq!(session.owned.get(), 1);
    assert_eq!(session.root.shared.admitted_count.get(), 1);
}

#[test]
fn simple_function_selects_borrowed_execution_and_rejects_terminal_resume() {
    let (owner, session, _, result) = execute(
        "function work($n){return $n+1;}$fiber=Probe::create(work);$answer=Probe::start($fiber,[41]);$status=$fiber->status;$invalid=false;try{Probe::resume($fiber,null);}catch(FiberStateError $e){$invalid=true;}Probe::close($fiber);",
        RuntimeOptions::default(),
        2,
    );
    result.unwrap();
    assert_eq!(session.borrowed.get(), 1);
    assert_eq!(session.owned.get(), 0);
    assert_eq!(session.root.shared.transfers.get(), 0);
    assert_eq!(owner.get_global("invalid"), Some(&Value::Bool(true)));
    assert_eq!(
        owner.get_global("answer"),
        Some(&Value::list(vec![
            Value::String("completed".into()),
            Value::Int(42)
        ]))
    );
}

#[test]
fn owned_output_hints_refresh_after_parent_writes_and_use_one_utf8_budget() {
    let (mut owner, _, root) = setup(
        "",
        RuntimeOptions {
            max_output_bytes: Some(7),
            ..Default::default()
        },
        2,
        true,
    );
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
    let session = Session::new(&owner, root);
    session.bind(&mut owner);
    let mut output = Vec::new();
    session.execute(&mut owner,&program("function work(){echo 'é';$before=Probe::metrics();Probe::suspend($before);$after=Probe::metrics();echo 'cd';return $after;}echo 'a';$fiber=Probe::create(work);$before=Probe::start($fiber,[]);echo 'b';$after=Probe::resume($fiber,null);echo '!';"),&mut output).unwrap();
    assert_eq!(output, "aébcd!".as_bytes());
    assert_eq!(
        owner.get_global("before"),
        Some(&Value::list(vec![
            Value::String("suspended".into()),
            Value::list(vec![Value::Int(3), Value::Int(4)])
        ]))
    );
    assert_eq!(
        owner.get_global("after"),
        Some(&Value::list(vec![
            Value::String("completed".into()),
            Value::list(vec![Value::Int(4), Value::Int(3)])
        ]))
    );
    assert_eq!(session.owned.get(), 1);
    assert!(session.services.get() > 0);
}

#[test]
fn cancellation_and_session_teardown_release_parked_stacks_before_native_cleanup() {
    let (mut owner, _, root) = setup("", RuntimeOptions::default(), 3, true);
    let session = Session::new(&owner, root);
    session.bind(&mut owner);
    let calls = Rc::new(Cell::new(0));
    let count = calls.clone();
    let weak = Rc::downgrade(&session);
    owner.add_execution_cleanup(move || {
        if let Some(s) = weak.upgrade() {
            assert_eq!(s.root.shared.admitted_count.get(), 1);
        }
        count.set(count.get() + 1);
        Ok(())
    });
    session.execute(&mut owner,&program("function work(){ $read=function(){return 71;};Probe::suspend(1);return $read();}$a=Probe::create(work);$b=Probe::create(work);Probe::start($a,[]);Probe::start($b,[]);Probe::cancel($a);Probe::close($a);"),&mut Vec::new()).unwrap();
    assert_eq!(calls.get(), 1);
    assert_eq!(session.root.shared.admitted_count.get(), 1);
    owner.collect_garbage();
    assert_eq!(owner.environments.live, 1);
}

#[test]
fn cancelled_stack_can_be_reused_and_generations_reject_old_handles() {
    let (owner, session, output, result) = execute(
        "function work(){Probe::suspend(1);return 42;}$a=Probe::create(work);Probe::start($a,[]);Probe::close($a);$b=Probe::create(work);$stale=false;try{Probe::start($a,[]);}catch(FiberStateError $e){$stale=true;}Probe::start($b,[]);$answer=Probe::resume($b,null);",
        RuntimeOptions::default(),
        2,
    );
    result.unwrap();
    assert!(output.is_empty());
    assert_eq!(owner.get_global("stale"), Some(&Value::Bool(true)));
    assert_eq!(
        owner.get_global("answer"),
        Some(&Value::list(vec![
            Value::String("completed".into()),
            Value::Int(42)
        ]))
    );
    assert_eq!(session.owned.get(), 2);
}

#[test]
fn exact_handle_capacity_counts_new_and_completed_entries_until_closed() {
    let (owner, session, _, result) = execute(
        "function work(){return 42;}$a=Probe::create(work);$b=Probe::create(work);Probe::start($a,[]);$bounded=false;try{$extra=Probe::create(work);}catch(ProbeLimitError $e){$bounded=true;}Probe::close($a);$c=Probe::create(work);$answer=Probe::start($c,[]);",
        RuntimeOptions::default(),
        3,
    );
    result.unwrap();
    assert_eq!(owner.get_global("bounded"), Some(&Value::Bool(true)));
    assert_eq!(session.root.shared.admitted_count.get(), 1);
}

#[test]
fn close_preserves_reused_slots_and_unwinds_only_the_selected_live_handle() {
    let (mut owner, session, output, result) = execute(
        "class Box{$n=0;}function pure(){return 42;}function work($box){$box->n+=1;Probe::suspend(7);$box->n+=100;return $box->n;}
         $box=new Box();$a=Probe::create(pure);Probe::close($a);
         $double=false;try{Probe::close($a);}catch(FiberStateError $e){$double=true;}
         $b=Probe::create(work);Probe::start($b,[$box]);Probe::close($b);
         $after_cancel=$box->n;$c=Probe::create(pure);$answer=Probe::start($c,[]);
         $stale_a=false;try{Probe::close($a);}catch(FiberStateError $e){$stale_a=true;}
         $stale_b=false;try{Probe::close($b);}catch(FiberStateError $e){$stale_b=true;}
         $bounded=false;try{Probe::create(pure);}catch(ProbeLimitError $e){$bounded=true;}
         $status=$c->status;Probe::close($c);
         $d=Probe::create(work);Probe::start($d,[$box]);$last=Probe::resume($d,null);Probe::close($d);",
        RuntimeOptions::default(),
        2,
    );
    result.unwrap();
    assert!(output.is_empty());
    for name in ["double", "stale_a", "stale_b", "bounded"] {
        assert_eq!(owner.get_global(name), Some(&Value::Bool(true)), "{name}");
    }
    assert_eq!(owner.get_global("after_cancel"), Some(&Value::Int(1)));
    assert_eq!(
        owner.get_global("status"),
        Some(&Value::String("Completed".into()))
    );
    for (name, expected) in [("answer", 42), ("last", 102)] {
        assert_eq!(
            owner.get_global(name),
            Some(&Value::list(vec![
                Value::String("completed".into()),
                Value::Int(expected)
            ]))
        );
    }
    assert_eq!(session.borrowed.get(), 1);
    assert_eq!(session.owned.get(), 2);
    assert_eq!(session.root.shared.admitted_count.get(), 1);
    owner.collect_garbage();
    // The retained Box owns its field scope in addition to globals.
    assert_eq!(owner.environments.live, 2);
}

#[test]
fn parent_continues_then_resumes_older_stack_while_newer_is_parked() {
    let (owner, session, _, result) = execute(
        "function work($n){$read=function(){return $n;};Probe::suspend($n);Probe::collect();return $read();}$a=Probe::create(work);$b=Probe::create(work);Probe::start($a,[71]);Probe::start($b,[29]);$left=Probe::resume($a,null);$middle=5;$right=Probe::resume($b,null);",
        RuntimeOptions::default(),
        3,
    );
    result.unwrap();
    assert_eq!(owner.get_global("middle"), Some(&Value::Int(5)));
    assert_eq!(
        owner.get_global("left"),
        Some(&Value::list(vec![
            Value::String("completed".into()),
            Value::Int(71)
        ]))
    );
    assert_eq!(
        owner.get_global("right"),
        Some(&Value::list(vec![
            Value::String("completed".into()),
            Value::Int(29)
        ]))
    );
    assert_eq!(session.owned.get(), 2);
}

#[test]
fn inline_completion_with_parked_peers_keeps_parent_world_roots_and_grants() {
    let (mut owner, shared, root) = setup("", RuntimeOptions::default(), 4, true);
    let weak = Rc::downgrade(&shared);
    owner
        .register(
            "Probe::transfers",
            NativeFunction::new(
                NativeSignature::new(vec![], NativeType::Int),
                move |_, _| Ok(Value::Int(weak.upgrade().unwrap().transfers.get() as i64)),
            ),
        )
        .unwrap();
    let session = Session::new(&owner, root);
    session.bind(&mut owner);
    let mut output = Vec::new();
    session.execute(&mut owner, &program(
        "function work($n){$read=function(){return $n;};Probe::suspend($n);Probe::collect();return $read();}
         function plain($n){return $n+1;}
         class Vault{private readonly $n:int;function __construct(){$c=Probe::create(plain);$v=Probe::start($c,[41]);Probe::close($c);$this->n=$v[1];}function read(){return $this->n;}}
         function parent(){$local=71;$a=Probe::create(work);$b=Probe::create(work);
         Probe::start($a,[19]);Probe::start($b,[29]);$before=Probe::transfers();
         $vault=new Vault();$after=Probe::transfers();Probe::collect();
         $left=Probe::resume($a,null);$before_one=Probe::transfers();
         $c=Probe::create(plain);$value=Probe::start($c,[6]);Probe::close($c);
         $after_one=Probe::transfers();Probe::collect();$right=Probe::resume($b,null);
         Probe::close($a);Probe::close($b);
         return [$local,$before,$after,$before_one,$after_one,$vault->read(),$value,$left,$right];}
         $answer=parent();"
    ), &mut output).unwrap();
    assert!(output.is_empty());
    let completed = |n| Value::list(vec![Value::String("completed".into()), Value::Int(n)]);
    assert_eq!(
        owner.get_global("answer"),
        Some(&Value::list(vec![
            Value::Int(71),
            Value::Int(8),
            Value::Int(8),
            Value::Int(12),
            Value::Int(12),
            Value::Int(42),
            completed(7),
            completed(19),
            completed(29),
        ]))
    );
    assert_eq!(session.borrowed.get(), 2);
    assert_eq!(session.owned.get(), 2);
    assert_eq!(shared.transfers.get(), 16);
    assert_eq!(shared.admitted_count.get(), 1);
    owner.collect_garbage();
    assert_eq!(owner.environments.live, 1);
    assert_eq!(owner.environments.cursor.active, [0]);
    assert!(owner.execution.stack.is_empty());
}

#[test]
fn inline_host_panic_with_parked_peer_restores_world_before_session_teardown() {
    let (mut owner, shared, root) = setup("", RuntimeOptions::default(), 3, true);
    owner
        .register(
            "Plain::panic",
            NativeFunction::new(NativeSignature::new(vec![], NativeType::Int), |_, _| {
                panic!("fixture inline host panic")
            }),
        )
        .unwrap();
    let session = Session::new(&owner, root);
    session.bind(&mut owner);
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        session.execute(&mut owner, &program(
            "function parked(){$read=function(){return 71;};Probe::suspend(1);return $read();}
             function bad(){return Plain::panic();}
             function parent(){$local=19;$a=Probe::create(parked);Probe::start($a,[]);$b=Probe::create(bad);Probe::start($b,[]);}parent();"
        ), &mut Vec::new())
    })).is_err());
    assert_eq!(session.borrowed.get(), 1);
    assert_eq!(session.owned.get(), 1);
    assert!(session.closed.get());
    assert!(Rc::ptr_eq(&owner.native_identity(), &shared.identity));
    assert_eq!(shared.admitted_count.get(), 1);
    let state = shared.state.borrow();
    assert_eq!(state.running.unwrap().ticket, session.root.ticket);
    assert!(state.entries.iter().all(|entry| entry.cursor.is_none()));
    drop(state);
    assert_eq!(owner.environments.cursor.current, 0);
    assert_eq!(owner.environments.cursor.active, [0]);
    owner.collect_garbage();
    assert_eq!(owner.environments.live, 1);
}

#[test]
fn output_plus_one_is_sticky_even_when_script_catches_the_child_error() {
    let (mut owner, _, root) = setup(
        "",
        RuntimeOptions {
            max_output_bytes: Some(1),
            ..Default::default()
        },
        2,
        true,
    );
    owner
        .register(
            "Probe::ignoreWrite",
            NativeFunction::new(
                NativeSignature::new(vec![], NativeType::Null),
                |context, _| {
                    let _ = context.output.write_all("é".as_bytes());
                    Ok(Value::Null)
                },
            ),
        )
        .unwrap();
    let session = Session::new(&owner, root);
    session.bind(&mut owner);
    let mut output = Vec::new();
    let result=session.execute(&mut owner,&program("function work(){Probe::suspend(1);Probe::ignoreWrite();}$fiber=Probe::create(work);Probe::start($fiber,[]);$caught=false;try{Probe::resume($fiber,null);}catch(OutputError $e){$caught=true;}echo 'x';"),&mut output);
    assert!(result.is_err());
    assert!(output.is_empty());
    assert_eq!(owner.get_global("caught"), Some(&Value::Bool(true)));
    assert_eq!(session.root.shared.admitted_count.get(), 1);
}

#[test]
fn parent_host_panic_cancels_children_and_restores_owned_world() {
    let (mut owner, _, root) = setup("", RuntimeOptions::default(), 2, true);
    let identity = owner.native_identity();
    let session = Session::new(&owner, root);
    session.bind(&mut owner);
    owner
        .register(
            "Probe::panic",
            NativeFunction::new(NativeSignature::new(vec![], NativeType::Null), |_, _| {
                panic!("fixture host panic")
            }),
        )
        .unwrap();
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(||session.execute(&mut owner,&program("function work(){Probe::suspend(1);}$fiber=Probe::create(work);Probe::start($fiber,[]);Probe::panic();"),&mut Vec::new()))).is_err());
    assert_eq!(session.root.shared.admitted_count.get(), 1);
    assert!(Rc::ptr_eq(&identity, &owner.native_identity()));
    assert!(session.closed.get());
}

#[test]
fn binding_changed_after_create_falls_back_to_owned_before_running() {
    let (mut owner, _, root) = setup(
        "function work(){return Leaf::value();}function pause(){return Probe::suspend(19);}",
        RuntimeOptions::default(),
        2,
        true,
    );
    owner
        .register(
            "Leaf::value",
            NativeFunction::new(NativeSignature::new(vec![], NativeType::Int), |_, _| {
                Ok(Value::Int(42))
            }),
        )
        .unwrap();
    owner
        .register(
            "Probe::swap",
            NativeFunction::reentrant(
                NativeSignature::new(vec![], NativeType::Null),
                |context, _| {
                    context
                        .runtime
                        .environments
                        .scope_mut(0)
                        .functions
                        .remove("Leaf::value");
                    context
                        .runtime
                        .register(
                            "Leaf::value",
                            NativeFunction::reentrant(
                                NativeSignature::new(vec![], NativeType::Int),
                                |context, _| {
                                    context
                                        .invoke(context.runtime.get_callable("pause").unwrap(), &[])
                                },
                            ),
                        )
                        .unwrap();
                    Ok(Value::Null)
                },
            ),
        )
        .unwrap();
    let session = Session::new(&owner, root);
    session.bind(&mut owner);
    session.execute(&mut owner,&program("$fiber=Probe::create(work);Probe::swap();$first=Probe::start($fiber,[]);$parent=7;$answer=Probe::resume($fiber,23);"),&mut Vec::new()).unwrap();
    assert_eq!(session.borrowed.get(), 0);
    assert_eq!(session.owned.get(), 1);
    assert_eq!(
        owner.get_global("first"),
        Some(&Value::list(vec![
            Value::String("suspended".into()),
            Value::Int(19)
        ]))
    );
    assert_eq!(
        owner.get_global("answer"),
        Some(&Value::list(vec![
            Value::String("completed".into()),
            Value::Int(23)
        ]))
    );
}

#[test]
fn suspension_in_default_initializer_uses_owned_execution() {
    let (owner, session, _, result) = execute(
        "function work($n=Probe::suspend(7)){return $n;}$fiber=Probe::create(work);$first=Probe::start($fiber,[]);$parent=31;$answer=Probe::resume($fiber,42);",
        RuntimeOptions::default(),
        2,
    );
    result.unwrap();
    assert_eq!(session.borrowed.get(), 0);
    assert_eq!(session.owned.get(), 1);
    assert_eq!(
        owner.get_global("answer"),
        Some(&Value::list(vec![
            Value::String("completed".into()),
            Value::Int(42)
        ]))
    );
}

#[test]
fn explicit_exit_from_borrowed_and_owned_fibers_remains_an_exit() {
    for yielded in [false, true] {
        let source = if yielded {
            "function work(){Probe::suspend(1);exit 23;}$fiber=Probe::create(work);Probe::start($fiber,[]);Probe::resume($fiber,null);"
        } else {
            "function work(){exit 23;}$fiber=Probe::create(work);Probe::start($fiber,[]);"
        };
        let (_, session, _, result) = execute(source, RuntimeOptions::default(), 2);
        assert_eq!(result.unwrap(), crate::ExecutionOutcome::Exited(23));
        assert_eq!(session.root.shared.admitted_count.get(), 1);
    }
}

#[test]
fn writer_panic_during_output_service_unwinds_actor_before_parent_restore() {
    struct Writer;
    impl Write for Writer {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            panic!("fixture writer panic")
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let (mut owner, _, root) = setup("", RuntimeOptions::default(), 2, true);
    let identity = owner.native_identity();
    let session = Session::new(&owner, root);
    session.bind(&mut owner);
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(||session.execute(&mut owner,&program("function work(){Probe::suspend(1);echo 'x';}$fiber=Probe::create(work);Probe::start($fiber,[]);Probe::resume($fiber,null);"),&mut Writer))).is_err());
    assert_eq!(session.root.shared.admitted_count.get(), 1);
    assert!(Rc::ptr_eq(&identity, &owner.native_identity()));
    assert!(session.closed.get());
}

#[test]
fn cancelled_execution_tears_down_parked_children_before_cleanup() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let flag = Arc::new(AtomicBool::new(false));
    let raised = flag.clone();
    let (mut owner, _, root) = setup(
        "",
        RuntimeOptions {
            interrupt_flag: Some(flag),
            ..Default::default()
        },
        2,
        true,
    );
    owner
        .register(
            "Probe::stop",
            NativeFunction::new(
                NativeSignature::new(vec![], NativeType::Null),
                move |_, _| {
                    raised.store(true, Ordering::Release);
                    Ok(Value::Null)
                },
            ),
        )
        .unwrap();
    let session = Session::new(&owner, root);
    session.bind(&mut owner);
    let result=session.execute(&mut owner,&program("function work(){try{Probe::suspend(1);}finally{echo 'never';}}$fiber=Probe::create(work);Probe::start($fiber,[]);Probe::stop();"),&mut Vec::new());
    assert!(result.unwrap_err().message.contains("interrupted"));
    assert_eq!(session.root.shared.admitted_count.get(), 1);
    assert!(session.closed.get());
}

#[test]
fn interrupted_resume_and_uncaught_child_exception_keep_control_signals() {
    let (mut owner, _, root) = setup(
        "function work(){Probe::suspend(1);throw new Error('failure');}",
        RuntimeOptions::default(),
        2,
        true,
    );
    let session = Session::new(&owner, root);
    session.bind(&mut owner);
    let error=session.execute(&mut owner,&program("function start_here(){ $fiber=Probe::create(work);Probe::start($fiber,[]);return $fiber;}$fiber=start_here();Probe::resume($fiber,null);"),&mut Vec::new()).unwrap_err();
    assert!(error.message.contains("failure"));
    assert!(error.trace.iter().any(|f| f.function == "work"));
    assert!(error.trace.iter().any(|f| f.function == "start_here"));
    assert_eq!(session.root.shared.admitted_count.get(), 1);
}

#[test]
fn private_and_readonly_grants_stay_with_the_parent_constructor() {
    let (owner, session, _, result) = execute(
        "class Vault{private readonly $n:int;$entered=false;$denied=0;function __construct(){if(!$this->entered){$this->entered=true;$fiber=Probe::create(attack);$result=Probe::start($fiber,[$this]);$this->denied=$result[1];Probe::close($fiber);}$this->n=7;}function read(){return $this->n;}}function attack($object){try{$object->__construct();}catch(PropertyError $e){return 5;}return 0;}$object=new Vault();$answer=[$object->read(),$object->denied];",
        RuntimeOptions::default(),
        2,
    );
    result.unwrap();
    assert_eq!(
        owner.get_global("answer"),
        Some(&Value::list(vec![Value::Int(7), Value::Int(5)]))
    );
    assert_eq!(session.owned.get(), 1);
}

#[test]
fn partial_writer_failure_stays_visible_after_parent_catches_child_error() {
    struct Writer(Vec<u8>);
    impl Write for Writer {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            if self.0.is_empty() {
                self.0.push(b[0]);
                Ok(1)
            } else {
                Err(io::Error::other("fixture short writer"))
            }
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let (mut owner, _, root) = setup("", RuntimeOptions::default(), 2, true);
    owner
        .register(
            "Probe::ignore",
            NativeFunction::new(
                NativeSignature::new(vec![], NativeType::Null),
                |context, _| {
                    let _ = context.output.write_all(b"abc");
                    Ok(Value::Null)
                },
            ),
        )
        .unwrap();
    let session = Session::new(&owner, root);
    session.bind(&mut owner);
    let mut writer = Writer(Vec::new());
    assert!(session.execute(&mut owner,&program("function work(){Probe::suspend(1);Probe::ignore();}$fiber=Probe::create(work);Probe::start($fiber,[]);$caught=false;try{Probe::resume($fiber,null);}catch(OutputError $e){$caught=true;}"),&mut writer).is_err());
    assert_eq!(writer.0, b"a");
    assert_eq!(owner.get_global("caught"), Some(&Value::Bool(true)));
    assert_eq!(session.root.shared.admitted_count.get(), 1);
}

#[test]
fn borrowed_and_owned_execution_charge_identical_instruction_budgets() {
    let run = |owned, limit| {
        let options = RuntimeOptions {
            instruction_limit: limit,
            ..Default::default()
        };
        let (mut owner, _, root) = setup("function work($n){return $n+1;}", options, 2, true);
        let session = Session::new(&owner, root);
        session.bind(&mut owner);
        if owned {
            let Value::Callable(target) = owner.get_callable("work").unwrap() else {
                unreachable!()
            };
            session.cache.borrow_mut().push(Cache {
                target: Rc::downgrade(&target.0),
                proof: None,
            });
        }
        let result = session.execute(
            &mut owner,
            &program("$fiber=Probe::create(work);$saved=7;$saved=Probe::start($fiber,[41]);"),
            &mut Vec::new(),
        );
        (
            result,
            owner.execution.steps,
            owner.get_global("saved").cloned(),
        )
    };
    let (_, exact, _) = run(false, None);
    for limit in [Some(exact), Some(exact - 1)] {
        assert_eq!(run(false, limit), run(true, limit));
    }
}
