use super::*;
use crate::fibers::FiberOptions;
use crate::{NativeSignature, NativeType};

#[test]
fn repeated_teardown_reclaims_parked_capture_scopes() {
    let mut owner = Runtime::new();
    owner
        .execute_source(
            "function work($n){$read=function(){return $n;};Fiber::suspend($read);return $read();}",
            &mut Vec::new(),
        )
        .unwrap();
    for _ in 0..100 {
        owner
            .execute_source_with_fibers(
                "$f=Fiber::create(work);Fiber::start($f,[7]);$f=null;",
                FiberOptions { max_fibers: 1 },
                &mut Vec::new(),
            )
            .unwrap();
        owner.collect_garbage();
        assert_eq!(owner.environments.live, 1);
        assert_eq!(owner.environments.cursor.active, [0]);
        assert!(owner.environments.cursor.temporary_roots.is_empty());
        assert!(owner.execution.stack.is_empty());
    }
}

#[test]
fn reentrant_host_cannot_start_another_execution_group() {
    let mut owner = Runtime::new();
    owner
        .register(
            "Host::nested",
            NativeFunction::reentrant(
                NativeSignature::new(vec![], NativeType::Bool),
                |context, _| {
                    let error = context
                        .runtime
                        .execute_source_with_fibers(
                            "$never=1;",
                            FiberOptions { max_fibers: 1 },
                            &mut Vec::new(),
                        )
                        .unwrap_err();
                    assert!(error.message.contains("idle runtime"));
                    Ok(Value::Bool(true))
                },
            ),
        )
        .unwrap();
    owner
        .execute_source_with_fibers(
            "$denied=Host::nested();",
            FiberOptions { max_fibers: 1 },
            &mut Vec::new(),
        )
        .unwrap();
    assert_eq!(owner.get_global("denied"), Some(&Value::Bool(true)));
    assert!(owner.get_global("never").is_none());
}

#[test]
fn retained_suspend_binding_cannot_transfer_another_runtime_world() {
    let mut owner = Runtime::new();
    let identity = owner.native_identity();
    let foreign = Rc::new(RefCell::new(Runtime::new()));
    let other = foreign.clone();
    owner
        .register(
            "Host::foreign",
            NativeFunction::reentrant(
                NativeSignature::new(vec![], NativeType::Int),
                move |context, _| {
                    let suspend = context.runtime.get_callable("Fiber::suspend").unwrap();
                    let error = other
                        .borrow_mut()
                        .invoke(suspend, &[Value::Null], &mut Vec::new())
                        .unwrap_err();
                    assert!(error.to_string().contains("foreign runtime world"));
                    Ok(Value::Int(42))
                },
            ),
        )
        .unwrap();
    owner.execute_source_with_fibers("function work(){return Host::foreign();}$f=Fiber::create(work);$answer=Fiber::start($f,[]);Fiber::close($f);",FiberOptions{max_fibers:1},&mut Vec::new()).unwrap();
    assert!(Rc::ptr_eq(&identity, &owner.native_identity()));
    assert_eq!(
        owner.get_global("answer"),
        Some(&Value::list(vec![
            Value::String("completed".into()),
            Value::Int(42)
        ]))
    );
    foreign
        .borrow_mut()
        .execute_source("$answer=7;", &mut Vec::new())
        .unwrap();
    assert_eq!(foreign.borrow().get_global("answer"), Some(&Value::Int(7)));
}

