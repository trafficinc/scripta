use super::*;
use crate::{MapKey, RuntimeOptions, test_support};

fn pair(options: RuntimeOptions) -> (Runtime, Runtime) {
    let (fast, mut reference) = test_support::runtimes(options);
    reference.disable_variable_key_writes = true;
    (fast, reference)
}

#[test]
fn variable_write_types_grouping_compounds_and_retained_snapshots_match() {
    let (mut fast, mut reference) = pair(RuntimeOptions::default());
    test_support::compare_source(
        &mut fast,
        &mut reference,
        r#"
        $row=['rank'=>7,1=>11,'1'=>22,'世界'=>[3]];$snapshot=$row;
        $key='rank';$row[$key]=9;$key='1';$row[(($key))]+=2;
        $key=1;$row[$key]*=2;$key='世界';$result=($row[$key]=[4]);$result[0]=5;
        $key='new';$row[$key]=null;
        $items=[1,2];$copy=$items;$key=0;$items[$key]=3;$key=2;$items[$key]=4;
        $key=-1;$items[$key]+=2;
        $text=['s'=>'a'];$key='s';$text[$key].='b';
        $math=[0=>12];$key=0;$math[$key]-=2;$math[$key]/=2;
    "#,
    )
    .unwrap();
    let Value::Map(row) = fast.get_global("row").unwrap() else {
        panic!()
    };
    assert_eq!(row[0].1, Value::Int(9));
    assert_eq!(row[1].1, Value::Int(22));
    assert_eq!(row[2].1, Value::Int(24));
    assert_eq!(row[3].1, Value::list(vec![Value::Int(4)]));
    assert_eq!(
        fast.get_global("items"),
        Some(&Value::list(vec![
            Value::Int(3),
            Value::Int(2),
            Value::Int(6)
        ]))
    );
    assert!(fast.variable_key_writes_executed >= 10);
    assert_eq!(reference.variable_key_writes_executed, 0);
}

#[test]
fn rhs_key_and_root_rebinding_preserves_snapshots_old_values_and_current_list_length() {
    for (body, expected) in [
        (
            "$row=['rank'=>7,'other'=>20];$key='rank';$change=function(){$key='other';return 2;};$seen=($row[$key]+=$change());return [$row,$key,$seen];",
            Value::list(vec![
                Value::map(vec![
                    (MapKey::String("rank".into()), Value::Int(9)),
                    (MapKey::String("other".into()), Value::Int(20)),
                ]),
                Value::String("other".into()),
                Value::Int(9),
            ]),
        ),
        (
            "$row=['rank'=>7];$key='rank';$change=function(){$key=false;$row=['other'=>20];return 2;};$row[$key]+=$change();return $row;",
            Value::map(vec![
                (MapKey::String("other".into()), Value::Int(20)),
                (MapKey::String("rank".into()), Value::Int(9)),
            ]),
        ),
        (
            "$row=['rank'=>7];$key='rank';$change=function(){$key=0;$row=[0,1];return 9;};try{$row[$key]=$change();}catch(TypeError $e){}return $row;",
            Value::list(vec![Value::Int(0), Value::Int(1)]),
        ),
        (
            "$items=[1,2];$key=-1;$change=function(){$items[]=7;$key=0;return 1;};$items[$key]+=$change();return $items;",
            Value::list(vec![Value::Int(1), Value::Int(2), Value::Int(3)]),
        ),
        (
            "$items=[7];$key=1;$change=function(){$items[]=8;$key=-1;return 9;};$items[$key]=$change();return $items;",
            Value::list(vec![Value::Int(7), Value::Int(9)]),
        ),
    ] {
        let (mut fast, mut reference) = pair(RuntimeOptions::default());
        test_support::compare_source(
            &mut fast,
            &mut reference,
            &format!("function run(){{{body}}}$seen=run();"),
        )
        .unwrap();
        assert_eq!(fast.get_global("seen"), Some(&expected));
        assert!(fast.variable_key_writes_executed > 0);
    }
    let (mut fast, mut reference) = pair(RuntimeOptions::default());
    test_support::compare_source(&mut fast,&mut reference,"function make(){$row=['rank'=>7];$key='rank';return function(){$row[$key]+=1;return $row;};}$f=make();$a=$f();$b=$f();").unwrap();
    assert_eq!(
        fast.get_global("a"),
        Some(&Value::map(vec![(
            MapKey::String("rank".into()),
            Value::Int(8)
        )]))
    );
    assert_eq!(
        fast.get_global("b"),
        Some(&Value::map(vec![(
            MapKey::String("rank".into()),
            Value::Int(9)
        )]))
    );
}

