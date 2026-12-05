use std::{mem::size_of, rc::Rc};

use scr_runtime::{NativeFunction, NativeSignature, NativeType, Runtime, RuntimeOptions, Value};

fn native() -> NativeFunction {
    NativeFunction::new(NativeSignature::new(vec![], NativeType::Int), |_, _| {
        Ok(Value::Int(7))
    })
}

fn check(runtime: &Runtime, source: &str) -> Vec<scr_diagnostics::Diagnostic> {
    runtime.check_program(&scr_parser::parse(&scr_lexer::lex(source).unwrap()).unwrap())
}

#[test]
fn constants_are_typed_case_sensitive_and_separate_from_variables() {
    let mut runtime = Runtime::new();
    for (name, value) in [
        ("NOTHING", Value::Null),
        ("ENABLED", Value::Bool(true)),
        ("TIMEOUT", Value::Int(10)),
        ("RATE", Value::Float(1.5)),
        ("LABEL", Value::String("世界".into())),
        ("DATA", Value::Bytes(Rc::from(&b"\0\xff"[..]))),
        ("timeout", Value::Int(20)),
    ] {
        runtime.register_constant(name, value.clone()).unwrap();
        runtime
            .execute_source(&format!("${name} = {name};"), &mut Vec::new())
            .unwrap();
        assert_eq!(runtime.get_global(name), Some(&value));
        assert_eq!(runtime.get_constant(name), Some(&value));
    }
    runtime
        .execute_source(
            "$TIMEOUT = 99; $result = TIMEOUT + timeout; $LABEL = 'changed'; $original = LABEL;",
            &mut Vec::new(),
        )
        .unwrap();
    assert_eq!(runtime.get_global("result"), Some(&Value::Int(30)));
    assert_eq!(
        runtime.get_global("original"),
        Some(&Value::String("世界".into()))
    );
    assert_eq!(runtime.get_constant("TIMEOUT"), Some(&Value::Int(10)));
    assert_eq!(runtime.get_constant("Timeout"), None);
}

#[test]
fn constants_work_in_defaults_closures_collections_and_methods() {
    let mut runtime = Runtime::new();
    runtime.register_constant("LIMIT", Value::Int(10)).unwrap();
    runtime.register("hostValue", native()).unwrap();
    let source = "function value($n: int = LIMIT): int { return $n + LIMIT; }
        function closure(): callable { return function (): int { return LIMIT; }; }
        class Example { $n: int = LIMIT; function value(): int { return LIMIT; } }
        $f = hostValue; $host = $f(); $default = value(); $closure = closure()();
        $object = new Example(); $method = $object->value(); $field = $object->n;
        $list = [LIMIT]; $map = [LIMIT => LIMIT];";
    assert!(check(&runtime, source).is_empty());
    runtime.execute_source(source, &mut Vec::new()).unwrap();
    for name in ["closure", "method", "field"] {
        assert_eq!(runtime.get_global(name), Some(&Value::Int(10)), "{name}");
    }
    assert_eq!(runtime.get_global("default"), Some(&Value::Int(20)));
    assert_eq!(runtime.get_global("host"), Some(&Value::Int(7)));
    assert_eq!(
        runtime.get_global("list"),
        Some(&Value::list(vec![Value::Int(10)]))
    );
}

#[test]
fn constants_are_visible_inside_isolated_modules_but_runtime_local() {
    let mut runtime = Runtime::new();
    runtime
        .register_constant("HOST_LIMIT", Value::Int(42))
        .unwrap();
    runtime
        .execute_source(
            &format!(
                "require '{}' as Constants; $answer = Constants::answer(); $callback = Constants::callback(); $captured = $callback();",
                concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/constants.scripta").replace('\\', "/")
            ),
            &mut Vec::new(),
        )
        .unwrap();
    assert_eq!(runtime.get_global("answer"), Some(&Value::Int(42)));
    assert_eq!(runtime.get_global("captured"), Some(&Value::Int(42)));
    let mut other = Runtime::new();
    assert_eq!(other.get_constant("HOST_LIMIT"), None);
    let error = other
        .execute_source("$x = HOST_LIMIT;", &mut Vec::new())
        .unwrap_err();
    assert!(error.message.contains("unregistered constant"), "{error}");
}

#[test]
fn failed_registration_preserves_constants_and_rejects_function_collisions() {
    let mut runtime = Runtime::new();
    runtime
        .register_constant("OPTION", Value::String("option".into()))
        .unwrap();
    assert_eq!(
        runtime
            .register_constant("OPTION", Value::Int(1))
            .unwrap_err()
            .kind,
        "RegistryError"
    );
    assert_eq!(
        runtime.register("OPTION", native()).unwrap_err().kind,
        "RegistryError"
    );
    assert_eq!(
        runtime.get_constant("OPTION"),
        Some(&Value::String("option".into()))
    );
    runtime.register("existing", native()).unwrap();
    assert!(
        runtime
            .register_constant("existing", Value::Int(1))
            .is_err()
    );
    runtime
        .execute_source("function script() {}", &mut Vec::new())
        .unwrap();
    assert!(runtime.register_constant("script", Value::Int(1)).is_err());

    for source in ["function OPTION() {}", "{ function OPTION() {} }"] {
        let errors = check(&runtime, source);
        assert!(
            errors.iter().any(|e| e.message.contains("constant OPTION")),
            "{errors:?}"
        );
        let error = runtime.execute_source(source, &mut Vec::new()).unwrap_err();
        assert!(error.message.contains("constant OPTION"), "{error}");
    }

    // A retained closure may still resolve a nested function from an earlier run.
    runtime.execute_source("function capture() { function nested() {} return function () { return nested; }; } $saved = capture();", &mut Vec::new()).unwrap();
    assert!(runtime.register_constant("nested", Value::Int(1)).is_err());
    runtime
        .execute_source("$result = existing(); $saved()();", &mut Vec::new())
        .unwrap();
    assert_eq!(runtime.get_global("result"), Some(&Value::Int(7)));
}

