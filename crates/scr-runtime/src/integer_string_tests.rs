use crate::{
    NativeError, NativeFunction, NativeSignature, NativeType, Runtime, RuntimeOptions, Signal,
    Span, Value, test_support,
};
use std::{
    cell::Cell,
    rc::Rc,
    sync::{Arc, atomic::AtomicBool},
};

fn ordinary() -> NativeFunction {
    NativeFunction::new(
        NativeSignature::new(vec![NativeType::Any], NativeType::String),
        |_, args| {
            Ok(Value::String(match &args[0] {
                Value::Null => "null".into(),
                Value::Bool(value) => value.to_string(),
                Value::Int(value) => value.to_string(),
                Value::Float(value) if value.is_finite() => value.to_string(),
                Value::String(value) => value.clone(),
                _ => {
                    return Err(NativeError::type_error(
                        "str() requires a scalar value with a finite numeric value",
                    ));
                }
            }))
        },
    )
}

fn pair(options: RuntimeOptions) -> (Runtime, Runtime) {
    let (mut fast, mut reference) = test_support::runtimes(options);
    reference.disable_integer_string_calls = true;
    for name in ["str", "alias"] {
        fast.register(name, NativeFunction::string_conversion())
            .unwrap();
        reference.register(name, ordinary()).unwrap();
    }
    (fast, reference)
}

#[test]
fn integer_string_contract_extremes_aliases_and_other_scalars_match() {
    let (mut fast, mut reference) = pair(RuntimeOptions::default());
    for (expression, expected) in [
        ("str(0)", "0"),
        ("str(-1)", "-1"),
        ("str(-9223372036854775807-1)", "-9223372036854775808"),
        ("str(9223372036854775807)", "9223372036854775807"),
        ("alias(42)", "42"),
        ("str(null)", "null"),
        ("str(true)", "true"),
        ("str(false)", "false"),
        ("str(1.25)", "1.25"),
        ("str(-0.0)", "-0"),
        ("str('世界')", "世界"),
        ("str('')", ""),
    ] {
        test_support::compare_source(&mut fast, &mut reference, &format!("$seen={expression};"))
            .unwrap();
        assert_eq!(
            fast.get_global("seen"),
            Some(&Value::String(expected.into()))
        );
    }
    test_support::compare_source(
        &mut fast,
        &mut reference,
        "$convert=str;$seen=$convert(7);$key='key'.str(8);",
    )
    .unwrap();
    assert_eq!(fast.get_global("seen"), Some(&Value::String("7".into())));
    assert_eq!(fast.get_global("key"), Some(&Value::String("key8".into())));
    assert_eq!(fast.integer_string_calls_executed, 7);
    assert_eq!(reference.integer_string_calls_executed, 0);
}

#[test]
fn integer_string_errors_evaluate_arguments_once_and_keep_native_frames() {
    for source in [
        "$seen=42;$seen=str();",
        "$seen=42;$side=0;$seen=str(($side=1),($side=2));",
        "$seen=42;$seen=alias([1]);",
        "$seen=42;$seen=str(['rank'=>1]);",
        "$seen=42;$seen=str($missing);",
        "$seen=42;$seen=str(9223372036854775807+1);",
        "function f(){return alias([1]);}$seen=42;$seen=f();",
    ] {
        let (mut fast, mut reference) = pair(RuntimeOptions::default());
        assert!(
            test_support::compare_with_recovery(&mut fast, &mut reference, source, "$recovered=1;")
                .is_err()
        );
        assert_eq!(fast.get_global("seen"), Some(&Value::Int(42)));
        if source.contains("$side") {
            assert_eq!(fast.get_global("side"), Some(&Value::Int(2)));
        }
        assert_eq!(fast.integer_string_calls_executed, 0);
    }
    let (mut fast, mut reference) = pair(RuntimeOptions::default());
    test_support::compare_source(&mut fast, &mut reference, "$side=0;$seen=str(($side+=1));")
        .unwrap();
    assert_eq!(fast.get_global("side"), Some(&Value::Int(1)));
    assert_eq!(fast.get_global("seen"), Some(&Value::String("1".into())));
}

#[test]
fn spelling_and_signature_do_not_admit_custom_native_or_user_overrides() {
    let mut counts = Vec::new();
    let (mut fast, mut reference) = test_support::runtimes(RuntimeOptions::default());
    reference.disable_integer_string_calls = true;
    for runtime in [&mut fast, &mut reference] {
        let count = Rc::new(Cell::new(0));
        counts.push(count.clone());
        runtime
            .register(
                "str",
                NativeFunction::new(
                    NativeSignature::new(vec![NativeType::Any], NativeType::String),
                    move |_, _| {
                        count.set(count.get() + 1);
                        Ok(Value::String("custom".into()))
                    },
                ),
            )
            .unwrap();
    }
    test_support::compare_source(&mut fast, &mut reference, "$seen=str(7);").unwrap();
    assert_eq!(
        fast.get_global("seen"),
        Some(&Value::String("custom".into()))
    );
    assert_eq!(counts[0].get(), 1);
    assert_eq!(counts[1].get(), 1);
    assert_eq!(fast.integer_string_calls_executed, 0);
    let (mut fast, mut reference) = pair(RuntimeOptions::default());
    test_support::compare_source(
        &mut fast,
        &mut reference,
        "function run(){function str($x){echo 'called';return 'user';}return str(7);}$seen=run();",
    )
    .unwrap();
    assert_eq!(fast.get_global("seen"), Some(&Value::String("user".into())));
    assert_eq!(fast.integer_string_calls_executed, 0);
}

