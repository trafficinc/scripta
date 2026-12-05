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
