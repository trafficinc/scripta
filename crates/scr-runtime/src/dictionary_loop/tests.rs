use crate::{
    MapKey, NativeFunction, NativeSignature, NativeType, Runtime, RuntimeOptions, Value,
    test_support,
};

fn pair(options: RuntimeOptions) -> (Runtime, Runtime) {
    let (mut fast, mut reference) = test_support::runtimes(options);
    reference.disable_dictionary_loops = true;
    for runtime in [&mut fast, &mut reference] {
        for name in ["str", "alias"] {
            runtime
                .register(name, NativeFunction::string_conversion())
                .unwrap();
        }
    }
    (fast, reference)
}
fn source(width: usize, passes: usize, prefix: &str) -> String {
    format!(
        "$total=0;$i=0;$snapshot=$m;for($i=0;$i<{passes};$i+=1){{$key='{prefix}'.str($i%{width});$m[$key]+=1;$total+=$m[$key];}}"
    )
}
fn map(width: usize, prefix: &str) -> Value {
    Value::map(
        (0..width)
            .map(|i| {
                (
                    MapKey::String(format!("{prefix}{i}").into()),
                    Value::Int(i as i64),
                )
            })
            .collect(),
    )
}

#[test]
fn repeated_text_key_positions_follow_assignments_and_each_map_order() {
    for hashed in [false, true] {
        for outer in [false, true] {
            let (mut fast, mut reference) = pair(RuntimeOptions::default());
            for runtime in [&mut fast, &mut reference] {
                runtime.set_global("m", map(64, "世界")).unwrap();
                let Value::Map(mut entries) = map(64, "世界") else {
                    panic!()
                };
                entries.reverse();
                runtime.set_global("other", Value::Map(entries)).unwrap();
                if outer {
                    runtime
                        .set_global("key", Value::String("世界0".into()))
                        .unwrap();
                }
                if hashed {
                    runtime.environments.force_hash_bindings();
                }
            }
            let source = "$sum=0;$snapshot=$m;$copy=$other;for($i=0;$i<129;$i+=1){$key='世界'.str($i%64);$m[$key]+=1;$other[$key]+=2;$sum+=$m[$key]+$other[$key];$key='世界'.str(($i+1)%64);$m[$key]+=3;$sum+=$m[$key];}";
            test_support::compare_source(&mut fast, &mut reference, source).unwrap();
            assert_eq!(fast.dictionary_loops_executed, 1);
            assert_eq!(fast.get_global("key").is_some(), outer);
        }
    }
}

#[test]
fn cached_keys_do_not_hide_later_missing_keys_or_arithmetic_failures() {
    for body in [
        "$key='key'.str(0);$m[$key]+=1;$total+=$m[$key];$key='missing'.str(0);$total+=$m[$key];",
        "$key='key'.str(0);$total+=$m[$key];$key='key'.str(1);$m[$key]+=1;$total+=$m[$key];",
        "$key='key'.str(0);$m[$key]+=1;$total+=$m[$key];$key='key'.str(1/($i-$i));$m[$key]+=1;",
    ] {
        for outer in [false, true] {
            for steps in [None, Some(8), Some(12), Some(16), Some(40)] {
                let (mut fast, mut reference) = pair(RuntimeOptions {
                    instruction_limit: steps,
                    ..Default::default()
                });
                let prefix = if outer { "$key='before';" } else { "" };
                let source = format!(
                    "{prefix}$m=['key0'=>0,'key1'=>9223372036854775807];$total=0;for($i=0;$i<4;$i+=1){{{body}}}"
                );
                let result = test_support::compare_with_recovery(
                    &mut fast,
                    &mut reference,
                    &source,
                    "$recovered=1;",
                );
                assert!(result.is_err());
                assert_eq!(fast.environments.live, 1);
                assert_eq!(fast.get_global("key").is_some(), outer && steps != Some(0));
            }
        }
    }
}

