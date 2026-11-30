use scr_runtime::{NativeFunction, NativeSignature, NativeType, Runtime, RuntimeOptions, Value};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

fn execute(runtime: &mut Runtime, source: &str) -> (u8, Vec<u8>) {
    let mut output = Vec::new();
    let code = runtime.execute_source(source, &mut output).unwrap();
    (code, output)
}

#[test]
fn strict_equality_grouped_labels_and_no_fallthrough() {
    for (value, expected) in [
        ("1", "int"),
        ("'1'", "string"),
        ("true", "bool"),
        ("1.0", "float"),
        ("null", "null"),
        ("[1]", "list"),
        ("['a' => 1]", "map"),
        ("99", "default"),
    ] {
        let source = format!(
            "switch ({value}) {{ case '1': echo 'string'; case true: echo 'bool'; case 1: echo 'int'; case 1.0: echo 'float'; case null: echo 'null'; case [1]: echo 'list'; case ['a' => 1]: echo 'map'; default: echo 'default'; }}"
        );
        assert_eq!(execute(&mut Runtime::new(), &source).1, expected.as_bytes());
    }
    for (source, expected) in [
        (
            "switch ('restart') { case 'start', 'restart': echo 'yes'; default: echo 'no'; }",
            "yes",
        ),
        (
            "switch (1) { case 1: case 2: echo 'no'; default: echo 'no'; }",
            "",
        ),
        ("switch (0) { case 1: echo 'no'; }", ""),
        ("switch (0) {} echo 'ok';", "ok"),
        (
            "switch (1) { case 1: echo 'first'; case 1: echo 'second'; }",
            "first",
        ),
    ] {
        assert_eq!(execute(&mut Runtime::new(), source).1, expected.as_bytes());
    }
}

#[test]
fn subject_runs_once_and_labels_short_circuit_left_to_right() {
    let mut rt = Runtime::new();
    let (_, output) = execute(
        &mut rt,
        "$subject = 0; $labels = 0; switch ($subject += 1) { case ($labels += 2), ($labels -= 1), missing(): echo 'ok'; case missing(): echo 'bad'; default: echo 'bad'; }",
    );
    assert_eq!(output, b"ok");
    assert_eq!(rt.get_global("subject"), Some(&Value::Int(1)));
    assert_eq!(rt.get_global("labels"), Some(&Value::Int(1)));
    assert_eq!(execute(&mut rt, "$list = [1]; switch ($list) { case ($list[0] = 2): echo 'bad'; case [1]: echo 'snapshot'; }").1, b"snapshot");
    assert_eq!(
        rt.get_global("list"),
        Some(&Value::list(vec![Value::Int(2)]))
    );
    let error = rt
        .execute_source(
            "switch (0) { case missing(): echo 'bad'; default: echo 'bad'; }",
            &mut Vec::new(),
        )
        .unwrap_err();
    assert!(error.message.contains("undefined function"), "{error}");
}

#[test]
fn break_exits_nearest_construct_and_continue_reaches_loop_increment() {
    let mut rt = Runtime::new();
    let (_, output) = execute(
        &mut rt,
        "for ($i = 0; $i < 3; $i += 1) { switch ($i) { case 0: echo 'a'; break; echo 'bad'; case 1: continue; default: while (true) { echo 'b'; break; } switch (1) { case 1: break; } echo 'c'; } echo 'd'; } echo 'end';",
    );
    assert_eq!(output, b"adbcdend");
    assert_eq!(rt.get_global("i"), None);
    execute(
        &mut rt,
        "$count = 0; foreach ([0, 1] as $n) { switch ($n) { case 0: continue; default: $count += 1; } } $n = 0; while ($n < 3) { $n += 1; switch ($n) { case 2: continue; default: $count += 1; } }",
    );
    assert_eq!(rt.get_global("count"), Some(&Value::Int(3)));
}

