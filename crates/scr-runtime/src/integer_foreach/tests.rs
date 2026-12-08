use crate::{MapKey, Runtime, RuntimeOptions, Value, test_support};

fn compare(source: &str, options: RuntimeOptions) -> Runtime {
    let (mut fast, mut reference) = test_support::runtimes(options);
    reference.disable_integer_foreach = true;
    let _ = test_support::compare_with_recovery(&mut fast, &mut reference, source, "$recovered=1;");
    assert_eq!(reference.integer_foreach_executed, 0);
    fast
}

#[test]
fn integer_bodies_preserve_aliases_real_bindings_and_statement_order() {
    for source in [
        "$items=[1,2,3,4];$snapshot=$items;$x=99;$sum=0;foreach($items as $x){$sum+=$x;} $seen=$x;",
        "$items=[2,3,4];$sum=0;$other=1;foreach($items as $x){$sum+=$x;$other=($other+$sum)*3%97;}",
        "$items=[1,2,3,4];$sum=100;foreach($items as $x){$sum-=$x;$sum/=1;}",
        "$sum=0;$other=3;foreach([1,2,3] as $x){$sum=$sum+$x;$other*=$sum;}",
        "$items=['a'=>1,'世界🦀'=>2,3=>3];$sum=0;foreach($items as $x){$sum+=$x;}",
    ] {
        let runtime = compare(source, RuntimeOptions::default());
        assert_eq!(runtime.integer_foreach_executed, 1, "{source}");
    }
    let runtime = compare(
        "$items=[1,2,3,4];$snapshot=$items;$x=99;$sum=0;foreach($items as $x){$sum+=$x;}",
        RuntimeOptions::default(),
    );
    assert_eq!(runtime.get_global("sum"), Some(&Value::Int(10)));
    assert_eq!(runtime.get_global("x"), Some(&Value::Int(99)));
    assert_eq!(runtime.get_global("items"), runtime.get_global("snapshot"));
}

#[test]
fn parameter_capture_and_hashed_accumulators_resolve_per_entry() {
    for source in [
        "function sum($items,$seed){$total=$seed;foreach($items as $x){$total+=$x;}return $total;}$a=sum([1,2,3],10);$b=sum([4,5],20);",
        "function make(){$total=1;$items=[2,3];return function(){foreach($items as $x){$total+=$x;}return $total;};}$f=make();$a=$f();$b=$f();",
        "function sum($items,$total){foreach($items as $x){$total+=$x;}return $total;}$a=sum([1,2,3],10);",
    ] {
        let runtime = compare(source, RuntimeOptions::default());
        assert!(runtime.integer_foreach_executed > 0, "{source}");
    }
    let (mut fast, mut reference) = test_support::runtimes(RuntimeOptions::default());
    reference.disable_integer_foreach = true;
    for runtime in [&mut fast, &mut reference] {
        runtime.environments.force_hash_bindings();
    }
    test_support::compare_source(
        &mut fast,
        &mut reference,
        "$sum=0;$other=1;foreach([1,2,3] as $x){$sum+=$x;$other+=$sum;}",
    )
    .unwrap();
    assert_eq!(fast.integer_foreach_executed, 1);
}

#[test]
fn failures_limits_and_recovery_keep_completed_writes_and_error_traces() {
    for source in [
        "$sum=0;$seen=0;foreach([1,2,0,4] as $x){$seen+=1;$sum+=10/$x;}",
        "$sum=9223372036854775806;$seen=0;foreach([1,1,1] as $x){$seen+=1;$sum+=$x;}",
        "function f($items){$sum=0;foreach($items as $x){$sum+=10/$x;}return $sum;}$seen=f([1,2,0]);",
        "$sum=0;foreach([1,2,3] as $x){$sum+=$x;}",
    ] {
        let mut options = vec![RuntimeOptions::default()];
        options.extend((0..45).map(|n| RuntimeOptions {
            instruction_limit: Some(n),
            ..Default::default()
        }));
        options.extend((0..7).map(|n| RuntimeOptions {
            max_scopes: Some(n),
            ..Default::default()
        }));
        options.extend((0..4).map(|n| RuntimeOptions {
            recursion_limit: n,
            ..Default::default()
        }));
        let exact = std::mem::size_of::<Value>();
        options.extend([0, exact - 1, exact, exact + 1, 1024].into_iter().map(|n| {
            RuntimeOptions {
                max_value_bytes: Some(n),
                ..Default::default()
            }
        }));
        for options in options {
            let quota = options.max_value_bytes.is_some();
            let runtime = compare(source, options);
            if quota {
                assert_eq!(runtime.integer_foreach_executed, 0);
            }
        }
    }
    let runtime = compare(
        "$sum=0;$seen=0;foreach([1,2,0,4] as $x){$seen+=1;$sum+=10/$x;}",
        RuntimeOptions::default(),
    );
    assert_eq!(runtime.get_global("sum"), Some(&Value::Int(15)));
    assert_eq!(runtime.get_global("seen"), Some(&Value::Int(3)));
}

