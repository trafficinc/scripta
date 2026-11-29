use super::*;
use crate::{
    NativeFunction, NativeObject, NativeSignature, NativeType, Runtime, RuntimeOptions,
    test_support,
};
use std::{cell::RefCell, rc::Rc};

fn list(count: usize) -> Value {
    Value::list(
        (0..count)
            .map(|i| match i % 5 {
                0 => Value::Null,
                1 => Value::Bool(false),
                2 => Value::Bool(true),
                3 => Value::Int(i64::MIN),
                _ => Value::Int(i64::MAX),
            })
            .collect(),
    )
}

fn compare(value: &Value) -> Result<(), String> {
    let expected = without(|| value.validate());
    let actual = value.validate();
    assert_eq!(actual, expected);
    assert_eq!(actual, value.measure(0, None).map(|_| ()));
    actual
}

#[test]
fn primitive_lists_thresholds_and_scalar_extremes_match() {
    for count in [0, 1, 16, 31, 32, 33, 64, 256, 4096] {
        let value = list(count);
        let before = LIST_HITS.get();
        compare(&value).unwrap();
        assert_eq!(LIST_HITS.get() - before, usize::from(count >= 32));
    }
}

#[test]
fn primitive_lists_cow_mutations_do_not_cache_child_validity() {
    let mut value = list(64);
    compare(&value).unwrap();
    let snapshot = value.clone();
    for index in [0, 31, 62, 63] {
        let Value::List(items) = &mut value else {
            panic!()
        };
        items[index] = Value::Float(f64::NAN);
        let before = LIST_HITS.get();
        assert_eq!(
            compare(&value).unwrap_err(),
            "floating-point value must be finite"
        );
        assert_eq!(LIST_HITS.get(), before);
        compare(&snapshot).unwrap();
        let Value::List(items) = &mut value else {
            panic!()
        };
        items[index] = Value::Int(7);
        compare(&value).unwrap();
    }
    assert_ne!(value, snapshot);
}

#[test]
fn primitive_lists_payloads_nested_errors_and_key_proofs_keep_visitor() {
    let callable = Value::native_function(
        "noop",
        NativeFunction::new(NativeSignature::new(vec![], NativeType::Null), |_, _| {
            Ok(Value::Null)
        }),
    );
    let mut deep = Value::Int(0);
    for _ in 0..128 {
        deep = Value::list(vec![deep]);
    }
    for payload in [
        Value::Float(1.5),
        Value::Float(f64::NAN),
        Value::Float(f64::INFINITY),
        Value::String("é世界".into()),
        Value::Bytes(vec![0, 255].into()),
        callable,
        Value::list(vec![]),
        deep,
        Value::map(vec![
            (MapKey::Int(1), Value::Int(1)),
            (MapKey::Int(1), Value::Int(2)),
        ]),
        Value::map(vec![(MapKey::Int(1), Value::Float(f64::NAN))]),
    ] {
        for index in [0, 31, 62, 63] {
            let mut value = list(64);
            let Value::List(items) = &mut value else {
                panic!()
            };
            items[index] = payload.clone();
            let before = LIST_HITS.get();
            let _ = compare(&value);
            assert_eq!(LIST_HITS.get(), before);
        }
    }
}

#[derive(Debug)]
struct Probe {
    id: usize,
    bytes: std::cell::Cell<usize>,
    events: Rc<RefCell<Vec<(usize, usize)>>>,
    owner: std::rc::Weak<Self>,
}
impl NativeObject for Probe {
    fn type_name(&self) -> &str {
        "int"
    }
    fn get_property(&self, _: &str) -> Result<Value, String> {
        Err("no property".into())
    }
    fn payload_bytes(&self) -> usize {
        self.events
            .borrow_mut()
            .push((self.id, self.owner.strong_count()));
        self.bytes.get()
    }
}