#[test]
fn variable_write_failure_order_spans_frames_and_fallback_effects_match() {
    for source in [
        "$side=0;$missing[$unknown]=($side=1);",
        "$side=0;($missing)[(($unknown))]=($side=1);",
        "$side=0;$row=['rank'=>7];$row[(($unknown))]=($side=1);",
        "$side=0;$row=7;$key='rank';$row[$key]=($side=1);",
        "$side=0;$row=[0];$key=2;$row[$key]+=($side=1);",
        "$side=0;$row=['x'=>7];$key='rank';$row[$key]+=($side=1);",
        "$side=0;$row=['rank'=>7];$key=false;$row[$key]=($side=1);",
        "$side=0;$row=['rank'=>7];$key=false;$row[$key]+=($side=1);",
        "$side=0;$row=['rank'=>7];$key=[1];$row[$key]=($side=1);",
        "$row=['rank'=>7];$key='rank';$seen=42;$seen=($row[$key]=1/0);",
        "$row=['rank'=>7];function fail($row,$key){$row[$key]/=0;}fail($row,'rank');",
    ] {
        let (mut fast, mut reference) = pair(RuntimeOptions::default());
        assert!(
            test_support::compare_with_recovery(&mut fast, &mut reference, source, "$recovered=1;")
                .is_err(),
            "{source}"
        );
    }
    for source in [
        "$row=['rank'=>7];$key='wrong';$row[($key='rank')]=9;",
        "$row=['rank'=>7];function key(){echo 'k';return 'rank';}$row[key()]=9;",
        "$row=[['rank'=>7]];$key='rank';$row[0][$key]=9;",
        "$row=[1];$row[]=2;",
        "class C{$row=['rank'=>7];}$c=new C();$key='rank';$c->row[$key]=9;",
        "class C{function f(){$key='rank';$this[$key]=1;}}$c=new C();$c->f();",
    ] {
        let (mut fast, mut reference) = pair(RuntimeOptions::default());
        let _ =
            test_support::compare_with_recovery(&mut fast, &mut reference, source, "$recovered=1;");
        assert_eq!(fast.variable_key_writes_executed, 0, "{source}");
    }
}

#[test]
fn current_root_positions_are_verified_after_rhs_reordering_and_key_rebinding() {
    let (mut fast, mut reference) = pair(RuntimeOptions::default());
    for runtime in [&mut fast, &mut reference] {
        runtime
            .set_global(
                "row",
                Value::map(
                    (0..96)
                        .map(|i| (MapKey::String(format!("key{i}").into()), Value::Int(i)))
                        .collect(),
                ),
            )
            .unwrap();
        runtime
            .set_global(
                "replacement",
                Value::map(
                    (0..96)
                        .rev()
                        .map(|i| (MapKey::String(format!("key{i}").into()), Value::Int(i * 10)))
                        .collect(),
                ),
            )
            .unwrap();
    }
    test_support::compare_source(&mut fast,&mut reference,"function run($row,$replacement){$key='key90';$warm=$row[$key];$change=function(){$row=$replacement;$key='key0';return 1;};$row[$key]+=$change();return $row['key90'];}$seen=run($row,$replacement);").unwrap();
    assert_eq!(fast.get_global("seen"), Some(&Value::Int(91)));
    assert_eq!(fast.variable_key_writes_executed, 1);
}

