use super::*;
use crate::{NativeFunction, NativeSignature, NativeType, Runtime, RuntimeOptions, test_support};

fn map(count: usize) -> Value {
    Value::map(
        (0..count)
            .map(|i| {
                let key = if i % 2 == 0 {
                    MapKey::Int(i as i64 / 2)
                } else {
                    MapKey::String(format!("世界{}", i / 2).into())
                };
                let value = match i % 3 {
                    0 => Value::Null,
                    1 => Value::Bool(true),
                    _ => Value::Int(i as i64),
                };
                (key, value)
            })
            .collect(),
    )
}

fn compare(value: &Value) -> Result<(), String> {
    let expected = without(|| value.validate());
    let actual = value.validate();
    assert_eq!(actual, expected);
    actual
}

#[test]
fn primitive_maps_thresholds_typed_unicode_keys_and_unknown_proofs_match() {
    for count in [0, 1, 16, 31, 32, 33, 64, 256, 2560] {
        let value = map(count);
        let before = HITS.get();
        // A newly constructed map must first pass ordinary key validation.
        value.validate().unwrap();
        assert_eq!(HITS.get(), before);
        compare(&value).unwrap();
        assert_eq!(HITS.get() - before, usize::from(count >= 32));
        assert_eq!(value.validate(), value.measure(0, None).map(|_| ()));
    }
}

#[test]
fn primitive_maps_cow_mutation_duplicate_and_value_invalidation_match() {
    let mut value = map(64);
    value.validate().unwrap();
    let snapshot = value.clone();
    let Value::Map(entries) = &mut value else {
        panic!()
    };
    entries[0].0 = entries[1].0.clone();
    assert!(!entries.keys_validated());
    let before = HITS.get();
    assert_eq!(compare(&value).unwrap_err(), "duplicate host map key");
    assert_eq!(HITS.get(), before);
    compare(&snapshot).unwrap();
    assert_eq!(HITS.get(), before + 1);
    let Value::Map(entries) = &mut value else {
        panic!()
    };
    entries[0].0 = MapKey::Int(0);
    entries[0].1 = Value::Float(f64::NAN);
    assert_eq!(
        compare(&value).unwrap_err(),
        "floating-point value must be finite"
    );
    let Value::Map(entries) = &mut value else {
        panic!()
    };
    entries[0].1 = Value::Int(i64::MIN);
    compare(&value).unwrap();
    compare(&value).unwrap();
}

#[test]
fn primitive_maps_nested_depth_and_exact_byte_limits_keep_the_visitor() {
    let value = map(64);
    let exact = value.measure(0, None).unwrap();
    let before = HITS.get();
    for depth in [0, 1, 127, 128, 129] {
        let result = value.measure(depth, None);
        assert_eq!(result.is_ok(), depth < 128);
    }
    for limit in [0, exact - 1, exact, exact + 1] {
        assert_eq!(value.measure(0, Some(limit)).is_ok(), limit >= exact);
    }
    assert_eq!(HITS.get(), before);
    for depth in [127, 128] {
        let mut nested = value.clone();
        for _ in 0..depth {
            nested = Value::list(vec![nested]);
        }
        assert_eq!(compare(&nested).is_ok(), depth == 127);
    }
    for unsupported in [
        Value::String("text".into()),
        Value::Float(1.25),
        Value::Bytes(vec![1, 2].into()),
        Value::list(vec![]),
        Value::map(vec![]),
    ] {
        let mut value = map(64);
        let Value::Map(entries) = &mut value else {
            panic!()
        };
        entries[31].1 = unsupported;
        without(|| value.validate()).unwrap();
        let before = HITS.get();
        compare(&value).unwrap();
        assert_eq!(HITS.get(), before);
    }
}

