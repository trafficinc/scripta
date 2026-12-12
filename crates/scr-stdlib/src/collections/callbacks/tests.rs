use super::*;
use scr_runtime::{NativeObject, RuntimeError, RuntimeOptions};
use std::{
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering as AtomicOrdering},
    },
};

fn execute(
    input: Value,
    options: RuntimeOptions,
    prepared: bool,
) -> std::result::Result<u8, RuntimeError> {
    let mut runtime = Runtime::with_options(options);
    runtime
        .register(
            "Test::root",
            NativeFunction::reentrant(
                NativeSignature::new(vec![], NativeType::Any),
                move |context, _| {
                    if prepared {
                        let Value::List(items) = &input else {
                            unreachable!()
                        };
                        let _arguments = prepare_sort_arguments(context, items, true)?;
                    } else {
                        measure(context, &input, 0)?;
                    }
                    Ok(Value::Int(1))
                },
            ),
        )
        .unwrap();
    runtime.execute_source("$result=42;$result=Test::root();", &mut Vec::new())
}

#[test]
fn argument_preparation_preserves_root_measurement_checkpoints_limits_and_errors() {
    let mut deep = Value::Int(1);
    for _ in 0..129 {
        deep = Value::list(vec![deep]);
    }
    let inputs = [
        Value::list(vec![]),
        Value::list(vec![Value::Int(1), Value::Int(2)]),
        Value::list(vec![Value::map(vec![(
            MapKey::String("rank".into()),
            Value::String("世界".into()),
        )])]),
        Value::list(vec![deep]),
    ];
    for input in inputs {
        let mut options = vec![RuntimeOptions::default()];
        for limit in 0..30 {
            options.push(RuntimeOptions {
                instruction_limit: Some(limit),
                ..Default::default()
            });
        }
        for limit in [0, 1, size_of::<Value>() - 1, size_of::<Value>(), 200, 1024] {
            options.push(RuntimeOptions {
                max_value_bytes: Some(limit),
                ..Default::default()
            });
        }
        for option in options {
            assert_eq!(
                execute(input.clone(), option.clone(), true),
                execute(input.clone(), option, false)
            );
        }
    }
}

#[derive(Debug)]
struct Cancel(Arc<AtomicBool>);
impl NativeObject for Cancel {
    fn type_name(&self) -> &str {
        "Cancel"
    }
    fn payload_bytes(&self) -> usize {
        self.0.store(true, AtomicOrdering::Relaxed);
        0
    }
    fn get_property(&self, _: &str) -> std::result::Result<Value, String> {
        Err("no property".into())
    }
}
#[test]
fn preparation_keeps_cancellation_after_native_payload_observation() {
    let mut errors = Vec::new();
    for prepared in [false, true] {
        let flag = Arc::new(AtomicBool::new(false));
        let input = Value::list(vec![Value::map(vec![(
            MapKey::String("object".into()),
            Value::NativeObject(Rc::new(Cancel(flag.clone()))),
        )])]);
        errors.push(
            execute(
                input,
                RuntimeOptions {
                    interrupt_flag: Some(flag),
                    ..Default::default()
                },
                prepared,
            )
            .unwrap_err(),
        );
    }
    assert_eq!(errors[0], errors[1]);
    assert!(errors[0].message.contains("interrupted"));
}

thread_local! {
    static ALLOCATION_FAULT: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}
pub(super) fn allocation_checkpoint<T>(
    values: &Vec<T>,
    count: usize,
) -> std::result::Result<(), std::collections::TryReserveError> {
    if count <= values.capacity().saturating_sub(values.len()) {
        return Ok(());
    }
    ALLOCATION_FAULT.with(|fault| {
        let (stop, seen) = fault.get();
        fault.set((stop, seen + 1));
        if stop != 0 && seen + 1 == stop {
            Vec::<u8>::new().try_reserve(usize::MAX)
        } else {
            Ok(())
        }
    })
}
struct AllocationReset;
impl Drop for AllocationReset {
    fn drop(&mut self) {
        ALLOCATION_FAULT.with(|fault| fault.set((0, 0)));
    }
}
#[derive(Debug)]
struct Produced(Rc<std::cell::Cell<(usize, usize)>>);
impl NativeObject for Produced {
    fn type_name(&self) -> &str {
        "Produced"
    }
    fn get_property(&self, _: &str) -> std::result::Result<Value, String> {
        Err("no property".into())
    }
}
impl Drop for Produced {
    fn drop(&mut self) {
        let (made, dropped) = self.0.get();
        self.0.set((made, dropped + 1));
    }
}

