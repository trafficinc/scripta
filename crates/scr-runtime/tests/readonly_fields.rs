use scr_runtime::{NativeFunction, NativeSignature, NativeType, Runtime, RuntimeOptions, Value};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::{cell::RefCell, rc::Rc};

fn capture(runtime: &mut Runtime) -> Rc<RefCell<Option<Value>>> {
    let escaped = Rc::new(RefCell::new(None));
    let slot = escaped.clone();
    runtime
        .register(
            "Host::escape",
            NativeFunction::new(
                NativeSignature::new(vec![NativeType::Any], NativeType::Null),
                move |_, values| {
                    *slot.borrow_mut() = Some(values[0].clone());
                    Ok(Value::Null)
                },
            ),
        )
        .unwrap();
    escaped
}

fn execute(runtime: &mut Runtime, source: &str) {
    runtime.execute_source(source, &mut Vec::new()).unwrap();
}

#[test]
fn exact_and_plus_one_object_limits_preserve_uninitialized_fields_after_failure() {
    let setup = "class Box { readonly $value: string; function __construct($payload: string) { Host::escape($this); $this->value = $payload; } } $escaped = null;";
    let mut probe = Runtime::new();
    execute(
        &mut probe,
        "class Empty { readonly $value: string; } $o = new Empty();",
    );
    let Some(Value::NativeObject(object)) = probe.get_global("o") else {
        panic!()
    };
    let limit = std::mem::size_of::<Value>() + object.payload_bytes() + 4;
    for extra in [0, 1] {
        let mut runtime = Runtime::with_options(RuntimeOptions {
            max_value_bytes: Some(limit),
            ..Default::default()
        });
        let escaped = capture(&mut runtime);
        execute(&mut runtime, setup);
        let result = runtime.execute_source(
            &format!("new Box('{}');", "x".repeat(4 + extra)),
            &mut Vec::new(),
        );
        runtime
            .set_global("escaped", escaped.borrow().clone().unwrap())
            .unwrap();
        if extra == 0 {
            result.unwrap();
            execute(&mut runtime, "$read = $escaped->value;");
            assert_eq!(
                runtime.get_global("read"),
                Some(&Value::String("xxxx".into()))
            );
        } else {
            let error = result.unwrap_err();
            assert!(error.message.contains("value byte limit"), "{error}");
            let error = runtime
                .execute_source("$escaped->value;", &mut Vec::new())
                .unwrap_err();
            assert!(error.message.contains("uninitialized"), "{error}");
        }
        runtime.collect_garbage();
        let error = runtime
            .execute_source("$escaped->__construct('x');", &mut Vec::new())
            .unwrap_err();
        assert!(error.message.contains("readonly"), "{error}");
    }
}

#[test]
fn fatal_constructor_limits_restore_initialization_context_and_keep_escaped_objects_safe() {
    let mut runtime = Runtime::with_options(RuntimeOptions {
        instruction_limit: Some(100),
        ..Default::default()
    });
    let escaped = capture(&mut runtime);
    let error = runtime.execute_source("$escaped = null; class Box { readonly $value: int; function __construct($spin: bool) { Host::escape($this); if ($spin) { while (true) {} } $this->value = 3; } } new Box(true);", &mut Vec::new()).unwrap_err();
    assert!(error.message.contains("instruction limit"), "{error}");
    runtime
        .set_global("escaped", escaped.borrow().clone().unwrap())
        .unwrap();
    runtime.collect_garbage();
    let error = runtime
        .execute_source("$escaped->__construct(false);", &mut Vec::new())
        .unwrap_err();
    assert!(error.message.contains("readonly"), "{error}");
    let error = runtime
        .execute_source("$escaped->value;", &mut Vec::new())
        .unwrap_err();
    assert!(error.message.contains("uninitialized"), "{error}");
    execute(
        &mut runtime,
        "$fresh = new Box(false); $read = $fresh->value;",
    );
    assert_eq!(runtime.get_global("read"), Some(&Value::Int(3)));
}

#[test]
fn native_callbacks_cannot_initialize_and_cancellation_restores_constructor_state() {
    let flag = Arc::new(AtomicBool::new(false));
    let mut runtime = Runtime::with_options(RuntimeOptions {
        interrupt_flag: Some(flag.clone()),
        ..Default::default()
    });
    runtime
        .register(
            "Host::invoke",
            NativeFunction::reentrant(
                NativeSignature::new(vec![NativeType::Callable], NativeType::Any),
                |context, values| context.invoke(values[0].clone(), &[]),
            ),
        )
        .unwrap();
    let trigger = flag.clone();
    runtime
        .register(
            "cancel",
            NativeFunction::new(
                NativeSignature::new(vec![], NativeType::Null),
                move |_, _| {
                    trigger.store(true, Ordering::Relaxed);
                    Ok(Value::Null)
                },
            ),
        )
        .unwrap();
    execute(
        &mut runtime,
        "class Safe { readonly $value: int; $caught = false; function __construct() { $f = function () { $this->value = 8; }; try { Host::invoke($f); } catch (PropertyError $e) { $this->caught = true; } $this->value = 2; } } $o = new Safe(); $read = $o->value; $caught = $o->caught;",
    );
    assert_eq!(runtime.get_global("read"), Some(&Value::Int(2)));
    assert_eq!(runtime.get_global("caught"), Some(&Value::Bool(true)));
    let escaped = capture(&mut runtime);
    let error = runtime.execute_source("$escaped = null; class Cancelled { readonly $value: int; function __construct($stop: bool) { Host::escape($this); if ($stop) { cancel(); } $this->value = 1; } } new Cancelled(true);", &mut Vec::new()).unwrap_err();
    assert!(error.message.contains("interrupted"), "{error}");
    flag.store(false, Ordering::Relaxed);
    runtime
        .set_global("escaped", escaped.borrow().clone().unwrap())
        .unwrap();
    let error = runtime
        .execute_source("$escaped->__construct(false);", &mut Vec::new())
        .unwrap_err();
    assert!(error.message.contains("readonly"), "{error}");
    execute(
        &mut runtime,
        "$fresh = new Cancelled(false); $read = $fresh->value;",
    );
    assert_eq!(runtime.get_global("read"), Some(&Value::Int(1)));
}