#[test]
fn invalid_names_values_and_exact_byte_boundaries_are_checked_atomically() {
    let mut runtime = Runtime::new();
    for name in [
        "",
        "1A",
        "$A",
        "A::B",
        "has space",
        "世界",
        "true",
        "private",
        "readonly",
        "const",
        "switch",
        "case",
        "default",
        "and",
        "or",
        "xor",
    ] {
        assert_eq!(
            runtime
                .register_constant(name, Value::Int(1))
                .unwrap_err()
                .kind,
            "RegistryError",
            "{name}"
        );
        assert!(runtime.get_constant(name).is_none());
    }
    for value in [
        Value::Float(f64::NAN),
        Value::Float(f64::INFINITY),
        Value::list(vec![]),
        Value::map(vec![]),
        Value::native_function("callback", native()),
    ] {
        assert!(runtime.register_constant("INVALID", value).is_err());
        assert!(runtime.get_constant("INVALID").is_none());
    }
    let mut runtime = Runtime::with_options(RuntimeOptions {
        max_value_bytes: Some(size_of::<Value>() + 4),
        ..Default::default()
    });
    runtime
        .register_constant("EXACT", Value::String("1234".into()))
        .unwrap();
    assert!(
        runtime
            .register_constant("OVER", Value::String("12345".into()))
            .is_err()
    );
    assert!(runtime.get_constant("OVER").is_none());
    runtime
        .register_constant("EXACT_BYTES", Value::Bytes(Rc::from(&b"1234"[..])))
        .unwrap();
    assert!(
        runtime
            .register_constant("OVER_BYTES", Value::Bytes(Rc::from(&b"12345"[..])))
            .is_err()
    );
    assert!(runtime.get_constant("OVER_BYTES").is_none());
    runtime
        .execute_source("$value = EXACT;", &mut Vec::new())
        .unwrap();
    assert_eq!(
        runtime.get_global("value"),
        Some(&Value::String("1234".into()))
    );
}

#[test]
fn checker_uses_constant_types_without_executing_and_failures_keep_assignments() {
    let mut runtime = Runtime::new();
    runtime
        .register_constant("TIMEOUT", Value::Int(10))
        .unwrap();
    runtime
        .register_constant("TEXT", Value::String("text".into()))
        .unwrap();
    runtime
        .register(
            "consume",
            NativeFunction::new(
                NativeSignature::new(vec![NativeType::Int], NativeType::Null),
                |_, _| panic!("checking must not invoke native code"),
            ),
        )
        .unwrap();
    assert!(check(&runtime, "consume(TIMEOUT);").is_empty());
    for source in [
        "consume(TEXT);",
        "TIMEOUT . TEXT;",
        "echo TIMEOUT;",
        "TIMEOUT();",
        "function wrong(): string { return TIMEOUT; }",
    ] {
        let errors = check(&runtime, source);
        assert!(!errors.is_empty(), "{source}");
        assert!(errors.iter().all(|e| e.code == "E0310"));
    }
    runtime.set_global("preserved", Value::Int(99)).unwrap();
    let source = "$preserved = UNKNOWN_CONSTANT;";
    let error = runtime.execute_source(source, &mut Vec::new()).unwrap_err();
    assert!(error.message.contains("UNKNOWN_CONSTANT"));
    assert!(error.message.contains("unregistered constant"));
    assert_eq!(error.span.start, source.find("UNKNOWN_CONSTANT").unwrap());
    assert_eq!(runtime.get_global("preserved"), Some(&Value::Int(99)));
    for source in [
        "TIMEOUT = 20;",
        "TIMEOUT += 1;",
        "TIMEOUT++;",
        "TIMEOUT[0] = 1;",
    ] {
        assert!(
            scr_lexer::lex(source)
                .map(|tokens| scr_parser::parse(&tokens).is_err())
                .unwrap_or(true),
            "{source}"
        );
    }
    assert_eq!(runtime.get_constant("TIMEOUT"), Some(&Value::Int(10)));
}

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

#[test]
fn script_and_host_constants_compose_without_replacing_each_other() {
    let mut runtime = Runtime::new();
    runtime
        .register_constant("HOST_BASE", Value::Int(40))
        .unwrap();
    let source = "const ANSWER = HOST_BASE + 2; $answer = ANSWER;";
    assert!(check(&runtime, source).is_empty());
    run(&mut runtime, source);
    assert_eq!(runtime.get_global("answer"), Some(&Value::Int(42)));
    assert!(runtime.register_constant("ANSWER", Value::Int(0)).is_err());
    assert!(runtime.register("ANSWER", native()).is_err());
    for source in ["const HOST_BASE = 0;", "{ const HOST_BASE = 0; }"] {
        assert!(!check(&runtime, source).is_empty());
        assert!(runtime.execute_source(source, &mut Vec::new()).is_err());
        assert_eq!(runtime.get_constant("HOST_BASE"), Some(&Value::Int(40)));
    }
    run(
        &mut runtime,
        "function retain() { const RETAINED = 7; return function () { return RETAINED; }; } $saved = retain();",
    );
    assert!(
        runtime
            .register_constant("RETAINED", Value::Int(0))
            .is_err()
    );
    run(&mut runtime, "$retained = $saved();");
    assert_eq!(runtime.get_global("retained"), Some(&Value::Int(7)));
}