#[test]
fn reservation_failures_drop_partial_callback_results_and_allow_repeated_reuse() {
    let _reset = AllocationReset;
    let counts = Rc::new(std::cell::Cell::new((0, 0)));
    let tracked = counts.clone();
    let mut runtime = Runtime::new();
    crate::register(&mut runtime).unwrap();
    runtime
        .register(
            "Test::resource",
            NativeFunction::new(
                NativeSignature::new(vec![], NativeType::Object("Produced")),
                move |_, _| {
                    let (made, dropped) = tracked.get();
                    tracked.set((made + 1, dropped));
                    Ok(Value::NativeObject(Rc::new(Produced(tracked.clone()))))
                },
            ),
        )
        .unwrap();
    runtime
        .set_global("items", Value::list((0..64).map(Value::Int).collect()))
        .unwrap();
    runtime
        .set_global(
            "entries",
            Value::map((0..64).map(|n| (MapKey::Int(n), Value::Int(n))).collect()),
        )
        .unwrap();
    let items = runtime.get_global("items").unwrap().clone();
    let entries = runtime.get_global("entries").unwrap().clone();
    for expression in [
        "List::map($items,function($n){return Test::resource();})",
        "Map::map($entries,function($n,$key){return Test::resource();})",
        "List::filter($items,function($n){$r=Test::resource();return true;})",
        "Map::filter($entries,function($n,$key){$r=Test::resource();return true;})",
        "List::sortBy($items,function($n){$r=Test::resource();return -$n;})",
        "List::sortWith($items,function($a,$b){$r=Test::resource();return $b-$a;})",
    ] {
        let source = format!("$result={expression};");
        ALLOCATION_FAULT.with(|fault| fault.set((0, 0)));
        runtime.execute_source(&source, &mut Vec::new()).unwrap();
        let growths = ALLOCATION_FAULT.with(|fault| fault.get().1);
        assert!(growths > 0, "no tested allocation in {expression}");
        runtime.set_global("result", Value::Int(42)).unwrap();
        runtime.collect_garbage();
        assert_eq!(counts.get().0, counts.get().1);
        for _ in 0..8 {
            for stop in 1..=growths {
                ALLOCATION_FAULT.with(|fault| fault.set((stop, 0)));
                let result = runtime.execute_source(&source, &mut Vec::new());
                let seen = ALLOCATION_FAULT.with(|fault| {
                    let seen = fault.get().1;
                    fault.set((0, 0));
                    seen
                });
                let error = result.unwrap_err();
                assert!(
                    error.message.starts_with("ResourceLimitError:"),
                    "{expression}: {error}"
                );
                assert!(error.message.contains("collection allocation failed"));
                assert_eq!(seen, stop);
                assert_eq!(runtime.get_global("result"), Some(&Value::Int(42)));
                assert_eq!(runtime.get_global("items"), Some(&items));
                assert_eq!(runtime.get_global("entries"), Some(&entries));
                runtime.collect_garbage();
                assert_eq!(
                    counts.get().0,
                    counts.get().1,
                    "partial results retained at {expression} allocation {stop}"
                );
                runtime.execute_source(&source, &mut Vec::new()).unwrap();
                runtime.set_global("result", Value::Int(42)).unwrap();
                runtime.collect_garbage();
                assert_eq!(counts.get().0, counts.get().1);
                assert!(!runtime.execution_cleanup_status().failed());
            }
        }
    }
}