#[test]
fn unsupported_types_effects_control_flow_and_input_writes_fall_back() {
    for source in [
        "$sum=0;foreach([] as $x){$sum+=$missing;}",
        "$sum=0;foreach([1,2.5,3] as $x){$sum+=$x;}",
        "$sum=0;foreach([1,[2],3] as $x){$sum+=$x;}",
        "$sum=0;foreach(['a'=>1,'b'=>2] as $k=>$x){$sum+=$x;}",
        "$sum=0;foreach([1,2,3] as $x){$x+=1;$sum+=$x;}",
        "$sum=0;foreach([1,2,3] as $x){$temporary=$x+1;$sum+=$temporary;}",
        "$sum=0;foreach([1,2,3] as $x){$sum+=$x;if($x===2){break;}}",
        "$sum=0;foreach([1,2,3] as $x){echo 'effect';$sum+=$x;}",
        "function value($x){echo 'call';return $x;}$sum=0;foreach([1,2,3] as $x){$sum+=value($x);}",
        "$items=[1,2,3];$sum=0;foreach($items as $x){$items=[];$sum+=$x;}",
        "$items=[1,2,3];$sum=0;foreach($items as $x){$items[0]=99;$sum+=$x;}",
        "$sum=0;foreach([1,2,3] as $x){$f=function(){return $x;};$sum+=$x;}",
    ] {
        let runtime = compare(source, RuntimeOptions::default());
        assert_eq!(runtime.integer_foreach_executed, 0, "{source}");
    }
}

#[test]
fn bounded_admission_has_exact_and_plus_one_limits() {
    for count in [16, 17] {
        let initializers: String = (0..count).map(|i| format!("$sum{i}=0;")).collect();
        let assignments: String = (0..count).map(|i| format!("$sum{i}+=$x;")).collect();
        let source = format!("{initializers}foreach([1,2] as $x){{{assignments}}}");
        assert_eq!(
            compare(&source, RuntimeOptions::default()).integer_foreach_executed,
            usize::from(count == 16)
        );
    }
    let expression = vec!["$x"; 32].join("+");
    for grouped in [false, true] {
        let first = if grouped {
            format!("({expression})")
        } else {
            expression.clone()
        };
        // Two assignments with 63 expression nodes each total 128 nodes.
        let source = format!("$sum=0;foreach([1,2] as $x){{$sum+={first};$sum+={expression};}}");
        assert_eq!(
            compare(&source, RuntimeOptions::default()).integer_foreach_executed,
            usize::from(!grouped)
        );
    }
    for length in [65_536, 65_537] {
        let (mut fast, mut reference) = test_support::runtimes(RuntimeOptions::default());
        reference.disable_integer_foreach = true;
        for runtime in [&mut fast, &mut reference] {
            runtime
                .set_global("items", Value::list(vec![Value::Int(1); length]))
                .unwrap();
        }
        test_support::compare_source(
            &mut fast,
            &mut reference,
            "$sum=0;foreach($items as $x){$sum+=$x;}",
        )
        .unwrap();
        assert_eq!(fast.integer_foreach_executed, usize::from(length == 65_536));
    }
    for statements in [32, 33] {
        let source = format!(
            "$sum=0;foreach([1,2] as $x){{{}}}",
            "$sum+=$x;".repeat(statements)
        );
        assert_eq!(
            compare(&source, RuntimeOptions::default()).integer_foreach_executed,
            usize::from(statements == 32)
        );
    }
    for groups in [32, 33] {
        let source = format!(
            "$sum=0;foreach([1,2] as $x){{$sum+={} $x {};}}",
            "(".repeat(groups),
            ")".repeat(groups)
        );
        assert_eq!(
            compare(&source, RuntimeOptions::default()).integer_foreach_executed,
            usize::from(groups == 32)
        );
    }
}

#[test]
fn concurrent_cancellation_publishes_progress_and_cleans_up() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let flag = Arc::new(AtomicBool::new(false));
    let mut runtime = Runtime::with_options(RuntimeOptions {
        interrupt_flag: Some(flag.clone()),
        ..Default::default()
    });
    runtime
        .set_global("items", Value::list(vec![Value::Int(1); 65_536]))
        .unwrap();
    // Keep executing in optimized builds until the other thread interrupts;
    // a single bounded foreach may finish before its flag is set.
    let source = format!(
        "$sum=0;while(true){{foreach($items as $x){{{}}}}}",
        "$sum+=1;".repeat(32)
    );
    let program = scr_parser::parse(&scr_lexer::lex(&source).unwrap()).unwrap();
    let other = flag.clone();
    let worker = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(50));
        other.store(true, Ordering::Relaxed);
    });
    let result = runtime.execute(&program, &mut Vec::new());
    worker.join().unwrap();
    assert!(result.unwrap_err().message.contains("interrupted"));
    assert!(runtime.integer_foreach_executed > 0);
    let Some(Value::Int(sum)) = runtime.get_global("sum") else {
        panic!()
    };
    assert!(*sum > 0);
    assert!(runtime.get_global("x").is_none());
    assert_eq!(runtime.environments.live, 1);
    assert_eq!(runtime.environments.cursor.current, 0);
    assert!(runtime.execution.stack.is_empty());
    flag.store(false, Ordering::Relaxed);
    runtime
        .execute_source("$recovered=1;", &mut Vec::new())
        .unwrap();
}

#[test]
fn map_input_snapshot_remains_independent() {
    let runtime = compare(
        "$items=['a'=>1,'b'=>2];$snapshot=$items;$sum=0;foreach($items as $x){$sum+=$x;}",
        RuntimeOptions::default(),
    );
    assert_eq!(runtime.get_global("sum"), Some(&Value::Int(3)));
    assert_eq!(
        runtime.get_global("items"),
        Some(&Value::map(vec![
            (MapKey::String("a".into()), Value::Int(1)),
            (MapKey::String("b".into()), Value::Int(2))
        ]))
    );
    assert_eq!(runtime.get_global("items"), runtime.get_global("snapshot"));
}
