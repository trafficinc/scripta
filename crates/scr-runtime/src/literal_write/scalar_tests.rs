use super::*;
use crate::{MapKey, RuntimeOptions, test_support};

fn pair(options: RuntimeOptions) -> (Runtime, Runtime) {
    let (fast, mut reference) = test_support::runtimes(options);
    reference.disable_scalar_map_updates = true;
    (fast, reference)
}

#[test]
fn scalar_map_addition_typed_keys_grouping_retained_values_and_cow_match() {
    let (mut fast, mut reference) = pair(RuntimeOptions::default());
    test_support::compare_source(
        &mut fast,
        &mut reference,
        r#"
        $row=[1=>10,'1'=>20,'世界🦀'=>30];$snapshot=$row;
        $key=1;$a=($row[$key]+=2);$key='1';$b=($row[(($key))]+=((3)));
        $key='世界🦀';$row[$key]+=4;$row[$key]+=0;
        function make(){ $row=['rank'=>7];$key='rank';return function(){return ($row[$key]+=1);}; }
        $f=make();$c=$f();$d=$f();
    "#,
    )
    .unwrap();
    assert_eq!(
        fast.get_global("row"),
        Some(&Value::map(vec![
            (MapKey::Int(1), Value::Int(12)),
            (MapKey::String("1".into()), Value::Int(23)),
            (MapKey::String("世界🦀".into()), Value::Int(34)),
        ]))
    );
    assert_eq!(
        fast.get_global("snapshot"),
        Some(&Value::map(vec![
            (MapKey::Int(1), Value::Int(10)),
            (MapKey::String("1".into()), Value::Int(20)),
            (MapKey::String("世界🦀".into()), Value::Int(30)),
        ]))
    );
    assert_eq!(fast.get_global("a"), Some(&Value::Int(12)));
    assert_eq!(fast.get_global("b"), Some(&Value::Int(23)));
    assert_eq!(fast.get_global("c"), Some(&Value::Int(8)));
    assert_eq!(fast.get_global("d"), Some(&Value::Int(9)));
    assert_eq!(fast.scalar_map_updates_executed, 6);
    assert_eq!(reference.scalar_map_updates_executed, 0);
}

#[test]
fn scalar_map_addition_large_stale_hints_and_hashed_bindings_match() {
    for width in [64, 256, 2560] {
        let (mut fast, mut reference) = pair(RuntimeOptions::default());
        for runtime in [&mut fast, &mut reference] {
            runtime
                .set_global(
                    "row",
                    Value::map(
                        (0..width)
                            .map(|i| (MapKey::String(format!("key{i}").into()), Value::Int(i)))
                            .collect(),
                    ),
                )
                .unwrap();
        }
        test_support::compare_source(&mut fast, &mut reference, "$key='key1';$row[$key]+=1;")
            .unwrap();
        // Simulate host replacement without invalidating a warm map hint.
        for runtime in [&mut fast, &mut reference] {
            let mut entries: Vec<_> = (0..width)
                .map(|i| {
                    (
                        MapKey::String(format!("key{i}").into()),
                        Value::Int(100 + i),
                    )
                })
                .collect();
            entries.rotate_left(7);
            runtime
                .environments
                .scope_mut(0)
                .variables
                .insert("row".into(), Value::map(entries));
            runtime.environments.force_hash_bindings();
        }
        test_support::compare_source(
            &mut fast,
            &mut reference,
            "$copy=$row;$seen=($row[$key]+=2);$key='key2';$row[$key]+=1;",
        )
        .unwrap();
        assert_eq!(fast.get_global("seen"), Some(&Value::Int(103)));
        assert_eq!(fast.scalar_map_updates_executed, 3);
    }
}

#[test]
fn scalar_map_addition_fallbacks_effects_and_failed_destinations_match() {
    for source in [
        "$row=['rank'=>9223372036854775807];$copy=$row;$seen=($row[$key]+=1);",
        "$row=['rank'=>7];$key='missing';$seen=($row[$key]+=1);",
        "$row=['rank'=>7];$key=false;$seen=($row[$key]+=1);",
        "$row=['rank'=>1.5];$seen=($row[$key]+=1);",
        "$row=['rank'=>[1]];$seen=($row[$key]+=1);",
        "$row=[7];$key=0;$seen=($row[$key]+=1);",
        "$row=['rank'=>7];$seen=($row[$key]+=($side+=1));",
        "$row=['rank'=>7];$seen=($row[$key]+=1+1);",
        "$row=['rank'=>7];$row[$key]*=2;",
        "$row=['rank'=>7];$row[$key]+=-1;",
        "$row=['rank'=>7];$seen=($row[$missing]+=1);",
        "$seen=($missing[$key]+=1);",
        "function run(){$row=['rank'=>7,'other'=>20];$key='rank';$change=function(){$key='other';$row=['other'=>30];return 2;};$seen=($row[$key]+=$change());return [$row,$seen];}$result=run();",
    ] {
        let (mut fast, mut reference) = pair(RuntimeOptions::default());
        test_support::compare_source(&mut fast, &mut reference, "$seen=42;$side=0;$key='rank';")
            .unwrap();
        let result =
            test_support::compare_with_recovery(&mut fast, &mut reference, source, "$recovered=1;");
        if result.is_err() {
            assert_eq!(fast.get_global("seen"), Some(&Value::Int(42)));
        }
        if source.contains("$side+=1") {
            assert_eq!(fast.get_global("side"), Some(&Value::Int(1)));
        }
        if source.contains("9223372036854775807") {
            assert_eq!(fast.get_global("row"), fast.get_global("copy"));
            assert_eq!(fast.scalar_map_updates_executed, 1);
        } else {
            assert_eq!(fast.scalar_map_updates_executed, 0);
        }
    }
}