#[test]
fn integer_string_byte_instruction_scope_and_recursion_limits_match() {
    let source = "function f($x){return alias($x);}$seen=42;$seen=f(9223372036854775807);";
    let mut options = Vec::new();
    for limit in 0..30 {
        options.push(RuntimeOptions {
            instruction_limit: Some(limit),
            ..Default::default()
        });
    }
    for limit in 0..5 {
        options.push(RuntimeOptions {
            max_scopes: Some(limit),
            ..Default::default()
        });
    }
    for limit in 0..5 {
        options.push(RuntimeOptions {
            recursion_limit: limit,
            ..Default::default()
        });
    }
    let exact = std::mem::size_of::<Value>() + 19;
    for limit in [
        0,
        std::mem::size_of::<Value>() - 1,
        std::mem::size_of::<Value>(),
        exact - 1,
        exact,
        exact + 1,
    ] {
        options.push(RuntimeOptions {
            max_value_bytes: Some(limit),
            ..Default::default()
        });
    }
    for options in options {
        let quota = options.max_value_bytes.is_some();
        let (mut fast, mut reference) = pair(options);
        let _ =
            test_support::compare_with_recovery(&mut fast, &mut reference, source, "$recovered=1;");
        if quota {
            assert_eq!(fast.integer_string_calls_executed, 0);
        }
    }
}

#[test]
fn integer_string_direct_native_cancellation_and_nonfinite_errors_match() {
    for depth in [0, 64] {
        for cancelled in [false, true] {
            let options = RuntimeOptions {
                recursion_limit: depth,
                interrupt_flag: Some(Arc::new(AtomicBool::new(cancelled))),
                ..Default::default()
            };
            let (mut fast, mut reference) = pair(options);
            let span = Span::new(12, 20);
            let mut results = Vec::new();
            for runtime in [&mut fast, &mut reference] {
                let Value::Callable(function) = runtime.function("alias", span).ok().unwrap()
                else {
                    panic!()
                };
                results.push(runtime.call_callable(
                    function,
                    vec![Value::Int(i64::MIN)],
                    span,
                    &mut Vec::new(),
                ));
                assert!(runtime.execution.stack.is_empty());
            }
            match (&results[0], &results[1]) {
                (Ok(a), Ok(b)) => assert_eq!(a, b),
                (Err(Signal::Interrupted(a)), Err(Signal::Interrupted(b)))
                | (Err(Signal::Error(a)), Err(Signal::Error(b))) => assert_eq!(a, b),
                _ => panic!("different failure kinds"),
            }
            assert_eq!(results[0].is_err(), depth == 0 || cancelled);
        }
    }
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        let (mut fast, mut reference) = pair(RuntimeOptions::default());
        let mut errors = Vec::new();
        for runtime in [&mut fast, &mut reference] {
            let span = Span::new(0, 4);
            let Value::Callable(function) = runtime.function("str", span).ok().unwrap() else {
                panic!()
            };
            let error = runtime
                .call_callable(function, vec![Value::Float(value)], span, &mut Vec::new())
                .unwrap_err();
            let Signal::TypeError(error) = error else {
                panic!("expected TypeError")
            };
            errors.push(error);
            assert!(runtime.execution.stack.is_empty());
        }
        assert_eq!(errors[0], errors[1]);
        assert_eq!(fast.integer_string_calls_executed, 0);
    }
}

#[test]
fn integer_string_entry_keeps_reentrant_invocation_and_argument_buffer_cleanup() {
    let (mut fast, mut reference) = pair(RuntimeOptions::default());
    for runtime in [&mut fast, &mut reference] {
        runtime
            .register(
                "Host::through",
                NativeFunction::reentrant(
                    NativeSignature::new(
                        vec![NativeType::Callable, NativeType::Any],
                        NativeType::Any,
                    ),
                    |context, args| context.invoke(args[0].clone(), &args[1..]),
                ),
            )
            .unwrap();
    }
    test_support::compare_source(&mut fast, &mut reference, "$seen=Host::through(str,7);").unwrap();
    assert_eq!(fast.get_global("seen"), Some(&Value::String("7".into())));
    assert_eq!(fast.integer_string_calls_executed, 1);
    for source in [
        "$seen=42;$seen=Host::through(str,[1]);",
        "$seen=42;$seen=alias(1,2,3,4,5,6,7,8,9);",
    ] {
        assert!(
            test_support::compare_with_recovery(&mut fast, &mut reference, source, "$recovered=1;")
                .is_err()
        );
        assert_eq!(fast.get_global("seen"), Some(&Value::Int(42)));
    }
}