#[test]
fn variable_write_limits_depth_and_unchanged_failed_destinations_match() {
    let source = "$row=['rank'=>7];$key='rank';$f=function(){$row[$key]+=1;return $row;};$a=$f();$seen=($row[$key]=$a[$key]);";
    for limit in 0..50 {
        let (mut fast, mut reference) = pair(RuntimeOptions {
            instruction_limit: Some(limit),
            ..Default::default()
        });
        let _ =
            test_support::compare_with_recovery(&mut fast, &mut reference, source, "$recovered=1;");
    }
    for limit in 1..6 {
        let (mut fast, mut reference) = pair(RuntimeOptions {
            max_scopes: Some(limit),
            ..Default::default()
        });
        let _ =
            test_support::compare_with_recovery(&mut fast, &mut reference, source, "$recovered=1;");
    }
    let exact = 2 * size_of::<Value>() + MapKey::LOGICAL_BYTES + 4;
    for limit in [
        size_of::<Value>() - 1,
        size_of::<Value>(),
        exact - 1,
        exact,
        exact + 1,
        exact + 32,
    ] {
        let (mut fast, mut reference) = pair(RuntimeOptions {
            max_value_bytes: Some(limit),
            ..Default::default()
        });
        let _ = test_support::compare_with_recovery(
            &mut fast,
            &mut reference,
            "$row=['rank'=>7];$key='rank';$row[$key]=9;$key='new';$row[$key]=1;",
            "$recovered=1;",
        );
        assert_eq!(fast.variable_key_writes_executed, 0);
    }
    for depth in [127, 128] {
        let mut value = Value::Int(7);
        for _ in 0..depth {
            value = Value::list(vec![value]);
        }
        let (mut fast, mut reference) = pair(RuntimeOptions::default());
        for runtime in [&mut fast, &mut reference] {
            runtime.set_global("deep", value.clone()).unwrap();
            runtime.set_global("row", Value::map(vec![])).unwrap();
        }
        let outcome = test_support::compare_with_recovery(
            &mut fast,
            &mut reference,
            "$key='value';$row[$key]=$deep;",
            "$recovered=1;",
        );
        assert_eq!(outcome.is_ok(), depth == 127);
    }
}

#[test]
fn variable_key_rebinding_binding_promotion_and_new_byte_limits_do_not_repeat_rhs() {
    use crate::{NativeFunction, NativeSignature, NativeType};
    use std::{cell::Cell, rc::Rc};
    for limit in [None, Some(91), Some(92), Some(93)] {
        let (mut fast, mut reference) = pair(RuntimeOptions::default());
        let mut counts = Vec::new();
        for runtime in [&mut fast, &mut reference] {
            let count = Rc::new(Cell::new(0));
            counts.push(count.clone());
            runtime
                .register(
                    "Host::promote",
                    NativeFunction::reentrant(
                        NativeSignature::new(vec![], NativeType::Int),
                        move |context, _| {
                            count.set(count.get() + 1);
                            let scope = context
                                .runtime
                                .environments
                                .resolve_variable("row")
                                .unwrap()
                                .0;
                            for index in 0..12 {
                                context
                                    .runtime
                                    .environments
                                    .scope_mut(scope)
                                    .variables
                                    .insert(format!("extra{index}"), Value::Int(index));
                            }
                            context
                                .runtime
                                .environments
                                .scope_mut(scope)
                                .variables
                                .insert("key".into(), Value::String("other".into()));
                            context.runtime.options.max_value_bytes = limit;
                            Ok(Value::Int(9))
                        },
                    ),
                )
                .unwrap();
        }
        let source = "function run(){$row=['rank'=>7];$key='rank';$row[$key]=Host::promote();return $row;}$seen=run();";
        let result =
            test_support::compare_with_recovery(&mut fast, &mut reference, source, "$recovered=1;");
        let exact = 2 * size_of::<Value>() + MapKey::LOGICAL_BYTES + 4;
        assert_eq!(result.is_ok(), limit.is_none_or(|n| n >= exact));
        assert_eq!(counts[0].get(), 1);
        assert_eq!(counts[1].get(), 1);
    }
}

