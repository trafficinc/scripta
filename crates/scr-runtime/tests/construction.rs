use scr_runtime::{Runtime, RuntimeOptions, Value};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

fn execute(runtime: &mut Runtime, source: &str) {
    runtime.execute_source(source, &mut Vec::new()).unwrap();
}

#[test]
fn named_arguments_keep_source_order_and_defaults_use_parameter_scope() {
    let mut runtime = Runtime::new();
    let mut output = Vec::new();
    runtime.execute_source(r#"
        function mark($label: string): string { echo $label; return $label; }
        class Record {
            readonly $value: string;
            function __construct($first: string, $middle: string = $first . "!", $last: string = "Z", ...$rest: string) {
                $this->value = $first . $middle . $last;
            }
        }
        $r = new Record(last: mark("L"), first: mark("F"));
        $value = $r->value;
    "#, &mut output).unwrap();
    assert_eq!(output, b"LF");
    assert_eq!(
        runtime.get_global("value"),
        Some(&Value::String("FF!L".into()))
    );
    execute(
        &mut runtime,
        "$r = new Record('A', last: 'B'); $value = $r->value;",
    );
    assert_eq!(
        runtime.get_global("value"),
        Some(&Value::String("AA!B".into()))
    );
}

#[test]
fn field_initialization_checks_required_fields_defaults_readonly_and_identity() {
    let mut runtime = Runtime::new();
    let mut output = Vec::new();
    runtime
        .execute_source(
            r#"
        function defaultName(): string { echo "D"; return "default"; }
        class User { readonly $name: string = defaultName(); $age: int; $tags = []; }
        $user = new User { age: 42, name: "Ada", };
        $alias = $user;
        $alias->age = 43;
        $age = $user->age;
        $name = $user->name;
        $other = new User { age: 1 };
    "#,
            &mut output,
        )
        .unwrap();
    assert_eq!(output, b"D");
    assert_eq!(runtime.get_global("age"), Some(&Value::Int(43)));
    assert_eq!(
        runtime.get_global("name"),
        Some(&Value::String("Ada".into()))
    );
    let error = runtime
        .execute_source("$user->name = 'Grace';", &mut Vec::new())
        .unwrap_err();
    assert!(error.message.contains("readonly"), "{error}");
}

#[test]
fn rejected_construction_preserves_destination_and_validates_before_effects() {
    let setup = r#"
        $destination = 7;
        function effect(): string { echo "E"; return "wrong"; }
        class Data { readonly $value: int; }
        class Hidden { private $value: int; }
        class Service { function __construct($value: int, $other: string = "ok") {} }
    "#;
    for (source, message, effects) in [
        ("new Data {}", "missing required field", 0),
        ("new Data { unknown: effect() }", "unknown field", 0),
        ("new Hidden { value: effect() }", "private", 0),
        (
            "new Service { value: effect() }",
            "without a constructor",
            0,
        ),
        (
            "new Service(unknown: effect())",
            "unknown constructor argument",
            0,
        ),
        ("new Service(other: 'x')", "missing constructor argument", 0),
        (
            "new Service(effect(), value: effect())",
            "more than once",
            0,
        ),
        ("new Service(value: 'wrong')", "TypeError", 0),
        ("new Data { value: effect() }", "TypeError", 1),
        ("new Error(message: 'x')", "positional arguments", 0),
        ("new Error {}", "without a constructor", 0),
    ] {
        let mut runtime = Runtime::new();
        execute(&mut runtime, setup);
        let mut output = Vec::new();
        let error = runtime
            .execute_source(&format!("$destination = {source};"), &mut output)
            .unwrap_err();
        assert!(error.message.contains(message), "{source}: {error}");
        assert_eq!(runtime.get_global("destination"), Some(&Value::Int(7)));
        assert_eq!(output, "E".repeat(effects).as_bytes());
        runtime.collect_garbage();
        execute(
            &mut runtime,
            "$ok = new Data { value: 3 }; $read = $ok->value;",
        );
        assert_eq!(runtime.get_global("read"), Some(&Value::Int(3)));
    }
}

#[test]
fn same_class_factory_can_initialize_private_fields_without_leaking_access() {
    let mut runtime = Runtime::new();
    execute(
        &mut runtime,
        r#"
        class Hidden {
            private readonly $value: int = 0;
            function create($value: int): Hidden { return new Hidden { value: $value }; }
            function read(): int { return $this->value; }
        }
        $factory = new Hidden {};
        $object = $factory->create(9);
        $read = $object->read();
    "#,
    );
    assert_eq!(runtime.get_global("read"), Some(&Value::Int(9)));
    assert!(
        runtime
            .execute_source("new Hidden { value: 2 };", &mut Vec::new())
            .unwrap_err()
            .message
            .contains("private")
    );
}

#[test]
fn exact_and_plus_one_field_payload_limits_keep_destination_unchanged() {
    let mut probe = Runtime::new();
    execute(
        &mut probe,
        "class Data { readonly $value: string; } $object = new Data { value: 'xxxx' };",
    );
    let Some(Value::NativeObject(object)) = probe.get_global("object") else {
        panic!()
    };
    let limit = std::mem::size_of::<Value>() + object.payload_bytes();
    for extra in [0, 1] {
        let mut runtime = Runtime::with_options(RuntimeOptions {
            max_value_bytes: Some(limit),
            ..Default::default()
        });
        execute(
            &mut runtime,
            "class Data { readonly $value: string; } $destination = 7;",
        );
        let result = runtime.execute_source(
            &format!(
                "$destination = new Data {{ value: '{}' }};",
                "x".repeat(4 + extra)
            ),
            &mut Vec::new(),
        );
        if extra == 0 {
            result.unwrap();
        } else {
            assert!(result.unwrap_err().message.contains("value byte limit"));
            assert_eq!(runtime.get_global("destination"), Some(&Value::Int(7)));
        }
        runtime.collect_garbage();
    }
}

#[test]
fn cancelled_initialization_keeps_destination_and_runtime_recovers() {
    let flag = Arc::new(AtomicBool::new(false));
    let mut runtime = Runtime::with_options(RuntimeOptions {
        interrupt_flag: Some(flag.clone()),
        ..Default::default()
    });
    execute(
        &mut runtime,
        "class Data { $value: int; } $destination = 7;",
    );
    flag.store(true, Ordering::Relaxed);
    assert!(
        runtime
            .execute_source("$destination = new Data { value: 1 };", &mut Vec::new())
            .is_err()
    );
    assert_eq!(runtime.get_global("destination"), Some(&Value::Int(7)));
    flag.store(false, Ordering::Relaxed);
    execute(&mut runtime, "$destination = new Data { value: 2 };");
}

#[test]
fn checker_reports_known_named_argument_and_field_contract_failures() {
    let runtime = Runtime::new();
    for source in [
        "class Data { $value: int; } new Data {};",
        "class Data { $value: int; } new Data { value: 'x' };",
        "class Data {} new Data { unknown: 1 };",
        "class Service { function __construct($value: int) {} } new Service(value: 'x');",
        "class Service { function __construct($value: int) {} } new Service(unknown: 1);",
        "class Service { function __construct($value: int) {} } new Service(1, value: 2);",
    ] {
        let program = scr_parser::parse(&scr_lexer::lex(source).unwrap()).unwrap();
        assert!(!runtime.check_program(&program).is_empty(), "{source}");
    }
    let source = "class Data { $value: int; } $object = new Data { value: 1 }; class Service { function __construct($value: int = 0, $other: string = 'x') {} } new Service(other: 'ok');";
    let program = scr_parser::parse(&scr_lexer::lex(source).unwrap()).unwrap();
    assert!(runtime.check_program(&program).is_empty());
}

#[test]
fn fatal_default_work_restores_construction_context_and_can_be_skipped() {
    for (declaration, failing, recovery) in [
        (
            "class Data { readonly $value: int = spin(); }",
            "new Data {}",
            "new Data { value: 2 }",
        ),
        (
            "class Data { readonly $value: int; function __construct($value: int = spin(), $other: int = 0) { $this->value = $value; } }",
            "new Data(other: 3)",
            "new Data(value: 2)",
        ),
    ] {
        let mut runtime = Runtime::with_options(RuntimeOptions {
            instruction_limit: Some(100),
            ..Default::default()
        });
        execute(
            &mut runtime,
            &format!(
                "function spin(): int {{ while (true) {{}} }} {declaration} $destination = 7;"
            ),
        );
        let error = runtime
            .execute_source(&format!("$destination = {failing};"), &mut Vec::new())
            .unwrap_err();
        assert!(error.message.contains("instruction limit"), "{error}");
        assert_eq!(runtime.get_global("destination"), Some(&Value::Int(7)));
        runtime.collect_garbage();
        execute(
            &mut runtime,
            &format!("$destination = {recovery}; $read = $destination->value;"),
        );
        assert_eq!(runtime.get_global("read"), Some(&Value::Int(2)));
    }
}

#[test]
fn keyword_labels_and_explicit_null_keep_exact_binding_rules() {
    let mut runtime = Runtime::new();
    execute(
        &mut runtime,
        "class Data { $class; } $data = new Data { class: null }; class Service { $value; function __construct($readonly = 'fallback') { $this->value = $readonly; } } $service = new Service(readonly: null,); $read = $service->value; $field = $data->class;",
    );
    assert_eq!(runtime.get_global("read"), Some(&Value::Null));
    assert_eq!(runtime.get_global("field"), Some(&Value::Null));
    let error = runtime.execute_source("class Variadic { function __construct($first: int = 0, ...$tail: int) {} } new Variadic(tail: 1);", &mut Vec::new()).unwrap_err();
    assert!(
        error.message.contains("fixed constructor parameters"),
        "{error}"
    );
}