#[test]
fn local_text_binding_bounds_and_warm_parameter_storage_keep_scope_semantics() {
    for count in [8, 9] {
        let assignments = (0..count)
            .map(|i| format!("$k{i}='key'.str($i%2);$m[$k{i}]+=1;"))
            .collect::<String>();
        for hashed in [false, true] {
            let (mut fast, mut reference) = pair(RuntimeOptions::default());
            for runtime in [&mut fast, &mut reference] {
                if hashed {
                    runtime.environments.force_hash_bindings();
                }
            }
            let source = format!(
                "function warm($a,$b,$c,$d,$e,$f,$g,$h){{return $a;}}warm(1,2,3,4,5,6,7,8);$m=['key0'=>0,'key1'=>1];$total=0;for($i=0;$i<3;$i+=1){{{assignments}}}$seen=$total;"
            );
            test_support::compare_source(&mut fast, &mut reference, &source).unwrap();
            assert_eq!(fast.dictionary_loops_executed, usize::from(count == 8));
            assert!(fast.get_global("k0").is_none());
            assert_eq!(fast.environments.live, 1);
            test_support::compare_source(
                &mut fast,
                &mut reference,
                "warm(8,7,6,5,4,3,2,1);$after=7;",
            )
            .unwrap();
        }
    }
}

#[test]
fn dictionary_bodies_preserve_snapshots_scopes_keys_and_hashed_bindings() {
    for width in [1, 64, 256, 2560] {
        for hashed in [false, true] {
            for global_key in [false, true] {
                let (mut fast, mut reference) = pair(RuntimeOptions::default());
                let initial = map(width, "世界🦀");
                for runtime in [&mut fast, &mut reference] {
                    runtime.set_global("m", initial.clone()).unwrap();
                    if hashed {
                        runtime.environments.force_hash_bindings();
                    }
                    if global_key {
                        runtime
                            .set_global("key", Value::String("before".into()))
                            .unwrap();
                    }
                }
                test_support::compare_source(
                    &mut fast,
                    &mut reference,
                    &source(width, 513, "世界🦀"),
                )
                .unwrap();
                assert_eq!(fast.dictionary_loops_executed, 1);
                assert_eq!(reference.dictionary_loops_executed, 0);
                assert_eq!(fast.get_global("snapshot"), Some(&initial));
                assert_eq!(fast.get_global("i"), Some(&Value::Int(513)));
                if global_key {
                    assert_eq!(
                        fast.get_global("key"),
                        Some(&Value::String(format!("世界🦀{}", 512 % width)))
                    );
                } else {
                    assert!(fast.get_global("key").is_none());
                }
            }
        }
    }
}

#[test]
fn integer_and_string_keys_and_multiple_cow_roots_remain_independent() {
    let (mut fast, mut reference) = pair(RuntimeOptions::default());
    test_support::compare_source(
        &mut fast,
        &mut reference,
        r#"
        $m=[0=>1,1=>2,'0'=>3,'1'=>4];$copy=$m;$original=$m;$total=0;
        for($i=0;$i<20;$i+=1){
            $key=''.alias($i%2);
            $m[$key]+=2;
            $copy[$i%2]*=2;
            $total=$total+$m[$key]+$copy[$i%2];
        }
    "#,
    )
    .unwrap();
    assert_eq!(fast.dictionary_loops_executed, 1);
    assert_eq!(
        fast.get_global("original"),
        Some(&Value::map(vec![
            (MapKey::Int(0), Value::Int(1)),
            (MapKey::Int(1), Value::Int(2)),
            (MapKey::String("0".into()), Value::Int(3)),
            (MapKey::String("1".into()), Value::Int(4))
        ]))
    );
    assert_ne!(fast.get_global("m"), fast.get_global("copy"));
    // Reuse the runtime after replacing/reordering an indexed root.
    for runtime in [&mut fast, &mut reference] {
        let Value::Map(mut entries) = map(64, "key") else {
            unreachable!()
        };
        entries.rotate_right(13);
        runtime.set_global("m", Value::Map(entries)).unwrap();
    }
    test_support::compare_source(&mut fast, &mut reference, &source(64, 129, "key")).unwrap();
    assert_eq!(fast.dictionary_loops_executed, 2);
}

