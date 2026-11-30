use scr_runtime::{NativeFunction, NativeSignature, NativeType, Runtime, RuntimeOptions, Value};

#[test]
fn escaped_closures_keep_lexical_access_across_collection_and_host_invocation() {
    let mut runtime = Runtime::new();
    runtime
        .register(
            "Host::invoke",
            NativeFunction::reentrant(
                NativeSignature::new(vec![NativeType::Callable, NativeType::Any], NativeType::Any),
                |context, values| context.invoke(values[0].clone(), &values[1..]),
            ),
        )
        .unwrap();
    runtime
        .execute_source(
            r#"
        class Vault {
            private $value: int = 7;
            function reader(): callable { return function ($other): int { return $other->value; }; }
            function apply($f: callable): int { return Host::invoke($f, $this); }
            function get(): int { return $this->value; }
        }
        $v = new Vault(); $reader = $v->reader();
        $outside = function ($other): int { return $other->value; };
    "#,
            &mut Vec::new(),
        )
        .unwrap();
    runtime.collect_garbage();
    runtime
        .execute_source(
            r#"
        $read = Host::invoke($reader, $v);
        $caught = false;
        try { $v->apply($outside); } catch (PropertyError $e) { $caught = true; }
        $after = $v->get();
    "#,
            &mut Vec::new(),
        )
        .unwrap();
    assert_eq!(runtime.get_global("read"), Some(&Value::Int(7)));
    assert_eq!(runtime.get_global("caught"), Some(&Value::Bool(true)));
    assert_eq!(runtime.get_global("after"), Some(&Value::Int(7)));
    let error = runtime
        .execute_source("$v->value;", &mut Vec::new())
        .unwrap_err();
    assert!(error.message.starts_with("PropertyError:"));
    assert!(error.message.contains("private to Vault"));
}

#[test]
fn defaults_do_not_inherit_the_callers_access_and_failed_calls_restore_it() {
    let mut runtime = Runtime::new();
    runtime
        .execute_source(
            r#"
        class A {
                private $balance: int = 4;
            function create() { return new B(); }
                function get(): int { return $this->balance; }
        }
            class B { $value = $a->balance; }
        $a = new A(); $caught = false;
        try { $a->create(); } catch (PropertyError $e) { $caught = true; }
        $after = $a->get();
    "#,
            &mut Vec::new(),
        )
        .unwrap();
    assert_eq!(runtime.get_global("caught"), Some(&Value::Bool(true)));
    assert_eq!(runtime.get_global("after"), Some(&Value::Int(4)));
    let error = runtime
        .execute_source("$a->balance;", &mut Vec::new())
        .unwrap_err();
    assert!(error.message.contains("private"), "{error}");
}

#[test]
fn fatal_instruction_limits_restore_access_before_the_runtime_is_reused() {
    let mut runtime = Runtime::with_options(RuntimeOptions {
        instruction_limit: Some(100),
        ..Default::default()
    });
    let error = runtime.execute_source("class V { private $balance: int = 1; function spin() { while (true) {} } } $v = new V(); $v->spin();", &mut Vec::new()).unwrap_err();
    assert!(error.message.contains("instruction limit"), "{error}");
    let error = runtime
        .execute_source("$v->balance;", &mut Vec::new())
        .unwrap_err();
    assert!(error.message.starts_with("PropertyError:"), "{error}");
    assert!(error.message.contains("private to V"), "{error}");
}
