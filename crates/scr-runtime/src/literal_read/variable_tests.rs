use super::*;
use crate::{MapKey, RuntimeOptions, test_support};
use std::{cell::RefCell, mem::size_of, rc::Rc};

fn pair() -> (Runtime, Runtime) {
    let (fast, mut reference) = test_support::runtimes(RuntimeOptions::default());
    reference.disable_variable_key_reads = true;
    (fast, reference)
}

#[test]
fn variable_keys_keep_types_grouped_reads_captures_and_snapshots() {
    let (mut fast, mut reference) = pair();
    test_support::compare_source(
        &mut fast,
        &mut reference,
        r#"
        $row=[1=>11,"1"=>22,"世界"=>[3,4],"rank"=>7];
        $key=1;$a=$row[$key];$key="1";$b=(($row))[(($key))];
        $key="世界";$snapshot=$row[$key];$snapshot[0]=99;
        $list=[5,6];$key=-1;$c=$list[$key];$key=0;$d=$list[$key];
        function make($row,$key){return function(){return $row[$key];};}
        $callback=make($row,"rank");$key="1";$e=$callback();
        $key="rank";$old=$row;$row[$key]=8;$f=$row[$key];$g=$old[$key];
        "#,
    )
    .unwrap();
    for (name, expected) in [
        ("a", 11),
        ("b", 22),
        ("c", 6),
        ("d", 5),
        ("e", 7),
        ("f", 8),
        ("g", 7),
    ] {
        assert_eq!(fast.get_global(name), Some(&Value::Int(expected)));
    }
    test_support::compare_source(
        &mut fast,
        &mut reference,
        "$key='世界';$original=$row[$key];",
    )
    .unwrap();
    assert_eq!(
        fast.get_global("original"),
        Some(&Value::list(vec![Value::Int(3), Value::Int(4)]))
    );
    assert!(fast.variable_key_reads_executed >= 9);
    assert_eq!(reference.variable_key_reads_executed, 0);
}

#[test]
fn variable_read_errors_keep_order_spans_frames_and_failed_destinations() {
    for (row, key, expression) in [
        (
            Value::map(vec![]),
            Value::String("absent".into()),
            "$row[$key]",
        ),
        (Value::map(vec![]), Value::Int(0), "$missing[$unknown]"),
        (
            Value::map(vec![]),
            Value::Int(0),
            "(($missing))[($unknown)]",
        ),
        (Value::map(vec![]), Value::Int(0), "$row[(($unknown))]"),
        (Value::Int(1), Value::Int(0), "$row[$key]"),
        (Value::Int(1), Value::Int(0), "$row[$unknown]"),
        (
            Value::list(vec![Value::Int(1)]),
            Value::String("0".into()),
            "$row[$key]",
        ),
        (
            Value::list(vec![Value::Int(1)]),
            Value::Int(1),
            "$row[$key]",
        ),
        (
            Value::list(vec![Value::Int(1)]),
            Value::Int(-2),
            "$row[$key]",
        ),
        (
            Value::list(vec![Value::Int(1)]),
            Value::Int(i64::MIN),
            "$row[$key]",
        ),
    ] {
        let (mut fast, mut reference) = pair();
        for runtime in [&mut fast, &mut reference] {
            runtime.set_global("row", row.clone()).unwrap();
            runtime.set_global("key", key.clone()).unwrap();
        }
        let source = format!(
            "$seen=42;function read($row,$key){{return {expression};}}$seen=read($row,$key);"
        );
        assert!(
            test_support::compare_with_recovery(
                &mut fast,
                &mut reference,
                &source,
                "$recovered=1;"
            )
            .is_err(),
            "{expression}"
        );
        assert_eq!(fast.get_global("seen"), Some(&Value::Int(42)));
        assert_eq!(reference.variable_key_reads_executed, 0);
    }
}

#[test]
fn effectful_invalid_nested_receiver_keys_and_writes_keep_general_execution() {
    for source in [
        "$row=['rank'=>7];$key=false;try{$seen=$row[$key];}catch(TypeError $e){$seen=9;}",
        "$row=['rank'=>7];$key=[1];$seen=$row[$key];",
        "$row=['rank'=>7];$key=['x'=>1];$seen=$row[$key];",
        "$row=['rank'=>7];function key(){echo 'key';return 'rank';}$seen=$row[key()];",
        "$row=['rank'=>7];$key='wrong';$seen=$row[($key='rank')];",
        "$rows=[['rank'=>7]];$key='rank';$seen=$rows[0][$key];",
        "class C{function read(){ $key='rank';return $this[$key];}}$c=new C();$seen=$c->read();",
        "$row=['rank'=>7];$key='rank';$row[$key]+=1;$row[$key]=9;",
    ] {
        let (mut fast, mut reference) = pair();
        let _ =
            test_support::compare_with_recovery(&mut fast, &mut reference, source, "$recovered=1;");
        assert_eq!(fast.variable_key_reads_executed, 0, "{source}");
    }
}