#[test]
fn failures_limits_and_frames_publish_only_completed_writes() {
    let normal = "$m=['key0'=>0,'key1'=>1];$key='before';$i=0;$total=0;for($i=0;$i<4;$i+=1){$key='key'.alias($i%2);$m[$key]+=1;$total+=$m[$key];}";
    for source in [
        normal,
        "$m=['key0'=>0,'key1'=>9223372036854775807];$key='before';$i=0;$total=0;for($i=0;$i<4;$i+=1){$key='key'.str($i%2);$m[$key]+=1;$total+=$m[$key];}",
        "$m=['key0'=>1];$i=0;$total=0;for($i=0;$i<4;$i+=1){$key='key'.str($i);$m[$key]+=1;$total+=$m[$key];}",
        "$m=['key0'=>1];$i=0;$total=0;for($i=0;$i<4;$i+=1){$key='key'.str($i%1);$m[$key]/=1-$i;$total+=$m[$key];}",
        "function run(){$m=['key0'=>0,'key1'=>1];$total=0;for($i=0;$i<4;$i+=1){$key='key'.alias($i%2);$m[$key]+=1;$total+=$m[$key];}return $total;}$seen=run();",
    ] {
        let mut options = vec![RuntimeOptions::default()];
        options.extend((0..65).map(|limit| RuntimeOptions {
            instruction_limit: Some(limit),
            ..Default::default()
        }));
        options.extend((0..6).map(|limit| RuntimeOptions {
            max_scopes: Some(limit),
            ..Default::default()
        }));
        options.extend((0..5).map(|limit| RuntimeOptions {
            recursion_limit: limit,
            ..Default::default()
        }));
        let exact = std::mem::size_of::<Value>();
        options.extend(
            [0, exact - 1, exact, exact + 1, 1024]
                .into_iter()
                .map(|limit| RuntimeOptions {
                    max_value_bytes: Some(limit),
                    ..Default::default()
                }),
        );
        for options in options {
            let quota = options.max_value_bytes.is_some();
            let (mut fast, mut reference) = pair(options);
            let _ = test_support::compare_with_recovery(
                &mut fast,
                &mut reference,
                source,
                "$recovered=1;",
            );
            if quota {
                assert_eq!(fast.dictionary_loops_executed, 0);
            }
        }
    }
}

#[test]
fn unsupported_calls_types_and_bodies_keep_normal_evaluation() {
    for tail in [
        "$m=['key0'=>1.5];$total=0;for($i=0;$i<2;$i+=1){$key='key'.str($i%1);$m[$key]+=1;$total+=$m[$key];}",
        "$m=['key0'=>[1]];$total=0;for($i=0;$i<2;$i+=1){$key='key'.str($i%1);$m[$key]+=1;$total+=$m[$key];}",
        "$m=['key0'=>1];$total=0;for($i=0;$i<2;$i+=1){$key='key'.custom($i);$m[$key]+=1;$total+=$m[$key];}",
        "function user($x){echo 'user';return '0';}$m=['key0'=>1];$total=0;for($i=0;$i<2;$i+=1){$key='key'.user($i);$m[$key]+=1;$total+=$m[$key];}",
        "$m=['key0'=>1];$total=0;for($i=0;$i<2;$i+=1){$key='key'.str($i%1);if($i===1){break;}$m[$key]+=1;}",
        "$m=['key0'=>1];$key=3;$total=0;for($i=0;$i<2;$i+=1){$key='key'.str($i%1);$m[$key]+=1;}",
    ] {
        let (mut fast, mut reference) = pair(RuntimeOptions::default());
        for runtime in [&mut fast, &mut reference] {
            runtime
                .register(
                    "custom",
                    NativeFunction::new(
                        NativeSignature::new(vec![NativeType::Int], NativeType::String),
                        |context, _| {
                            context.output.write_all(b"native")?;
                            Ok(Value::String("0".into()))
                        },
                    ),
                )
                .unwrap();
        }
        let _ =
            test_support::compare_with_recovery(&mut fast, &mut reference, tail, "$recovered=1;");
        assert_eq!(fast.dictionary_loops_executed, 0, "{tail}");
    }
}