#[test]
fn suspension_output_service_preserves_fatal_interruption_kind() {
    use crate::{InvocationContext, NativeResult, ScriptOutput};
    struct Output(Cell<usize>);
    impl io::Write for Output {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl ScriptOutput for Output {
        fn check(&self) -> NativeResult<()> {
            self.0.set(self.0.get() + 1);
            if self.0.get() >= 2 {
                Err(NativeError::new("Interrupted", "fixture interrupted"))
            } else {
                Ok(())
            }
        }
    }
    let mut owner = Runtime::new();
    owner
        .execute_source("function work(){Fiber::suspend(1);}", &mut Vec::new())
        .unwrap();
    let (shared, root) = Shared::new(&owner, 2).unwrap();
    let session = session::Session::new_shared(&owner, Rc::new(root)).unwrap();
    register_suspend(&mut owner, &shared).unwrap();
    session.bind(&mut owner).unwrap();
    let mut output = Output(Cell::new(0));
    let target = owner.get_callable("work").unwrap();
    let mut context = InvocationContext {
        runtime: &mut owner,
        output: &mut output,
        span: crate::Span::default(),
    };
    let ticket = session.create(&context, target).unwrap();
    match session.start(&mut context, ticket, &[]).unwrap() {
        Event::Returned(Err(error)) => assert!(error.is_interrupted()),
        _ => panic!("output interruption must retain fatal control kind"),
    }
    session.release(&mut context, ticket).unwrap();
    session.shutdown(&mut context);
    shared.restore(&mut owner);
}

#[test]
fn indexed_native_result_uses_proven_path_without_world_transfers() {
    let mut owner = Runtime::new();
    owner
        .register(
            "Host::decode",
            NativeFunction::new(NativeSignature::new(vec![], NativeType::Map), |_, _| {
                Ok(Value::map(vec![(
                    crate::MapKey::String("answer".into()),
                    Value::list(vec![Value::Int(42)]),
                )]))
            }),
        )
        .unwrap();
    owner
        .execute_source(
            "function work(){ $row=Host::decode(); return $row['answer'][-1]; }",
            &mut Vec::new(),
        )
        .unwrap();
    assert!(Proof::prepare(&owner, &owner.get_callable("work").unwrap()).is_some());
    let (shared, root) = Shared::new(&owner, 2).unwrap();
    let session = session::Session::new_shared(&owner, Rc::new(root)).unwrap();
    register_suspend(&mut owner, &shared).unwrap();
    session.bind(&mut owner).unwrap();
    let program = scr_parser::parse(
        &scr_lexer::lex("$f=Fiber::create(work);$answer=Fiber::start($f,[]);Fiber::close($f);")
            .unwrap(),
    )
    .unwrap();
    session
        .execute(&mut owner, &program, &mut Vec::new())
        .unwrap();
    assert_eq!(session.borrowed.get(), 1);
    assert_eq!(session.owned.get(), 0);
    assert_eq!(shared.transfers.get(), 0);
    assert_eq!(shared.admitted_count.get(), 1);
    assert_eq!(
        owner.get_global("answer"),
        Some(&Value::list(vec![
            Value::String("completed".into()),
            Value::Int(42)
        ]))
    );
    shared.restore(&mut owner);
}

#[test]
fn index_proof_checks_both_operands_and_revalidates_native_bindings() {
    let mut owner = Runtime::new();
    owner
        .register(
            "Host::key",
            NativeFunction::new(NativeSignature::new(vec![], NativeType::Int), |_, _| {
                Ok(Value::Int(0))
            }),
        )
        .unwrap();
    owner
        .register(
            "Host::dynamic",
            NativeFunction::reentrant(NativeSignature::new(vec![], NativeType::Int), |_, _| {
                Ok(Value::Int(0))
            }),
        )
        .unwrap();
    owner.execute_source("function key(){return 0;} function good(){return [42][Host::key()];} function badKey(){return [42][Host::dynamic()];} function badBase(){return Host::dynamic()[0];} function userKey(){return [42][key()];} function dynamicKey($f){return [42][$f()];}", &mut Vec::new()).unwrap();
    let proof = Proof::prepare(&owner, &owner.get_callable("good").unwrap()).unwrap();
    assert!(proof.valid(&owner));
    for name in ["badKey", "badBase", "userKey", "dynamicKey"] {
        assert!(
            Proof::prepare(&owner, &owner.get_callable(name).unwrap()).is_none(),
            "{name}"
        );
    }
    // Simulate replacement of a retained binding; public registration rejects duplicates.
    owner
        .environments
        .scope_mut(0)
        .functions
        .remove("Host::key");
    owner
        .register(
            "Host::key",
            NativeFunction::reentrant(NativeSignature::new(vec![], NativeType::Int), |_, _| {
                Ok(Value::Int(0))
            }),
        )
        .unwrap();
    assert!(!proof.valid(&owner));
}