#[test]
fn arms_use_block_scopes_and_cleanup_on_break_throw_and_exit() {
    let mut rt = Runtime::new();
    execute(
        &mut rt,
        "$result = 0; switch (1) { case 1: $local = 7; $result = $local; break; } try { switch (1) { case 1: $thrown = 9; throw 'failure'; } } catch ($e) { $result += 1; }",
    );
    assert_eq!(rt.get_global("result"), Some(&Value::Int(8)));
    for name in ["local", "thrown", "e"] {
        assert!(rt.get_global(name).is_none());
    }
    assert_eq!(
        execute(&mut rt, "switch (1) { default: $exiting = 1; exit(7); }").0,
        7
    );
    assert!(rt.get_global("exiting").is_none());
    execute(&mut rt, "$after = 1;");
    assert_eq!(rt.get_global("after"), Some(&Value::Int(1)));
}

#[test]
fn return_throw_and_finally_keep_existing_signal_rules() {
    let source = "function f($n: int): int { switch ($n) { case 1: try { break; } finally { return 7; } default: try { return 2; } finally { echo 'cleanup'; } } return 9; } $a = f(1); $b = f(2);";
    let mut rt = Runtime::new();
    assert_eq!(execute(&mut rt, source).1, b"cleanup");
    assert_eq!(rt.get_global("a"), Some(&Value::Int(7)));
    assert_eq!(rt.get_global("b"), Some(&Value::Int(2)));
    let (_, output) = execute(
        &mut rt,
        "switch (1) { case 1: try { break; } finally { echo 'finally'; } echo 'bad'; } echo 'after';",
    );
    assert_eq!(output, b"finallyafter");
}

#[test]
fn functions_methods_and_repeated_loop_calls_fall_back_safely() {
    let source = "function choose($n: int): int { switch ($n) { case 0, 2: return 10; default: return 20; } } class Choice { function choose($n: int): int { switch ($n) { case 0, 2: return 10; default: return 20; } } } $obj = new Choice(); $sum = 0; for ($i = 0; $i < 50; $i += 1) { $sum += choose($i); $sum += $obj->choose($i); }";
    let mut rt = Runtime::new();
    execute(&mut rt, source);
    assert_eq!(rt.get_global("sum"), Some(&Value::Int(1960)));
}

#[test]
fn scanning_labels_obeys_exact_instruction_budgets_and_cancellation() {
    // One switch checkpoint and one per visited label; the unselected body
    // and default arm consume no statement checkpoints.
    let source = "switch (0) { case 1, 2: echo 'bad'; }";
    for (budget, succeeds) in [(3, true), (2, false)] {
        let mut rt = Runtime::with_options(RuntimeOptions {
            instruction_limit: Some(budget),
            ..Default::default()
        });
        let result = rt.execute_source(source, &mut Vec::new());
        assert_eq!(result.is_ok(), succeeds, "{result:?}");
        if let Err(error) = result {
            assert!(error.message.contains("instruction limit"), "{error}");
        }
    }
    let flag = Arc::new(AtomicBool::new(false));
    let mut rt = Runtime::with_options(RuntimeOptions {
        interrupt_flag: Some(flag.clone()),
        ..Default::default()
    });
    let observed = flag.clone();
    rt.register(
        "cancel",
        NativeFunction::new(
            NativeSignature::new(vec![], NativeType::Int),
            move |_, _| {
                observed.store(true, Ordering::Relaxed);
                Ok(Value::Int(1))
            },
        ),
    )
    .unwrap();
    let error = rt
        .execute_source(
            "switch (0) { case cancel(), missing(): echo 'bad'; }",
            &mut Vec::new(),
        )
        .unwrap_err();
    assert!(error.message.contains("interrupted"), "{error}");
    flag.store(false, Ordering::Relaxed);
    execute(&mut rt, "$after = 1;");
    assert_eq!(rt.get_global("after"), Some(&Value::Int(1)));
}