#[test]
fn bounded_planning_keeps_exact_and_over_limit_fallbacks() {
    for width in [4096, 4097] {
        let (mut fast, mut reference) = pair(RuntimeOptions::default());
        for runtime in [&mut fast, &mut reference] {
            runtime.set_global("m", map(width, "key")).unwrap();
        }
        test_support::compare_source(&mut fast, &mut reference, &source(width, 2, "key")).unwrap();
        assert_eq!(fast.dictionary_loops_executed, usize::from(width == 4096));
    }
    for groups in [32, 33] {
        let (mut fast, mut reference) = pair(RuntimeOptions::default());
        let value = format!(
            "{}'key'.str($i%1){}",
            "(".repeat(groups),
            ")".repeat(groups)
        );
        let source = format!(
            "$m=['key0'=>0];$total=0;for($i=0;$i<2;$i+=1){{$key={value};$m[$key]+=1;$total+=$m[$key];}}"
        );
        test_support::compare_source(&mut fast, &mut reference, &source).unwrap();
        assert_eq!(fast.dictionary_loops_executed, usize::from(groups == 32));
    }
    for assignments in [32, 33] {
        let (mut fast, mut reference) = pair(RuntimeOptions::default());
        let extras = "$n+=0;".repeat(assignments - 3);
        let source = format!(
            "$m=['key0'=>0];$n=0;$total=0;for($i=0;$i<2;$i+=1){{$key='key'.str($i%1);$m[$key]+=1;$total+=$m[$key];{extras}}}"
        );
        test_support::compare_source(&mut fast, &mut reference, &source).unwrap();
        assert_eq!(
            fast.dictionary_loops_executed,
            usize::from(assignments == 32)
        );
    }
}

#[test]
fn concurrent_cancellation_publishes_progress_and_unwinds_string_scopes() {
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    let flag = Arc::new(AtomicBool::new(false));
    let mut runtime = pair(RuntimeOptions {
        interrupt_flag: Some(flag.clone()),
        ..Default::default()
    })
    .0;
    let other = flag.clone();
    let worker = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(50));
        other.store(true, Ordering::Relaxed);
    });
    let result=runtime.execute_source("$m=['key0'=>0,'key1'=>0];$i=0;$total=0;for($i=0;$i>=0;$i+=1){$key='key'.str($i%2);$m[$key]+=1;$total+=1;}",&mut Vec::new());
    worker.join().unwrap();
    assert!(result.unwrap_err().message.contains("interrupted"));
    assert_eq!(runtime.dictionary_loops_executed, 1);
    let Some(Value::Int(total)) = runtime.get_global("total") else {
        panic!()
    };
    assert_eq!(runtime.get_global("i"), Some(&Value::Int(*total)));
    let Some(Value::Map(entries)) = runtime.get_global("m") else {
        panic!()
    };
    let count = entries
        .iter()
        .map(|(_, v)| {
            let Value::Int(i) = v else { panic!() };
            *i
        })
        .sum::<i64>();
    assert!(count == *total || count == *total + 1);
    assert!(runtime.get_global("key").is_none());
    assert_eq!(runtime.environments.live, 1);
    assert_eq!(runtime.environments.cursor.current, 0);
    assert!(runtime.execution.stack.is_empty());
    flag.store(false, Ordering::Relaxed);
    runtime
        .execute_source("$recovered=1;", &mut Vec::new())
        .unwrap();
}
