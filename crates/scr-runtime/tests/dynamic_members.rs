use scr_runtime::{NativeObject, Runtime, RuntimeOptions, Value};
use std::{cell::Cell, rc::Rc};

fn execute(rt: &mut Runtime, source: &str) {
    rt.execute_source(source, &mut Vec::new()).unwrap();
}

#[test]
fn reads_writes_calls_bound_methods_and_callable_fields_share_normal_semantics() {
    let mut rt = Runtime::new();
    execute(
        &mut rt,
        "class Box { $name: string = 'Ada'; $tags: list = []; $callback = function ($n: int): int { return $n + 1; }; function save($suffix: string = '!'): string { return $this->name . $suffix; } } $box = new Box(); $method = 'save'; $field = 'name'; $first = $box->$method(); $bound = $box->$method; $box->$field = 'Grace'; $second = $bound('?'); $box->{'tags'}[] = 'tag'; $box->{'tags'}[0] .= '!'; $call = 'callback'; $result = $box->$call(4); $copy = $box; $box = new Box(); $third = $bound(); $tags = $copy->{'tags'};",
    );
    for (name, value) in [
        ("first", Value::String("Ada!".into())),
        ("second", Value::String("Grace?".into())),
        ("third", Value::String("Grace!".into())),
        ("result", Value::Int(5)),
    ] {
        assert_eq!(rt.get_global(name), Some(&value));
    }
    assert_eq!(
        rt.get_global("tags"),
        Some(&Value::list(vec![Value::String("tag!".into())]))
    );
}

#[test]
fn receivers_and_names_run_once_before_arguments_or_assignment_rhs() {
    let mut rt = Runtime::new();
    execute(
        &mut rt,
        "class Log { $events: string = ''; } class Box { $value: int = 1; $other: int = 10; function one($value: string): string { return 'one:' . $value; } function two($value: string): string { return 'two:' . $value; } } function receiver($log: Log, $box: Box): Box { $log->events .= 'r'; return $box; } function name($log: Log): string { $log->events .= 'n'; return 'value'; } function rhs($log: Log): int { $log->events .= 'v'; return 2; } $log = new Log(); $box = new Box(); receiver($log, $box)->{name($log)} += rhs($log); $events = $log->events; $value = $box->value; $method = 'one'; $selected = $box->$method(($method = 'two')); $field = 'value'; $change = function (): int { $field = 'other'; return 3; }; $box->$field += $change(); $updated = $box->value; $untouched = $box->other;",
    );
    assert_eq!(rt.get_global("events"), Some(&Value::String("rnv".into())));
    assert_eq!(rt.get_global("value"), Some(&Value::Int(3)));
    assert_eq!(
        rt.get_global("selected"),
        Some(&Value::String("one:two".into()))
    );
    assert_eq!(rt.get_global("updated"), Some(&Value::Int(6)));
    assert_eq!(rt.get_global("untouched"), Some(&Value::Int(10)));
}

#[test]
fn changing_names_receivers_and_field_kinds_do_not_reuse_stale_hints() {
    let mut rt = Runtime::new();
    execute(
        &mut rt,
        "class A { $callback = function (): int { return 3; }; function one(): int { return 1; } function two(): int { return 2; } } class B { function one(): int { return 10; } function two(): int { return 20; } } $a = new A(); $b = new B(); $names = ['one', 'two', 'callback']; $sum = 0; for ($i = 0; $i < 300; $i += 1) { $name = $names[$i % 3]; $sum += $a->$name(); } $sum2 = 0; $objects = [$a, $b]; for ($i = 0; $i < 100; $i += 1) { $object = $objects[$i % 2]; $name = 'two'; $sum2 += $object->$name(); }",
    );
    assert_eq!(rt.get_global("sum"), Some(&Value::Int(600)));
    assert_eq!(rt.get_global("sum2"), Some(&Value::Int(1100)));
}

