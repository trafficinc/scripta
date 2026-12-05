use scr_runtime::{NativeFunction, NativeSignature, NativeType, Runtime, RuntimeOptions, Value};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

fn run(runtime: &mut Runtime, source: &str) {
    runtime.execute_source(source, &mut Vec::new()).unwrap();
}

#[test]
fn scalar_constants_use_strict_operators_and_independent_variable_names() {
    let mut runtime = Runtime::new();
    run(
        &mut runtime,
        r#"
        const BASE = 2; const MAX_RETRIES = (BASE + 1) * 2;
        const LABEL = "é" . "🦀"; const RATIO = -1.5;
        const YES = !false && MAX_RETRIES === 6; const NOTHING = null;
        const mixedCase = 7; const SHORT = true || MISSING;
        $MAX_RETRIES = 99; $n = MAX_RETRIES; $text = LABEL;
        $ratio = RATIO; $yes = YES; $nothing = NOTHING;
        $mixed = mixedCase; $short = SHORT;
    "#,
    );
    for (name, value) in [
        ("n", Value::Int(6)),
        ("MAX_RETRIES", Value::Int(99)),
        ("text", Value::String("é🦀".into())),
        ("ratio", Value::Float(-1.5)),
        ("yes", Value::Bool(true)),
        ("nothing", Value::Null),
        ("mixed", Value::Int(7)),
        ("short", Value::Bool(true)),
    ] {
        assert_eq!(runtime.get_global(name), Some(&value), "{name}");
    }
    let error = runtime
        .execute_source("max_retries;", &mut Vec::new())
        .unwrap_err();
    assert!(error.message.contains("undefined function max_retries"));
}

#[test]
fn constants_follow_lexical_scope_and_survive_captured_scope_collection() {
    let mut runtime = Runtime::new();
    run(
        &mut runtime,
        r#"
        const VALUE = 1;
        function globalValue($n = VALUE): int { return $n; }
        function factory() {
            const VALUE = 2;
            return function () { return VALUE; };
        }
        $read = factory(); $global = globalValue(); $nested = 0; $last = 0;
        { const VALUE = 3; $nested = VALUE; }
        $outer = VALUE;
        for ($i = 0; $i < 20; $i += 1) { const TEMP = 4; $last = TEMP; }
    "#,
    );
    runtime.collect_garbage();
    run(&mut runtime, "$captured = $read();");
    for (name, value) in [
        ("global", 1),
        ("nested", 3),
        ("outer", 1),
        ("captured", 2),
        ("last", 4),
    ] {
        assert_eq!(runtime.get_global(name), Some(&Value::Int(value)), "{name}");
    }
    assert!(runtime.execute_source("TEMP;", &mut Vec::new()).is_err());
}

#[test]
fn duplicate_and_failed_initializers_preserve_existing_bindings_and_locations() {
    let mut runtime = Runtime::new();
    run(&mut runtime, "const VALUE = 1;");
    let source = "const VALUE = 1 / 0;";
    let error = runtime.execute_source(source, &mut Vec::new()).unwrap_err();
    assert!(error.message.contains("already declared"), "{error}");
    assert_eq!(&source[error.span.start..error.span.end], "VALUE");
    run(&mut runtime, "$saved = VALUE;");
    assert_eq!(runtime.get_global("saved"), Some(&Value::Int(1)));
    for source in [
        "const BAD = 1 / 0;",
        "const BAD = 1 + 1.0;",
        "const BAD = MISSING;",
    ] {
        assert!(
            runtime.execute_source(source, &mut Vec::new()).is_err(),
            "{source}"
        );
    }
    run(&mut runtime, "const BAD = 2; $recovered = BAD;");
    assert_eq!(runtime.get_global("recovered"), Some(&Value::Int(2)));
    let mut fresh = Runtime::new();
    assert!(
        fresh
            .execute_source("$x = LATER; const LATER = 1;", &mut Vec::new())
            .is_err()
    );
}

#[test]
fn functions_and_constants_share_bare_names_and_shadowing_disables_calls() {
    for source in [
        "function VALUE() {} const VALUE = 1;",
        "{ const VALUE = 1; function VALUE() {} }",
        "function f() {} const SAME = f === f;",
    ] {
        assert!(
            Runtime::new()
                .execute_source(source, &mut Vec::new())
                .is_err(),
            "{source}"
        );
    }
    let mut runtime = Runtime::new();
    runtime
        .register(
            "native",
            NativeFunction::new(NativeSignature::new(vec![], NativeType::Int), |_, _| {
                Ok(Value::Int(9))
            }),
        )
        .unwrap();
    run(
        &mut runtime,
        "$shadow = 0; { const native = 1; $shadow = native; }",
    );
    assert_eq!(runtime.get_global("shadow"), Some(&Value::Int(1)));
    let error = runtime
        .execute_source("{ const native = 1; native(); }", &mut Vec::new())
        .unwrap_err();
    assert!(error.message.contains("call requires a callable value"));
    run(&mut runtime, "$normal = native();");
    assert_eq!(runtime.get_global("normal"), Some(&Value::Int(9)));
    run(&mut runtime, "const TAKEN = 1;");
    for name in ["const", "TAKEN"] {
        assert!(
            runtime
                .register(
                    name,
                    NativeFunction::new(NativeSignature::new(vec![], NativeType::Null), |_, _| Ok(
                        Value::Null
                    ),)
                )
                .is_err()
        );
    }
}

#[test]
fn constant_strings_obey_exact_and_plus_one_limits_without_committing_failures() {
    let limit = std::mem::size_of::<Value>() + 6;
    for extra in [0, 1] {
        let mut runtime = Runtime::with_options(RuntimeOptions {
            max_value_bytes: Some(limit),
            ..Default::default()
        });
        let source = format!("const TEXT = 'é🦀' . '{}';", "x".repeat(extra));
        let result = runtime.execute_source(&source, &mut Vec::new());
        if extra == 0 {
            result.unwrap();
            run(&mut runtime, "$text = TEXT;");
            assert_eq!(
                runtime.get_global("text"),
                Some(&Value::String("é🦀".into()))
            );
        } else {
            assert!(result.unwrap_err().message.contains("value byte limit"));
            run(&mut runtime, "const TEXT = 'ok'; $text = TEXT;");
            assert_eq!(
                runtime.get_global("text"),
                Some(&Value::String("ok".into()))
            );
        }
    }
}

#[test]
fn constant_evaluation_checks_instruction_limits_and_cancellation_before_commit() {
    let mut runtime = Runtime::with_options(RuntimeOptions {
        instruction_limit: Some(4),
        ..Default::default()
    });
    let error = runtime
        .execute_source("const TEXT = 'a' . 'b' . 'c';", &mut Vec::new())
        .unwrap_err();
    assert!(error.message.contains("instruction limit"));
    run(&mut runtime, "const TEXT = 'ok';");
    let flag = Arc::new(AtomicBool::new(true));
    let mut runtime = Runtime::with_options(RuntimeOptions {
        interrupt_flag: Some(flag.clone()),
        ..Default::default()
    });
    let error = runtime
        .execute_source("const TEXT = 'bad';", &mut Vec::new())
        .unwrap_err();
    assert!(error.message.contains("interrupt"), "{error}");
    flag.store(false, Ordering::Relaxed);
    run(&mut runtime, "const TEXT = 'ok';");
}