#[test]
fn scalar_map_addition_limits_checkpoints_and_recovery_match() {
    use std::sync::{Arc, atomic::AtomicBool};
    let mut options = Vec::new();
    for n in 0..30 {
        options.push(RuntimeOptions {
            instruction_limit: Some(n),
            ..Default::default()
        });
    }
    for n in 0..5 {
        options.push(RuntimeOptions {
            max_scopes: Some(n),
            ..Default::default()
        });
        options.push(RuntimeOptions {
            recursion_limit: n,
            ..Default::default()
        });
    }
    let exact = 2 * size_of::<Value>() + MapKey::LOGICAL_BYTES + 4;
    for limit in [exact - 1, exact, exact + 1] {
        let (mut fast, mut reference) = pair(RuntimeOptions {
            max_value_bytes: Some(limit),
            ..Default::default()
        });
        let result = test_support::compare_source(
            &mut fast,
            &mut reference,
            "$row=['rank'=>7];$key='rank';$seen=($row[$key]+=1);",
        );
        assert_eq!(result.is_ok(), limit >= exact);
        assert_eq!(fast.scalar_map_updates_executed, 0);
    }
    for n in [0, exact - 1, exact, exact + 1] {
        options.push(RuntimeOptions {
            max_value_bytes: Some(n),
            ..Default::default()
        });
    }
    options.push(RuntimeOptions {
        interrupt_flag: Some(Arc::new(AtomicBool::new(true))),
        ..Default::default()
    });
    for options in options {
        let quota = options.max_value_bytes.is_some();
        let (mut fast, mut reference) = pair(options);
        let _ = test_support::compare_with_recovery(
            &mut fast,
            &mut reference,
            "function run(){$row=['rank'=>7];$key='rank';$seen=($row[$key]+=1);return [$row,$seen];}$result=run();",
            "$recovered=1;",
        );
        if quota {
            assert_eq!(fast.scalar_map_updates_executed, 0);
        }
    }
}

#[test]
fn scalar_map_addition_effectful_quota_activation_stays_on_ordinary_path() {
    use crate::{NativeFunction, NativeSignature, NativeType};
    for limit in [None, Some(0), Some(1024)] {
        let (mut fast, mut reference) = pair(RuntimeOptions::default());
        for runtime in [&mut fast, &mut reference] {
            runtime
                .register(
                    "Host::change",
                    NativeFunction::reentrant(
                        NativeSignature::new(vec![], NativeType::Int),
                        move |context, _| {
                            context
                                .runtime
                                .set_global("key", Value::String("other".into()))
                                .unwrap();
                            context.runtime.options.max_value_bytes = limit;
                            Ok(Value::Int(2))
                        },
                    ),
                )
                .unwrap();
        }
        let _ = test_support::compare_with_recovery(
            &mut fast,
            &mut reference,
            "$row=['rank'=>7,'other'=>20];$key='rank';$seen=42;$seen=($row[$key]+=Host::change());",
            "$recovered=1;",
        );
        assert_eq!(fast.scalar_map_updates_executed, 0);
    }
}

#[test]
fn scalar_map_addition_keeps_native_owners_hooks_and_cleanup() {
    use crate::NativeObject;
    use std::{
        cell::{Cell, RefCell},
        rc::{Rc, Weak},
    };
    #[derive(Debug)]
    struct Probe {
        owner: Weak<Probe>,
        events: Rc<RefCell<Vec<usize>>>,
        drops: Rc<Cell<usize>>,
    }
    impl NativeObject for Probe {
        fn type_name(&self) -> &str {
            "Probe"
        }
        fn get_property(&self, _: &str) -> std::result::Result<Value, String> {
            Err("no property".into())
        }
        fn payload_bytes(&self) -> usize {
            self.events.borrow_mut().push(self.owner.strong_count());
            1
        }
    }
    impl Drop for Probe {
        fn drop(&mut self) {
            self.drops.set(self.drops.get() + 1);
        }
    }
    let mut observations = Vec::new();
    for general in [false, true] {
        let events = Rc::new(RefCell::new(Vec::new()));
        let drops = Rc::new(Cell::new(0));
        let handle = Rc::new_cyclic(|owner| Probe {
            owner: owner.clone(),
            events: events.clone(),
            drops: drops.clone(),
        });
        let mut runtime = Runtime::new();
        runtime.disable_scalar_map_updates = general;
        runtime
            .set_global(
                "row",
                Value::map(vec![
                    (MapKey::String("rank".into()), Value::Int(7)),
                    (
                        MapKey::String("keep".into()),
                        Value::NativeObject(handle.clone()),
                    ),
                ]),
            )
            .unwrap();
        events.borrow_mut().clear();
        let mut output = Vec::new();
        let result =
            runtime.execute_source("$copy=$row;$key='rank';$seen=($row[$key]+=1);", &mut output);
        assert!(result.is_ok());
        let Value::Map(copy) = runtime.get_global("copy").unwrap() else {
            panic!()
        };
        assert_eq!(copy[0].1, Value::Int(7));
        let Value::Map(row) = runtime.get_global("row").unwrap() else {
            panic!()
        };
        assert_eq!(row[0].1, Value::Int(8));
        observations.push((
            result,
            output,
            events.borrow().clone(),
            handle.owner.strong_count(),
            runtime.execution.steps,
        ));
        assert_eq!(runtime.scalar_map_updates_executed, usize::from(!general));
        drop(runtime);
        assert_eq!(handle.owner.strong_count(), 1);
        drop(handle);
        assert_eq!(drops.get(), 1);
    }
    assert_eq!(observations[0], observations[1]);
}
