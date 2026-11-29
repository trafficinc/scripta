use crate::{
    NativeFunction, NativeSignature, NativeType, Runtime, RuntimeOptions, Value, test_support,
};

fn pair(options: RuntimeOptions) -> (Runtime, Runtime) {
    let (mut fast, mut reference) = test_support::runtimes(options);
    reference.disable_prefixed_integer_strings = true;
    for runtime in [&mut fast, &mut reference] {
        for name in ["str", "alias"] {
            runtime
                .register(name, NativeFunction::string_conversion())
                .unwrap();
        }
    }
    (fast, reference)
}

#[test]
fn integer_prefix_direct_native_cancellation_and_frame_failure_match() {
    use crate::Signal;
    use scr_ast::{Expr, ExprKind, StatementKind};
    use std::sync::{Arc, atomic::AtomicBool};
    let source = "$seen='key'.alias(-9223372036854775807-1);";
    let program = scr_parser::parse(&scr_lexer::lex(source).unwrap()).unwrap();
    let StatementKind::Expression(Expr {
        kind: ExprKind::Assignment(_, _, expression),
        ..
    }) = &program.statements[0].kind
    else {
        panic!("assignment")
    };
    for limit in [0, 64] {
        for cancelled in [false, true] {
            let (mut fast, mut reference) = pair(RuntimeOptions {
                recursion_limit: limit,
                interrupt_flag: Some(Arc::new(AtomicBool::new(cancelled))),
                ..Default::default()
            });
            let result = test_support::compare_execution(
                &mut fast,
                &mut reference,
                source,
                |runtime, output| match runtime.evaluate(expression, output) {
                    Ok(value) => {
                        runtime.set_global("actual", value).unwrap();
                        Ok(0)
                    }
                    Err(Signal::Error(error) | Signal::Interrupted(error)) => Err(*error),
                    _ => panic!("unexpected control flow"),
                },
            );
            assert_eq!(result.is_err(), limit == 0 || cancelled);
            if limit != 0 && !cancelled {
                assert_eq!(
                    fast.get_global("actual"),
                    Some(&Value::String("key-9223372036854775808".into()))
                );
            }
        }
    }
}

#[test]
fn integer_prefix_decimal_boundaries_unicode_and_aliases_match() {
    let (mut fast, mut reference) = pair(RuntimeOptions::default());
    let mut values = vec![i64::MIN, i64::MIN + 1, -1, 0, 1, i64::MAX - 1, i64::MAX];
    let mut power = 10_i64;
    while power < i64::MAX / 10 {
        values.extend([power - 1, power, power + 1, -power - 1, -power, -power + 1]);
        power *= 10;
    }
    values.extend([power - 1, power, power + 1, -power - 1, -power, -power + 1]);
    for prefix in ["", "key", "世界🦀", "a long prefix with spaces"] {
        for value in &values {
            fast.set_global("n", Value::Int(*value)).unwrap();
            reference.set_global("n", Value::Int(*value)).unwrap();
            for callee in ["str", "alias", "$convert"] {
                let source = format!("$convert=str;$seen=('{prefix}').({callee}($n));");
                test_support::compare_source(&mut fast, &mut reference, &source).unwrap();
                assert_eq!(
                    fast.get_global("seen"),
                    Some(&Value::String(format!(
                        "{}{value}",
                        prefix.replace("\\n", "\n")
                    )))
                );
            }
        }
    }
    assert_eq!(fast.prefixed_integer_strings_executed, 4 * values.len() * 3);
    assert_eq!(reference.prefixed_integer_strings_executed, 0);
}

#[test]
fn integer_prefix_fallbacks_and_failures_preserve_destinations_and_effects() {
    for source in [
        "$seen='x'.str(null);",
        "$seen='x'.str(true);",
        "$seen='x'.str(1.25);",
        "$seen='x'.str('世界');",
        "$p='x';$seen=$p.str(4);",
        "$seen='x'.str(...[4]);",
        "$seen='x'.str();",
        "$seen='x'.str(1,2);",
        "$seen='x'.str([1]);",
        "$seen='x'.str($missing);",
        "$seen='x'.missing(1);",
        "$f=1;$seen='x'.$f(($side+=1));",
        "$seen='x'.str(($side+=1));",
        "$seen='x'.str(str(($side+=1)));",
        "$seen='x'.str(9223372036854775807+1);",
        "function f(){return 'x'.alias([1]);}$seen=f();",
    ] {
        let (mut fast, mut reference) = pair(RuntimeOptions::default());
        test_support::compare_source(&mut fast, &mut reference, "$seen=42;$side=0;").unwrap();
        let result =
            test_support::compare_with_recovery(&mut fast, &mut reference, source, "$recovered=1;");
        if result.is_err() {
            assert_eq!(fast.get_global("seen"), Some(&Value::Int(42)));
        }
        if source.contains("$side+=1") {
            assert_eq!(
                fast.get_global("side"),
                Some(&Value::Int(if source.contains("$f=1") { 0 } else { 1 }))
            );
        }
    }
}