#[test]
fn variable_keys_revalidate_map_hints_after_reordering_replacement_and_writes() {
    let (mut fast, mut reference) = pair();
    for round in 0..3 {
        let entries: Vec<_> = (0..64)
            .map(|i| {
                (
                    MapKey::String(format!("key{}", (i + round) % 64).into()),
                    Value::Int(i),
                )
            })
            .collect();
        for runtime in [&mut fast, &mut reference] {
            runtime
                .set_global("replacement", Value::map(entries.clone()))
                .unwrap();
        }
        test_support::compare_source(
            &mut fast,
            &mut reference,
            "$row=$replacement;$key='key63';$seen=$row[$key];$row[$key]=99;$updated=$row[$key];",
        )
        .unwrap();
        assert_eq!(
            fast.get_global("seen"),
            Some(&Value::Int((63 - round + 64) % 64))
        );
        assert_eq!(fast.get_global("updated"), Some(&Value::Int(99)));
    }
    assert_eq!(fast.variable_key_reads_executed, 6);
}

#[test]
fn variable_read_limits_and_cancellation_match_general_checkpoints_and_recovery() {
    let source = "$seen=42;function read($row,$key){return $row[$key];}$seen=read($row,$key);";
    let row = Value::map(vec![(MapKey::String("世界".into()), Value::Int(7))]);
    let mut options = Vec::new();
    for limit in 0..25 {
        options.push(RuntimeOptions {
            instruction_limit: Some(limit),
            ..Default::default()
        });
    }
    for limit in 0..6 {
        options.push(RuntimeOptions {
            max_scopes: Some(limit),
            ..Default::default()
        });
    }
    let key_bytes = size_of::<Value>() + "世界".len();
    let row_bytes = row.measure(0, None).unwrap();
    for bytes in [
        0,
        key_bytes - 1,
        key_bytes,
        key_bytes + 1,
        row_bytes - 1,
        row_bytes,
        row_bytes + 1,
    ] {
        options.push(RuntimeOptions {
            max_value_bytes: Some(bytes),
            ..Default::default()
        });
    }
    options.push(RuntimeOptions {
        interrupt_flag: Some(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
            true,
        ))),
        ..Default::default()
    });
    for options in options {
        let quota = options.max_value_bytes.is_some();
        let (mut fast, mut reference) = pair();
        for runtime in [&mut fast, &mut reference] {
            runtime.set_global("row", row.clone()).unwrap();
            runtime
                .set_global("key", Value::String("世界".into()))
                .unwrap();
            runtime.options = options.clone();
        }
        let _ =
            test_support::compare_with_recovery(&mut fast, &mut reference, source, "$recovered=1;");
        if quota {
            assert_eq!(fast.variable_key_reads_executed, 0);
        }
    }
}

#[test]
fn selected_handle_collections_keep_payload_observations_and_release_owners() {
    #[derive(Debug)]
    struct Observed {
        owner: std::rc::Weak<Observed>,
        events: Rc<RefCell<Vec<usize>>>,
    }
    impl crate::NativeObject for Observed {
        fn type_name(&self) -> &str {
            "Observed"
        }
        fn get_property(&self, _: &str) -> std::result::Result<Value, String> {
            Err("none".into())
        }
        fn payload_bytes(&self) -> usize {
            self.events.borrow_mut().push(self.owner.strong_count());
            8
        }
    }
    let (mut fast, mut reference) = pair();
    let mut observers = Vec::new();
    for runtime in [&mut fast, &mut reference] {
        let events = Rc::new(RefCell::new(Vec::new()));
        let object = Rc::new_cyclic(|owner| Observed {
            owner: owner.clone(),
            events: events.clone(),
        });
        runtime
            .set_global(
                "row",
                Value::map(vec![(
                    MapKey::String("rank".into()),
                    Value::map(vec![(MapKey::Int(0), Value::NativeObject(object.clone()))]),
                )]),
            )
            .unwrap();
        events.borrow_mut().clear();
        assert_eq!(Rc::strong_count(&object), 2);
        observers.push((object, events));
    }
    test_support::compare_source(
        &mut fast,
        &mut reference,
        "$key='rank';$seen=$row[$key];$seen=null;$row=null;",
    )
    .unwrap();
    assert_eq!(*observers[0].1.borrow(), *observers[1].1.borrow());
    assert_eq!(*observers[0].1.borrow(), vec![3]);
    for (object, _) in observers {
        assert_eq!(Rc::strong_count(&object), 1);
    }
    assert_eq!(fast.variable_key_reads_executed, 1);
}
