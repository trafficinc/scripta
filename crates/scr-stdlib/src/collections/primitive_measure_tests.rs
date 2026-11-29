use super::tests::with_context;
use super::*;
use scr_runtime::{NativeObject, RuntimeOptions};
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

// Independent copy of the accepted accounting and construction paths.
fn reference_measure(
    context: &RuntimeContext<'_>,
    value: &Value,
    depth: usize,
) -> NativeResult<usize> {
    context.check_cancelled()?;
    if depth > 128 {
        return Err(resource("collection result nesting exceeds 128 levels"));
    }
    let mut bytes = size_of::<Value>();
    match value {
        Value::String(s) => bytes = add(bytes, s.len())?,
        Value::Bytes(value) => bytes = add(bytes, value.len())?,
        Value::NativeObject(object) => bytes = add(bytes, object.payload_bytes())?,
        Value::List(values) => {
            for value in values {
                bytes = budget(
                    context,
                    add(bytes, reference_measure(context, value, depth + 1)?)?,
                )?;
            }
        }
        Value::Map(entries) => {
            for (key, value) in entries {
                bytes = budget(
                    context,
                    add(
                        add(bytes, key_bytes(key)?)?,
                        reference_measure(context, value, depth + 1)?,
                    )?,
                )?;
            }
        }
        _ => {}
    }
    budget(context, bytes)
}

fn reference_list_result<'a>(
    context: &RuntimeContext<'_>,
    values: impl Iterator<Item = &'a Value> + Clone,
) -> NativeResult {
    let mut bytes = budget(context, size_of::<Value>())?;
    let mut count = 0;
    for value in values.clone() {
        bytes = budget(context, add(bytes, reference_measure(context, value, 1)?)?)?;
        count = add(count, 1)?;
    }
    let mut result = Vec::new();
    result
        .try_reserve_exact(count)
        .map_err(|_| resource("list result allocation failed"))?;
    for value in values {
        context.check_cancelled()?;
        result.push(value.clone());
    }
    Ok(Value::list(result))
}

fn reference_map_result<'a>(
    context: &RuntimeContext<'_>,
    source: &scr_runtime::Map,
    entries: impl Iterator<Item = &'a (MapKey, Value)> + Clone,
) -> NativeResult {
    let mut bytes = budget(context, size_of::<Value>())?;
    let mut count = 0;
    for (key, value) in entries.clone() {
        bytes = budget(
            context,
            add(
                add(bytes, key_bytes(key)?)?,
                reference_measure(context, value, 1)?,
            )?,
        )?;
        count = add(count, 1)?;
    }
    let mut result = Vec::new();
    result
        .try_reserve_exact(count)
        .map_err(|_| resource("map result allocation failed"))?;
    for entry in entries {
        context.check_cancelled()?;
        result.push(entry.clone());
    }
    Ok(Value::Map(scr_runtime::Map::from_ordered_subset(
        source, result,
    )))
}

#[test]
fn primitive_accounting_scalar_limits_and_precedence_match() {
    let slot = size_of::<Value>();
    for value in [
        Value::Null,
        Value::Bool(false),
        Value::Bool(true),
        Value::Int(i64::MIN),
        Value::Int(i64::MAX),
    ] {
        for depth in [0, 1, 128, 129, usize::MAX] {
            for limit in [None, Some(0), Some(slot - 1), Some(slot), Some(slot + 1)] {
                for cancelled in [false, true] {
                    with_context(limit, |context| {
                        context.cancellation = Some(Arc::new(AtomicBool::new(cancelled)));
                        let result = measure(context, &value, depth);
                        assert_eq!(result, reference_measure(context, &value, depth));
                        if cancelled {
                            assert_eq!(result.unwrap_err().kind, "Interrupted");
                        } else if depth > 128 {
                            assert!(result.unwrap_err().message.contains("nesting"));
                        } else if limit.is_some_and(|n| n < slot) {
                            assert!(result.unwrap_err().message.contains("byte limit"));
                        } else {
                            assert_eq!(result, Ok(slot));
                        }
                    });
                }
            }
        }
    }
}

