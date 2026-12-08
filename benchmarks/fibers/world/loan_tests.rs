use super::super::active::{Lease, PreparedFiber};
use super::*;
use lifecycle::Event;

#[derive(Clone, Copy)]
enum Control {
    Complete,
    CancelBefore,
    CancelAfter,
    ForgetAfter,
    PanicAfter,
}

fn complete(event: Event) -> InvocationResult {
    match event {
        Event::Returned(result) => result,
        Event::Suspended(_) => panic!("expected completion"),
    }
}

fn register(owner: &mut Runtime, root: &Rc<Permit>, control: Control) {
    let weak = Rc::downgrade(root);
    let slot = Cell::new(Some(PreparedFiber::new()));
    owner
        .register(
            "Probe::loan",
            NativeFunction::reentrant(
                crate::NativeSignature::new(
                    vec![crate::NativeType::Callable, crate::NativeType::Any],
                    crate::NativeType::Any,
                ),
                move |context, args| {
                    let root = weak.upgrade().unwrap();
                    let mut lease = Lease::checkout(&slot).map_err(|error| context.error(error))?;
                    let prepared = lease.prepared.as_mut().unwrap();
                    prepared.peer.poisoned = true;
                    let result = run(
                        context,
                        &root,
                        &mut prepared.stack,
                        args[0].clone(),
                        &args[1..],
                        |mut fiber| {
                            if matches!(control, Control::CancelBefore) {
                                fiber.cancel().unwrap();
                                return Ok(Value::Int(8));
                            }
                            let mut event = fiber.start().unwrap();
                            if matches!(
                                control,
                                Control::CancelAfter | Control::ForgetAfter | Control::PanicAfter
                            ) {
                                assert!(matches!(event, Event::Suspended(Value::Int(1))));
                                match control {
                                    Control::CancelAfter => fiber.cancel().unwrap(),
                                    Control::ForgetAfter => std::mem::forget(fiber),
                                    Control::PanicAfter => panic!("host controller panic"),
                                    _ => unreachable!(),
                                }
                                return Ok(Value::Int(8));
                            }
                            loop {
                                match event {
                                    Event::Suspended(value) => event = fiber.resume(value).unwrap(),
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
}

#[test]
fn plain_calls_after_a_yield_keep_parent_locals_and_add_no_transfers() {
    let (mut owner, shared, root) = setup("", RuntimeOptions::default(), 2, true);
    let root = Rc::new(root);
    register(&mut owner, &root, Control::Complete);
    owner.execute_source("function yielding($v){return Probe::suspend($v);}function plain($v){return $v+1;}function parent(){$local=71;$a=Probe::loan(yielding,7);$b=Probe::loan(plain,8);return [$local,$a,$b];}$answer=parent();",&mut Vec::new()).unwrap();
    assert_eq!(
        owner.get_global("answer"),
        Some(&Value::list(vec![
            Value::Int(71),
            Value::Int(7),
            Value::Int(9)
        ]))
    );
    assert_eq!(shared.transfers.get(), 2);
    assert_eq!(shared.admitted_count.get(), 1);
    shared.restore(&mut owner);
}

#[test]
fn cancelled_or_forgotten_child_restores_constructor_grants_and_parent_buffers() {
    for control in [
        Control::CancelBefore,
        Control::CancelAfter,
        Control::ForgetAfter,
    ] {
        let (mut owner, shared, root) = setup("", RuntimeOptions::default(), 2, true);
        let root = Rc::new(root);
        register(&mut owner, &root, control);
        let mut output = Vec::new();
        owner.execute_source("function work($v){$read=function(){return 19;};Probe::suspend(1);echo 'never';return $read();}function plain($n){return $n+1;}class Vault{private readonly $n:int;function __construct(){Probe::loan(work,null);$this->n=7;}function read(){return $this->n;}}function parent(){$local=71;$value=Probe::loan(work,null);Probe::collect();return [$local,$value,plain(2)];}$object=new Vault();$answer=[$object->read(),parent()];",&mut output).unwrap();
        assert_eq!(
            owner.get_global("answer"),
            Some(&Value::list(vec![
                Value::Int(7),
                Value::list(vec![Value::Int(71), Value::Int(8), Value::Int(3)])
            ]))
        );
        assert!(output.is_empty());
        assert_eq!(
            shared.transfers.get(),
            if matches!(control, Control::CancelBefore) {
                0
            } else {
                4
            }
        );
        assert_eq!(shared.admitted_count.get(), 1);
        owner.collect_garbage();
        // Globals and the retained Vault object's field scope remain live.
        assert_eq!(owner.environments.live, 2);
        owner.set_global("object", Value::Null).unwrap();
        owner.collect_garbage();
        assert_eq!(owner.environments.live, 1);
        assert!(owner.execution.stack.is_empty());
        assert_eq!(owner.environments.cursor.active, [0]);
        shared.restore(&mut owner);
    }
}

#[test]
fn controller_panic_unwinds_before_parent_cleanup_and_keeps_parent_frames() {
    let (mut owner, shared, root) = setup("", RuntimeOptions::default(), 2, true);
    let root = Rc::new(root);
    register(&mut owner, &root, Control::PanicAfter);
    let calls = Rc::new(Cell::new(0));
    let count = calls.clone();
    owner.add_execution_cleanup(move || {
        count.set(count.get() + 1);
        Ok(())
    });
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(||owner.execute_source("function work($v){Probe::suspend(1);}function parent(){$local=71;Probe::loan(work,null);}parent();",&mut Vec::new()))).is_err());
    assert_eq!(shared.admitted_count.get(), 1);
    assert!(Rc::ptr_eq(&owner.native_identity(), &shared.identity));
    assert!(!owner.execution.stack.is_empty());
    assert_eq!(calls.get(), 0);
    drop(owner);
    assert_eq!(calls.get(), 1);
}

#[test]
fn swallowed_child_write_failure_is_delivered_before_parent_finalization() {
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
    register(&mut owner, &root, Control::Complete);
    owner
        .register(
            "Probe::ignore",
            NativeFunction::new(
                crate::NativeSignature::new(vec![], crate::NativeType::Null),
                |context, _| {
                    let _ = context.output.write_all(b"x");
                    Ok(Value::Null)
                },
            ),
        )
        .unwrap();
    let mut output = b"seed".to_vec();
    assert!(owner.execute_source("function bad($v){Probe::ignore();return 42;}$saved=7;$caught=false;try{$saved=Probe::loan(bad,null);}catch(OutputError $e){$caught=true;}",&mut output).is_err());
    assert_eq!(owner.get_global("saved"), Some(&Value::Int(7)));
    assert_eq!(owner.get_global("caught"), Some(&Value::Bool(true)));
    assert_eq!(output, b"seed");
    assert_eq!(shared.transfers.get(), 0);
    shared.restore(&mut owner);
}

#[test]
fn finished_loan_returns_world_to_a_still_parked_sibling_before_parent_resumes() {
    // The sibling uses the lower-level ownership controller and emits no output.
    // Shared-policy peers remain the existing multi-handle adapter's concern.
    let (mut owner, shared, root) = setup("", RuntimeOptions::default(), 3, true);
    let root = Rc::new(root);
    let weak = Rc::downgrade(&root);
    owner
        .register(
            "Probe::mixed",
            NativeFunction::reentrant(
                crate::NativeSignature::new(
                    vec![
                        crate::NativeType::Callable,
                        crate::NativeType::Callable,
                        crate::NativeType::Any,
                    ],
                    crate::NativeType::Any,
                ),
                move |context, args| {
                    let root = weak.upgrade().unwrap();
                    let mut backing = stack();
                    run(
                        context,
                        &root,
                        &mut backing,
                        args[0].clone(),
                        &args[2..],
                        |mut a| {
                            assert!(matches!(
                                a.start().unwrap(),
                                Event::Suspended(Value::Int(1))
                            ));
                            let peer = root.shared.admit().unwrap();
                            assert!(root.shared.admit().is_err());
                            let mut other = Runtime::new();
                            let mut backing = stack();
                            lifecycle::scope(
                                &mut other,
                                &peer,
                                args[1].clone(),
                                &args[2..],
                                &mut backing,
                                |mut b| {
                                    assert!(matches!(
                                        b.start().unwrap(),
                                        Event::Suspended(Value::Int(2))
                                    ));
                                    let left = complete(a.resume(Value::Null).unwrap()).unwrap();
                                    let right = complete(b.resume(Value::Null).unwrap()).unwrap();
                                    assert_eq!(left, Value::Int(71));
                                    assert_eq!(right, Value::Int(29));
                                    Ok(Value::Int(100))
                                },
                            )
                            .unwrap()
                        },
                    )?
                },
            ),
        )
        .unwrap();
    owner.execute_source("class Box{$n=0;}function left($box){$n=71;Probe::suspend(1);Probe::collect();$box->n+=1;return $n;}function right($box){$n=29;Probe::suspend(2);Probe::collect();$box->n+=10;return $n;}function parent(){$local=5;$box=new Box();$value=Probe::mixed(left,right,$box);return [$local,$value,$box->n];}$answer=parent();",&mut Vec::new()).unwrap();
    assert_eq!(
        owner.get_global("answer"),
        Some(&Value::list(vec![
            Value::Int(5),
            Value::Int(100),
            Value::Int(11)
        ]))
    );
    assert_eq!(shared.admitted_count.get(), 1);
    assert_eq!(shared.transfers.get(), 8);
    owner.collect_garbage();
    assert_eq!(owner.environments.live, 1);
    shared.restore(&mut owner);
}