#[test]
fn primitive_lists_native_hook_order_owners_dynamic_payload_and_errors_match() {
    let events = Rc::new(RefCell::new(Vec::new()));
    let make = |id| {
        Rc::new_cyclic(|owner| Probe {
            id,
            bytes: std::cell::Cell::new(7),
            events: events.clone(),
            owner: owner.clone(),
        })
    };
    let first = make(0);
    let second = make(1);
    for index in [0, 31, 62, 63] {
        let mut value = list(64);
        let Value::List(items) = &mut value else {
            panic!()
        };
        items[0] = Value::NativeObject(first.clone());
        items[index] = Value::NativeObject(second.clone());
        for bytes in [0, 7, usize::MAX] {
            second.bytes.set(bytes);
            for bad in [None, Some(1), Some(63)] {
                let mut trial = value.clone();
                if let Some(at) = bad {
                    let Value::List(items) = &mut trial else {
                        panic!()
                    };
                    items[at] = Value::Float(f64::NAN);
                }
                events.borrow_mut().clear();
                let expected = without(|| trial.validate());
                let expected_events = events.borrow_mut().split_off(0);
                let before = LIST_HITS.get();
                assert_eq!(trial.validate(), expected);
                assert_eq!(*events.borrow(), expected_events);
                assert_eq!(LIST_HITS.get(), before);
            }
        }
    }
    assert_eq!(Rc::strong_count(&first), 1);
    assert_eq!(Rc::strong_count(&second), 1);
}

#[test]
fn primitive_lists_depth_and_exact_byte_limits_stay_on_ordinary_measurement() {
    let value = list(64);
    let exact = 65 * size_of::<Value>();
    assert_eq!(value.measure(0, None), Ok(exact));
    let before = LIST_HITS.get();
    for depth in [0, 1, 127, 128, 129] {
        for limit in [0, exact - 1, exact, exact + 1] {
            let result = value.measure(depth, Some(limit));
            assert_eq!(result.is_ok(), depth < 128 && limit >= exact);
        }
    }
    for depth in [127, 128] {
        let mut nested = value.clone();
        for _ in 0..depth {
            nested = Value::list(vec![nested]);
        }
        assert_eq!(compare(&nested).is_ok(), depth == 127);
    }
    assert_eq!(LIST_HITS.get(), before);
}

fn pair(options: RuntimeOptions) -> (Runtime, Runtime) {
    let (mut fast, mut reference) = test_support::runtimes(options);
    for runtime in [&mut fast, &mut reference] {
        runtime
            .register(
                "Host::list",
                NativeFunction::new(NativeSignature::new(vec![], NativeType::List), |_, _| {
                    Ok(list(64))
                }),
            )
            .unwrap();
        runtime
            .register(
                "Host::identity",
                NativeFunction::new(
                    NativeSignature::new(vec![NativeType::Any], NativeType::Any),
                    |_, args| Ok(args[0].clone()),
                ),
            )
            .unwrap();
    }
    (fast, reference)
}

#[test]
fn primitive_lists_native_frames_limits_cancellation_and_failed_destinations_match() {
    use std::sync::{Arc, atomic::AtomicBool};
    let exact = 65 * size_of::<Value>();
    let mut options = vec![RuntimeOptions::default()];
    for n in [0, exact - 1, exact, exact + 1] {
        options.push(RuntimeOptions {
            max_value_bytes: Some(n),
            ..Default::default()
        });
    }
    for n in 0..25 {
        options.push(RuntimeOptions {
            instruction_limit: Some(n),
            ..Default::default()
        });
    }
    for n in 0..4 {
        options.push(RuntimeOptions {
            recursion_limit: n,
            ..Default::default()
        });
        options.push(RuntimeOptions {
            max_scopes: Some(n),
            ..Default::default()
        });
    }
    options.push(RuntimeOptions {
        interrupt_flag: Some(Arc::new(AtomicBool::new(true))),
        ..Default::default()
    });
    for options in options {
        let (mut fast, mut reference) = pair(options);
        for source in [
            "$dest=42;",
            "function f(){return Host::list();}$dest=f();$copy=Host::identity($dest);$dest[0]=9;",
            "$recovered=1;",
        ] {
            let reference_identity = reference.identity.clone();
            let _ = test_support::compare_execution(
                &mut fast,
                &mut reference,
                source,
                |runtime, output| {
                    if Rc::ptr_eq(&runtime.identity, &reference_identity) {
                        without(|| runtime.execute_source(source, output))
                    } else {
                        runtime.execute_source(source, output)
                    }
                },
            );
        }
    }
}