#[test]
fn primitive_accounting_payload_nested_and_float_behavior_match() {
    let mut runtime = Runtime::new();
    runtime
        .execute_source("$f=function(){return null;};", &mut Vec::new())
        .unwrap();
    let callable = runtime.get_global("f").unwrap().clone();
    let values = [
        Value::String("世界🦀".into()),
        Value::Bytes(vec![0, 255].into()),
        Value::Float(1.25),
        Value::Float(f64::NAN),
        Value::Float(f64::INFINITY),
        callable,
        Value::list(vec![Value::Null, Value::Int(7), Value::String("é".into())]),
        Value::map(vec![
            (MapKey::Int(1), Value::Int(3)),
            (
                MapKey::String("1".into()),
                Value::list(vec![Value::Bool(true)]),
            ),
        ]),
    ];
    for value in &values {
        for depth in [0, 1, 127, 128, 129] {
            for limit in [None, Some(0), Some(31), Some(32), Some(256), Some(4096)] {
                with_context(limit, |context| {
                    assert_eq!(
                        measure(context, value, depth),
                        reference_measure(context, value, depth)
                    )
                });
            }
        }
    }
    // This helper accounts sizes; ordinary runtime validation owns finiteness.
    with_context(None, |context| {
        assert_eq!(
            measure(context, &Value::Float(f64::NAN), 0),
            Ok(size_of::<Value>())
        )
    });
}

#[derive(Debug)]
struct Probe {
    owner: Weak<Probe>,
    bytes: usize,
    trip: bool,
    flag: Arc<AtomicBool>,
    events: Rc<RefCell<Vec<usize>>>,
    drops: Rc<Cell<usize>>,
}
impl NativeObject for Probe {
    fn type_name(&self) -> &str {
        "int"
    } // A name cannot grant primitive admission.
    fn get_property(&self, _: &str) -> Result<Value, String> {
        Err("no property".into())
    }
    fn payload_bytes(&self) -> usize {
        self.events.borrow_mut().push(self.owner.strong_count());
        if self.trip {
            self.flag.store(true, Ordering::Relaxed);
        }
        self.bytes
    }
}
impl Drop for Probe {
    fn drop(&mut self) {
        self.drops.set(self.drops.get() + 1);
    }
}

fn probe(bytes: usize, trip: bool) -> Rc<Probe> {
    Rc::new_cyclic(|owner| Probe {
        owner: owner.clone(),
        bytes,
        trip,
        flag: Arc::new(AtomicBool::new(false)),
        events: Rc::new(RefCell::new(Vec::new())),
        drops: Rc::new(Cell::new(0)),
    })
}

#[test]
fn primitive_accounting_native_hooks_overflow_and_cancellation_match() {
    for nested in [false, true] {
        for bytes in [0, 7, usize::MAX] {
            for trip in [false, true] {
                for limit in [None, Some(256)] {
                    let mut observations = Vec::new();
                    for reference in [false, true] {
                        let object = probe(bytes, trip);
                        let drops = object.drops.clone();
                        let value = if nested {
                            Value::list(vec![Value::NativeObject(object.clone()), Value::Int(1)])
                        } else {
                            Value::NativeObject(object.clone())
                        };
                        let result = with_context(limit, |context| {
                            context.cancellation = Some(object.flag.clone());
                            if reference {
                                reference_measure(context, &value, 1)
                            } else {
                                measure(context, &value, 1)
                            }
                        });
                        observations.push((
                            result,
                            object.events.borrow().clone(),
                            object.flag.load(Ordering::Relaxed),
                            object.owner.strong_count(),
                        ));
                        drop(value);
                        assert_eq!(object.owner.strong_count(), 1);
                        drop(object);
                        assert_eq!(drops.get(), 1);
                    }
                    assert_eq!(observations[0], observations[1]);
                }
            }
        }
    }
}