#[test]
fn dynamic_errors_match_literal_access_and_failed_writes_preserve_fields() {
    for (literal, dynamic) in [
        ("$o->missing;", "$o->$name;"),
        ("$o->missing = 1;", "$o->$name = 1;"),
        ("$o->missing();", "$o->$name();"),
        ("$o->method('bad');", "$o->{'method'}('bad');"),
        ("$o->uninitialized;", "$o->{'uninitialized'};"),
        ("$o->value();", "$o->{'value'}();"),
    ] {
        let setup = "class Box { $value: int = 7; $uninitialized: int; function method($n: int): int { return $n; } } $o = new Box(); $name = 'missing';";
        let a = Runtime::new()
            .execute_source(&format!("{setup}{literal}"), &mut Vec::new())
            .unwrap_err();
        let b = Runtime::new()
            .execute_source(&format!("{setup}{dynamic}"), &mut Vec::new())
            .unwrap_err();
        assert_eq!(a.message, b.message, "{literal} / {dynamic}");
    }
    let mut rt = Runtime::new();
    execute(
        &mut rt,
        "class Box { $value: int = 7; } $o = new Box(); $field = 'value'; $caught = false; try { $o->$field = 'bad'; } catch (TypeError $e) { $caught = true; } $value = $o->value;",
    );
    assert_eq!(rt.get_global("caught"), Some(&Value::Bool(true)));
    assert_eq!(rt.get_global("value"), Some(&Value::Int(7)));
    for name in ["1", "true", "null", "[]"] {
        let source = format!("$field = {name}; $o->$field;");
        let error = rt.execute_source(&source, &mut Vec::new()).unwrap_err();
        assert!(error.message.starts_with("TypeError:"), "{error}");
        assert_eq!(&source[error.span.start..error.span.end], "$field");
    }
}

#[test]
fn lookup_failures_precede_arguments_and_bad_receivers_precede_name_effects() {
    let mut rt = Runtime::new();
    execute(
        &mut rt,
        "class Box {} $o = new Box(); $n = 0; $method = 'missing'; try { $o->$method(($n = 1)); } catch ($e) {} $first = $n;",
    );
    let error = rt
        .execute_source("1->{($n = 2)};", &mut Vec::new())
        .unwrap_err();
    assert!(error.message.contains("property access requires"));
    execute(&mut rt, "$second = $n;");
    assert_eq!(rt.get_global("first"), Some(&Value::Int(0)));
    assert_eq!(rt.get_global("second"), Some(&Value::Int(0)));
}

#[derive(Debug)]
struct HostBox {
    value: Cell<i64>,
    closed: Cell<bool>,
}
impl NativeObject for HostBox {
    fn type_name(&self) -> &'static str {
        "HostBox"
    }
    fn get_property(&self, name: &str) -> Result<Value, String> {
        if self.closed.get() {
            return Err("closed host object".into());
        }
        if name != "value" {
            return Err("unknown host property".into());
        }
        Ok(Value::Int(self.value.get()))
    }
    fn set_property(&self, name: &str, value: Value) -> Result<(), String> {
        if self.closed.get() {
            return Err("closed host object".into());
        }
        if name != "value" {
            return Err("unknown host property".into());
        }
        let Value::Int(value) = value else {
            return Err("host property requires int".into());
        };
        self.value.set(value);
        Ok(())
    }
}

#[test]
fn native_property_checks_and_logical_limits_remain_enforced() {
    let host = Rc::new(HostBox {
        value: Cell::new(1),
        closed: Cell::new(false),
    });
    let mut rt = Runtime::new();
    rt.set_global("o", Value::NativeObject(host.clone()))
        .unwrap();
    execute(
        &mut rt,
        "$field = 'value'; $o->$field += 2; $read = $o->$field;",
    );
    assert_eq!(rt.get_global("read"), Some(&Value::Int(3)));
    host.closed.set(true);
    assert!(
        rt.execute_source("$o->$field;", &mut Vec::new())
            .unwrap_err()
            .message
            .contains("closed host object")
    );
    let setup = "class Box { $name: string = 'old'; } $o = new Box(); $f = 'name';";
    let mut probe = Runtime::new();
    execute(&mut probe, setup);
    let Some(Value::NativeObject(object)) = probe.get_global("o") else {
        panic!()
    };
    let limit = std::mem::size_of::<Value>() + object.payload_bytes() + 1;
    for extra in [0, 1] {
        let mut rt = Runtime::with_options(RuntimeOptions {
            max_value_bytes: Some(limit),
            ..Default::default()
        });
        execute(&mut rt, setup);
        let source = format!("$o->$f = '{}';", "x".repeat(4 + extra));
        let result = rt.execute_source(&source, &mut Vec::new());
        assert_eq!(result.is_ok(), extra == 0);
        execute(&mut rt, "$read = $o->name;");
        assert_eq!(
            rt.get_global("read"),
            Some(&Value::String(
                if extra == 0 { "xxxx" } else { "old" }.into()
            ))
        );
    }
}
