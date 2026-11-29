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

// The original slice dispatcher and the unchanged list_result are the oracle.
fn reference_slice(context: &RuntimeContext<'_>, args: &[Value]) -> NativeResult {
    let items = list(&args[0]);
    let start = nonnegative(&args[1])?;
    if start > items.len() {
        return Err(NativeError::new(
            "RangeError",
            "list slice start is out of bounds",
        ));
    }
    let length = args
        .get(2)
        .map(nonnegative)
        .transpose()?
        .unwrap_or(items.len() - start);
    if length > items.len() - start {
        return Err(NativeError::new(
            "RangeError",
            "list slice length is out of bounds",
        ));
    }
    list_result(context, items[start..start + length].iter())
}

fn values(count: usize) -> Value {
    Value::list(
        (0..count)
            .map(|i| match i % 4 {
                0 => Value::Null,
                1 => Value::Bool(true),
                2 => Value::Int(i64::MIN),
                _ => Value::String("é世界".into()),
            })
            .collect(),
    )
}

#[test]
fn full_slice_thresholds_exact_budgets_cancellation_and_storage_match() {
    for count in [0, 1, 15, 16, 31, 32, 33, 64, 4096] {
        let input = values(count);
        let exact = (count + 1) * size_of::<Value>() + (count / 4) * "é世界".len();
        for limit in [
            None,
            Some(0),
            Some(size_of::<Value>() - 1),
            Some(exact - 1),
            Some(exact),
            Some(exact + 1),
        ] {
            for cancelled in [false, true] {
                for explicit in [false, true] {
                    let mut args = vec![input.clone(), Value::Int(0)];
                    if explicit {
                        args.push(Value::Int(count as i64));
                    }
                    let result = with_context(limit, |context| {
                        context.cancellation = Some(Arc::new(AtomicBool::new(cancelled)));
                        let expected = reference_slice(context, &args);
                        let actual = list_call("slice", context, &args);
                        assert_eq!(actual, expected);
                        actual
                    });
                    assert_eq!(
                        result.is_ok(),
                        (!cancelled || count == 0) && limit.is_none_or(|n| n >= exact)
                    );
                    if let Ok(Value::List(copy)) = result {
                        let Value::List(original) = &args[0] else {
                            panic!()
                        };
                        if count > 0 {
                            assert_eq!(copy.as_ptr() == original.as_ptr(), count > 0);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn full_slice_bounds_partial_suffix_and_empty_routes_match() {
    for count in [0, 1, 31, 32, 64] {
        for start in [-1, 0, 1, count, count + 1, i64::MAX] {
            for length in [
                None,
                Some(-1),
                Some(0),
                Some(1),
                Some(count),
                Some(i64::MAX),
            ] {
                let mut args = vec![values(count as usize), Value::Int(start)];
                if let Some(length) = length {
                    args.push(Value::Int(length));
                }
                with_context(None, |context| {
                    let expected = reference_slice(context, &args);
                    let actual = list_call("slice", context, &args);
                    assert_eq!(actual, expected);
                    if let Ok(Value::List(copy)) = actual {
                        let Value::List(input) = &args[0] else {
                            panic!()
                        };
                        if !copy.is_empty() {
                            let full = start == 0 && copy.len() == input.len() && count > 0;
                            assert_eq!(input.as_ptr() == copy.as_ptr(), full);
                        }
                    }
                });
            }
        }
    }
}

#[test]
fn full_slice_shared_strings_and_mixed_data_detach_on_both_mutations() {
    for strings_only in [false, true] {
        let input = if strings_only {
            Value::list(vec![Value::String("é世界".into()); 64])
        } else {
            values(64)
        };
        let mut args = vec![input.clone(), Value::Int(0)];
        let mut copy = with_context(None, |context| list_call("slice", context, &args)).unwrap();
        let Value::List(items) = &mut copy else {
            panic!()
        };
        let Value::List(original) = &args[0] else {
            panic!()
        };
        assert_eq!(items.as_ptr(), original.as_ptr());
        items[0] = Value::String("copy".into());
        assert_eq!(args[0], input);
        let Value::List(original) = &mut args[0] else {
            panic!()
        };
        original[1] = Value::String("source".into());
        let Value::List(items) = &copy else { panic!() };
        assert_ne!(items[1], original[1]);
        assert_eq!(items[0], Value::String("copy".into()));
        assert_eq!(
            input,
            if strings_only {
                Value::list(vec![Value::String("é世界".into()); 64])
            } else {
                values(64)
            }
        );
    }
}

#[test]
fn full_slice_payloads_nonfinite_values_and_depth_keep_original_copying() {
    let callable = Value::native_function(
        "noop",
        NativeFunction::new(NativeSignature::new(vec![], NativeType::Null), |_, _| {
            Ok(Value::Null)
        }),
    );
    let mut deep = Value::Int(1);
    for _ in 0..128 {
        deep = Value::list(vec![deep]);
    }
    for payload in [
        Value::Float(1.5),
        Value::Float(f64::NAN),
        Value::Float(f64::INFINITY),
        Value::Bytes(vec![0, 255].into()),
        callable,
        Value::list(vec![Value::Int(7)]),
        Value::map(vec![(MapKey::Int(1), Value::Int(7))]),
        deep,
    ] {
        for index in [0, 1, 31, 62, 63] {
            let mut input = values(64);
            let Value::List(items) = &mut input else {
                panic!()
            };
            items[index] = payload.clone();
            let args = [input, Value::Int(0)];
            for limit in [None, Some(512)] {
                with_context(limit, |context| {
                    let expected = reference_slice(context, &args);
                    let actual = list_call("slice", context, &args);
                    // NaN retains its original raw-copy behavior before native return validation.
                    assert_eq!(format!("{actual:?}"), format!("{expected:?}"));
                    if let Ok(Value::List(copy)) = actual {
                        let Value::List(input) = &args[0] else {
                            panic!()
                        };
                        assert_ne!(copy.as_ptr(), input.as_ptr());
                    }
                });
            }
        }
    }
}

#[derive(Debug)]
struct Probe {
    owner: Weak<Self>,
    bytes: usize,
    flag: Arc<AtomicBool>,
    trip: bool,
    events: Rc<RefCell<Vec<usize>>>,
    drops: Rc<Cell<usize>>,
}
impl NativeObject for Probe {
    fn type_name(&self) -> &str {
        "string"
    }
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

#[test]
fn full_slice_native_hooks_ownership_overflow_and_copy_cancellation_match() {
    for index in [0, 1, 31, 62, 63] {
        for bytes in [0, 7, usize::MAX] {
            for trip in [false, true] {
                for limit in [
                    None,
                    Some(64 * size_of::<Value>()),
                    Some(65 * size_of::<Value>() + 7),
                ] {
                    let mut observations = Vec::new();
                    for reference in [false, true] {
                        let drops = Rc::new(Cell::new(0));
                        let object = Rc::new_cyclic(|owner| Probe {
                            owner: owner.clone(),
                            bytes,
                            flag: Arc::new(AtomicBool::new(false)),
                            trip,
                            events: Rc::new(RefCell::new(Vec::new())),
                            drops: drops.clone(),
                        });
                        let mut input = vec![Value::Int(7); 64];
                        input[index] = Value::NativeObject(object.clone());
                        let args = [Value::list(input), Value::Int(0)];
                        let result = with_context(limit, |context| {
                            context.cancellation = Some(object.flag.clone());
                            if reference {
                                reference_slice(context, &args)
                            } else {
                                list_call("slice", context, &args)
                            }
                        });
                        observations.push((
                            result.as_ref().map(|_| ()).map_err(Clone::clone),
                            object.events.borrow().clone(),
                            object.owner.strong_count(),
                            object.flag.load(Ordering::Relaxed),
                        ));
                        drop(result);
                        drop(args);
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
fn full_slice_registered_errors_frames_limits_and_failed_destinations_match() {
    let exact = 65 * size_of::<Value>() + 64 * "é".len();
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
    options.push(RuntimeOptions {
        interrupt_flag: Some(Arc::new(AtomicBool::new(true))),
        ..Default::default()
    });
    for options in options {
        let mut observations = Vec::new();
        for reference in [false, true] {
            let mut runtime = Runtime::with_options(options.clone());
            runtime
                .register(
                    "make",
                    NativeFunction::new(NativeSignature::new(vec![], NativeType::List), |_, _| {
                        Ok(Value::list(vec![Value::String("é".into()); 64]))
                    }),
                )
                .unwrap();
            runtime
                .register(
                    "slice",
                    NativeFunction::new(
                        NativeSignature::new(
                            vec![NativeType::List, NativeType::Int],
                            NativeType::List,
                        )
                        .with_optional(vec![NativeType::Int]),
                        move |context, args| {
                            if reference {
                                reference_slice(context, args)
                            } else {
                                list_call("slice", context, args)
                            }
                        },
                    ),
                )
                .unwrap();
            let mut output = Vec::new();
            let result=runtime.execute_source("$dest=42;$source=make();function f($items){return slice($items,0);}$dest=f($source);$dest[0]='copy';$source[1]='source';echo $source[0].':'.$dest[1];",&mut output);
            observations.push((
                result,
                output,
                runtime.get_global("dest").cloned(),
                runtime.get_global("source").cloned(),
            ));
        }
        assert_eq!(observations[0], observations[1]);
    }
}