#[test]
fn primitive_accounting_key_overflow_precedes_next_cancellation_poll() {
    let huge = usize::MAX - 2 * size_of::<Value>() - MapKey::LOGICAL_BYTES - 8;
    for reference in [false, true] {
        let object = probe(huge, true);
        let value = Value::map(vec![
            (MapKey::Int(0), Value::NativeObject(object.clone())),
            (MapKey::String("next".into()), Value::Int(7)),
        ]);
        let error = with_context(None, |context| {
            context.cancellation = Some(object.flag.clone());
            if reference {
                reference_measure(context, &value, 0)
            } else {
                measure(context, &value, 0)
            }
        })
        .unwrap_err();
        assert_eq!(error.kind, "ResourceLimitError");
        assert_eq!(error.message, "collection result size overflow");
        assert!(object.flag.load(Ordering::Relaxed));
        assert_eq!(object.events.borrow().len(), 1);
    }
}

#[test]
fn primitive_accounting_result_budgets_copy_polls_and_ownership_match() {
    let values = [
        Value::Int(7),
        Value::Null,
        Value::Bool(true),
        Value::String("世界".into()),
        Value::list(vec![Value::Int(1)]),
    ];
    let source = scr_runtime::Map::from(vec![
        (MapKey::Int(1), Value::Int(7)),
        (MapKey::String("1".into()), Value::String("世界".into())),
    ]);
    let list_exact = with_context(None, |c| {
        reference_measure(c, &Value::list(values.to_vec()), 0)
    })
    .unwrap();
    let map_exact = with_context(None, |c| {
        reference_measure(c, &Value::Map(source.clone()), 0)
    })
    .unwrap();
    for exact in [list_exact, map_exact] {
        for limit in [None, Some(0), Some(exact - 1), Some(exact), Some(exact + 1)] {
            with_context(limit, |c| {
                assert_eq!(
                    list_result(c, values.iter()),
                    reference_list_result(c, values.iter())
                )
            });
            with_context(limit, |c| {
                assert_eq!(
                    map_result(c, &source, source.iter()),
                    reference_map_result(c, &source, source.iter())
                )
            });
        }
    }
    let mut observations = Vec::new();
    for reference in [false, true] {
        let object = probe(0, true);
        let drops = object.drops.clone();
        let values = [Value::NativeObject(object.clone())];
        let result = with_context(None, |context| {
            context.cancellation = Some(object.flag.clone());
            if reference {
                reference_list_result(context, values.iter())
            } else {
                list_result(context, values.iter())
            }
        });
        assert_eq!(result.unwrap_err().kind, "Interrupted");
        observations.push((object.events.borrow().clone(), object.owner.strong_count()));
        drop(values);
        assert_eq!(object.owner.strong_count(), 1);
        drop(object);
        assert_eq!(drops.get(), 1);
    }
    assert_eq!(observations[0], observations[1]);
}

#[test]
fn primitive_accounting_registered_errors_keep_frames_and_destinations() {
    let exact = 5 * size_of::<Value>();
    for limit in [None, Some(exact - 1), Some(exact), Some(exact + 1)] {
        let mut observations = Vec::new();
        for reference in [false, true] {
            let mut runtime = Runtime::with_options(RuntimeOptions {
                max_value_bytes: limit,
                ..Default::default()
            });
            runtime
                .register(
                    "source",
                    NativeFunction::new(NativeSignature::new(vec![], NativeType::List), |_, _| {
                        Ok(Value::list(vec![Value::Int(1), Value::Int(2)]))
                    }),
                )
                .unwrap();
            runtime
                .register(
                    "copy",
                    NativeFunction::new(
                        NativeSignature::new(vec![NativeType::List], NativeType::List),
                        move |context, args| {
                            let Value::List(values) = &args[0] else {
                                unreachable!()
                            };
                            let items = values.iter().chain(values.iter());
                            if reference {
                                reference_list_result(context, items)
                            } else {
                                list_result(context, items)
                            }
                        },
                    ),
                )
                .unwrap();
            let mut output = Vec::new();
            let result = runtime.execute_source(
                "$dest=42;$source=source();$dest=copy($source);echo 'done';",
                &mut output,
            );
            assert_eq!(result.is_ok(), limit.is_none_or(|n| n >= exact));
            if result.is_err() {
                assert_eq!(runtime.get_global("dest"), Some(&Value::Int(42)));
            }
            observations.push((result, output, runtime.get_global("dest").cloned()));
        }
        assert_eq!(observations[0], observations[1]);
    }
}