#[test]
fn variable_writes_keep_native_payload_owners_overflow_cancellation_and_cleanup() {
    use crate::{NativeFunction, NativeObject, NativeSignature, NativeType};
    use std::{
        cell::{Cell, RefCell},
        rc::{Rc, Weak},
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
    };
    #[derive(Debug)]
    struct Probe {
        owner: Weak<Probe>,
        events: Rc<RefCell<Vec<usize>>>,
        drops: Rc<Cell<usize>>,
        bytes: Cell<usize>,
        interrupt: Arc<AtomicBool>,
        trip: bool,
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
            if self.trip {
                self.interrupt.store(true, Ordering::Relaxed);
            }
            self.bytes.get()
        }
    }
    impl Drop for Probe {
        fn drop(&mut self) {
            self.drops.set(self.drops.get() + 1);
        }
    }
    for (source, overflow, trip) in [
        (
            "$row=['keep'=>$handle];$snapshot=$row;$seen=($row[$key]=$handle);",
            false,
            false,
        ),
        ("$row=['rank'=>7];$row[$key]=Host::huge();", true, false),
        ("$row=['rank'=>7];$row[$key]=$handle;$after=1;", false, true),
    ] {
        let mut observations = Vec::new();
        for general in [false, true] {
            let events = Rc::new(RefCell::new(Vec::new()));
            let drops = Rc::new(Cell::new(0));
            let flag = Arc::new(AtomicBool::new(false));
            let probe = Rc::new_cyclic(|owner| Probe {
                owner: owner.clone(),
                events: events.clone(),
                drops: drops.clone(),
                bytes: Cell::new(0),
                interrupt: flag.clone(),
                trip: false,
            });
            // The trip object is created separately so host setup cannot cancel.
            let handle = if trip {
                Rc::new_cyclic(|owner| Probe {
                    owner: owner.clone(),
                    events: events.clone(),
                    drops: drops.clone(),
                    bytes: Cell::new(0),
                    interrupt: flag.clone(),
                    trip,
                })
            } else {
                probe.clone()
            };
            let mut runtime = Runtime::with_options(RuntimeOptions {
                interrupt_flag: Some(flag.clone()),
                ..Default::default()
            });
            runtime.disable_variable_key_writes = general;
            runtime
                .set_global("handle", Value::NativeObject(handle.clone()))
                .unwrap();
            flag.store(false, Ordering::Relaxed);
            let held = handle.clone();
            runtime
                .register(
                    "Host::huge",
                    NativeFunction::new(
                        NativeSignature::new(vec![], NativeType::Any),
                        move |_, _| {
                            held.bytes.set(usize::MAX);
                            Ok(Value::NativeObject(held.clone()))
                        },
                    ),
                )
                .unwrap();
            events.borrow_mut().clear();
            let mut output = Vec::new();
            let result = runtime.execute_source(&format!("$key='rank';{source}"), &mut output);
            assert_eq!(result.is_err(), overflow || trip);
            if overflow {
                assert_eq!(
                    runtime.get_global("row"),
                    Some(&Value::map(vec![(
                        MapKey::String("rank".into()),
                        Value::Int(7)
                    )]))
                );
            }
            if trip {
                let Value::Map(row) = runtime.get_global("row").unwrap() else {
                    panic!()
                };
                assert!(matches!(row[0].1, Value::NativeObject(_)));
                assert!(runtime.get_global("after").is_none());
            }
            observations.push((
                result,
                output,
                events.borrow().clone(),
                handle.owner.strong_count(),
                runtime.execution.steps,
            ));
            drop(runtime);
            drop(handle);
            drop(probe);
            assert_eq!(drops.get(), if trip { 2 } else { 1 });
        }
        assert_eq!(observations[0], observations[1], "{source}");
    }
}