#[test]
fn integer_prefix_native_and_user_overrides_do_not_use_identity() {
    let (mut fast, mut reference) = test_support::runtimes(RuntimeOptions::default());
    reference.disable_prefixed_integer_strings = true;
    for runtime in [&mut fast, &mut reference] {
        runtime
            .register(
                "str",
                NativeFunction::new(
                    NativeSignature::new(vec![NativeType::Any], NativeType::String),
                    |context, _| {
                        context.output.write_all(b"native")?;
                        Ok(Value::String("custom".into()))
                    },
                ),
            )
            .unwrap();
    }
    test_support::compare_source(&mut fast, &mut reference, "$seen='x'.str(7);").unwrap();
    assert_eq!(
        fast.get_global("seen"),
        Some(&Value::String("xcustom".into()))
    );
    assert_eq!(fast.prefixed_integer_strings_executed, 0);
    let (mut fast, mut reference) = pair(RuntimeOptions::default());
    test_support::compare_source(&mut fast, &mut reference,
        "function run(){function str($x){echo 'user';return 'override';}return 'x'.str(7);}$seen=run();").unwrap();
    assert_eq!(
        fast.get_global("seen"),
        Some(&Value::String("xoverride".into()))
    );
    assert_eq!(fast.prefixed_integer_strings_executed, 0);
}

#[test]
fn integer_prefix_limits_match_and_cleanup_survives_errors() {
    let source = "function f($x){return 'key'.alias($x);}$seen=f(9223372036854775807);";
    let mut options = Vec::new();
    for limit in 0..30 {
        options.push(RuntimeOptions {
            instruction_limit: Some(limit),
            ..Default::default()
        });
    }
    for limit in 0..5 {
        options.push(RuntimeOptions {
            recursion_limit: limit,
            ..Default::default()
        });
        options.push(RuntimeOptions {
            max_scopes: Some(limit),
            ..Default::default()
        });
    }
    let exact = std::mem::size_of::<Value>() + 22;
    for limit in [0, exact - 1, exact, exact + 1] {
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
            assert_eq!(fast.prefixed_integer_strings_executed, 0);
        }
    }
}

#[test]
fn integer_prefix_argument_rebinding_keeps_resolved_callee_and_new_quota() {
    let (mut fast, mut reference) = pair(RuntimeOptions::default());
    test_support::compare_source(
        &mut fast,
        &mut reference,
        "$convert=str;$seen='key'.$convert(($convert=8));",
    )
    .unwrap();
    assert_eq!(fast.get_global("seen"), Some(&Value::String("key8".into())));
    assert_eq!(fast.prefixed_integer_strings_executed, 1);
    let exact = std::mem::size_of::<Value>() + 5;
    for limit in [exact - 1, exact, exact + 1] {
        let (mut fast, mut reference) = pair(RuntimeOptions::default());
        for runtime in [&mut fast, &mut reference] {
            runtime
                .register(
                    "quota",
                    NativeFunction::reentrant(
                        NativeSignature::new(vec![], NativeType::Int),
                        move |context, _| {
                            context.runtime.options.max_value_bytes = Some(limit);
                            Ok(Value::Int(12))
                        },
                    ),
                )
                .unwrap();
        }
        let result = test_support::compare_with_recovery(
            &mut fast,
            &mut reference,
            "$seen=42;$seen='key'.str(quota());",
            "$recovered=1;",
        );
        assert_eq!(result.is_ok(), limit >= exact);
        assert_eq!(fast.prefixed_integer_strings_executed, 0);
        if limit < exact {
            assert_eq!(fast.get_global("seen"), Some(&Value::Int(42)));
        }
    }
}