#[test]
fn primitive_maps_unsupported_native_values_keep_hook_order_and_errors() {
    use crate::NativeObject;
    use std::{cell::RefCell, rc::Rc};
    #[derive(Debug)]
    struct Probe {
        id: usize,
        bytes: usize,
        events: Rc<RefCell<Vec<usize>>>,
    }
    impl NativeObject for Probe {
        fn type_name(&self) -> &str {
            "Probe"
        }
        fn get_property(&self, _: &str) -> Result<Value, String> {
            Err("no property".into())
        }
        fn payload_bytes(&self) -> usize {
            self.events.borrow_mut().push(self.id);
            self.bytes
        }
    }
    for tail_primitive in [false, true] {
        for bad_float in [None, Some(0), Some(63)] {
            for bytes in [1, usize::MAX] {
                let events = Rc::new(RefCell::new(Vec::new()));
                let mut value = map(64);
                let Value::Map(entries) = &mut value else {
                    panic!()
                };
                entries[62].1 = Value::NativeObject(Rc::new(Probe {
                    id: 62,
                    bytes,
                    events: events.clone(),
                }));
                entries[63].1 = Value::NativeObject(Rc::new(Probe {
                    id: 63,
                    bytes: 1,
                    events: events.clone(),
                }));
                if tail_primitive {
                    entries[61].1 = entries[63].1.clone();
                    entries[63].1 = Value::Int(63);
                }
                if let Some(at) = bad_float {
                    entries[at].1 = Value::Float(f64::NAN);
                }
                let _ = without(|| value.validate());
                events.borrow_mut().clear();
                let expected = without(|| value.validate());
                let expected_events = events.borrow().clone();
                events.borrow_mut().clear();
                let before = HITS.get();
                assert_eq!(value.validate(), expected);
                assert_eq!(*events.borrow(), expected_events);
                assert_eq!(HITS.get(), before);
            }
        }
    }
}

fn pair(options: RuntimeOptions) -> (Runtime, Runtime) {
    let (mut fast, mut reference) = test_support::runtimes(options);
    for runtime in [&mut fast, &mut reference] {
        runtime
            .register(
                "Host::map",
                NativeFunction::new(NativeSignature::new(vec![], NativeType::Map), |_, _| {
                    Ok(map(64))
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

fn compare_source(
    fast: &mut Runtime,
    reference: &mut Runtime,
    source: &str,
) -> Result<u8, crate::RuntimeError> {
    let reference_identity = reference.identity.clone();
    test_support::compare_execution(fast, reference, source, |runtime, output| {
        if std::rc::Rc::ptr_eq(&runtime.identity, &reference_identity) {
            without(|| runtime.execute_source(source, output))
        } else {
            runtime.execute_source(source, output)
        }
    })
}

#[test]
fn primitive_maps_native_return_assignment_and_captured_snapshots_match() {
    let (mut fast, mut reference) = pair(RuntimeOptions::default());
    let before = HITS.get();
    compare_source(&mut fast, &mut reference,
        "$dest=42;$dest=Host::map();$copy=$dest;$again=Host::identity($dest);function f(){return Host::map();}$later=f();").unwrap();
    assert_eq!(fast.get_global("dest"), fast.get_global("copy"));
    assert!(HITS.get() > before);
    compare_source(
        &mut fast,
        &mut reference,
        "$key=1;$dest[$key]+=1;$changed=Host::identity($dest);",
    )
    .unwrap();
    assert_ne!(fast.get_global("dest"), fast.get_global("copy"));
}

#[test]
fn primitive_maps_runtime_limits_cancellation_and_recovery_match() {
    use std::sync::{Arc, atomic::AtomicBool};
    let exact = map(64).measure(0, None).unwrap();
    let mut options = Vec::new();
    for n in 0..25 {
        options.push(RuntimeOptions {
            instruction_limit: Some(n),
            ..Default::default()
        });
    }
    for n in 0..4 {
        options.push(RuntimeOptions {
            max_scopes: Some(n),
            ..Default::default()
        });
        options.push(RuntimeOptions {
            recursion_limit: n,
            ..Default::default()
        });
    }
    for n in [0, exact - 1, exact, exact + 1] {
        options.push(RuntimeOptions {
            max_value_bytes: Some(n),
            ..Default::default()
        });
    }
    options.push(RuntimeOptions {
        interrupt_flag: Some(Arc::new(AtomicBool::new(true))),
        ..Default::default()
    });
    for options in options {
        let (mut fast, mut reference) = pair(options);
        let _ = compare_source(
            &mut fast,
            &mut reference,
            "$dest=42;function f(){return Host::map();}$dest=f();$again=Host::identity($dest);",
        );
        let _ = compare_source(&mut fast, &mut reference, "$recovered=1;");
    }
}
