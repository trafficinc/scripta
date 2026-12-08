//! Diagnostic only: alternate two batches over one prepared Runtime/session.
use super::*;
use serde_json::{Value as Json, json};
use std::{hint::black_box, io::Write, time::Instant};

struct Output(Rc<RefCell<Vec<u8>>>);
impl Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) fn measure(mode: &str, name: &str, smoke: bool) -> Json {
    let fixtures: Json = serde_json::from_str(include_str!("control-fixtures.json")).unwrap();
    let fixture = &fixtures[name];
    let source = fixture["source"].as_str().expect("unknown fixture");
    assert_eq!(
        fixture["yields"], 0,
        "paired diagnostic accepts synchronous cases only"
    );
    let expected = fixture["expected"].as_i64().unwrap();
    let iterations = if smoke {
        1
    } else {
        fixture["iterations"].as_u64().unwrap() as usize
    };
    let b_fiber = mode != "paired_aa";
    let first_b = mode == "paired_reverse";
    assert!(matches!(mode, "paired" | "paired_reverse" | "paired_aa"));
    let (mut owner, shared, root) = setup(
        source,
        RuntimeOptions {
            max_output_bytes: (name == "output_hints").then_some(1_000_000),
            ..Default::default()
        },
        2,
        true,
    );
    let session = select::persistent::Session::new(&owner, root);
    owner
        .register(
            "Probe::hintEmit",
            NativeFunction::new(
                NativeSignature::new(vec![], NativeType::Int),
                |context, _| {
                    assert_eq!(
                        context.output.generated_bytes().unwrap()
                            + context.output.remaining_bytes().unwrap(),
                        1_000_000
                    );
                    context
                        .output
                        .write_all(b"x")
                        .map_err(|e| NativeError::new("OutputError", e.to_string()))?;
                    Ok(Value::Int(1))
                },
            ),
        )
        .unwrap();
    session.prepare(&owner, &owner.get_callable("task").unwrap());
    let selected = Rc::new(Cell::new(false));
    let choice = selected.clone();
    let weak = Rc::downgrade(&session);
    owner
        .register(
            "Probe::handoff",
            NativeFunction::reentrant(
                NativeSignature::new(vec![NativeType::Callable, NativeType::Any], NativeType::Any),
                move |context, args| {
                    if !choice.get() {
                        return context.invoke(args[0].clone(), &args[1..]);
                    }
                    let session = weak.upgrade().unwrap();
                    let ticket = session.create(context, args[0].clone()).unwrap();
                    let result = match session.start(context, ticket, &args[1..])? {
                        lifecycle::Event::Returned(result) => result,
                        lifecycle::Event::Suspended(_) => {
                            panic!("synchronous paired case suspended")
                        }
                    };
                    session.release(context, ticket).unwrap();
                    result
                },
            ),
        )
        .unwrap();
    let entry = owner.get_callable("entry").unwrap();
    let bytes = Rc::new(RefCell::new(Vec::new()));
    let mut output = Output(bytes.clone());
    let warmups = if smoke { 0 } else { 5 };
    let trials = if smoke { 4 } else { 56 };
    let mut pairs = Vec::new();
    for trial in 0..trials {
        let order = if (trial % 2 == 0) ^ first_b {
            [false, true]
        } else {
            [true, false]
        };
        let mut times = [0u128; 2];
        for is_b in order {
            // Mode selection is prepared before the timer; both modes still
            // read the same callback flag and perform complete invocation.
            selected.set(is_b && b_fiber);
            let start = Instant::now();
            for _ in 0..iterations {
                assert_eq!(
                    owner
                        .invoke(black_box(entry.clone()), &[], &mut output)
                        .unwrap(),
                    Value::Int(expected)
                );
            }
            times[usize::from(is_b)] = start.elapsed().as_nanos();
            assert_eq!(shared.admitted_count.get(), 1);
            assert_eq!(shared.state.borrow().running.unwrap().ticket.index, 0);
            assert!(
                shared
                    .state
                    .borrow()
                    .entries
                    .iter()
                    .all(|e| e.cursor.is_none())
            );
            assert_eq!(owner.environments.cursor.active, [0]);
            assert!(owner.execution.stack.is_empty());
        }
        if trial >= warmups {
            pairs.push(json!({"first":if order[0]{"B"}else{"A"},"a_ns":times[0],"b_ns":times[1]}));
        }
    }
    let fiber_tasks = if b_fiber { trials * iterations } else { 0 };
    let borrowed = matches!(name, "startup" | "arithmetic" | "output" | "output_hints");
    assert_eq!(
        session.borrowed.get(),
        if borrowed { fiber_tasks } else { 0 }
    );
    assert_eq!(session.owned.get(), if borrowed { 0 } else { fiber_tasks });
    let transfers = if borrowed { 0 } else { 4 * fiber_tasks };
    assert_eq!(shared.transfers.get(), transfers);
    let emitted = if matches!(name, "output" | "output_hints") {
        1000 * 2 * trials * iterations
    } else {
        0
    };
    assert_eq!(bytes.borrow().len(), emitted);
    assert!(bytes.borrow().iter().all(|b| *b == b'x'));
    assert_eq!(owner.environments.live, 1);
    shared.restore(&mut owner);
    json!({"protocol":"native_paired_v1","mode":mode,"case":name,"source":source,
        "a_kind":"direct","b_kind":if b_fiber{"fiber"}else{"direct"},"initial_first_b":first_b,
        "expected":expected,"iterations":iterations,"warmup_pairs":warmups,"pairs":pairs,
        "fiber_tasks":fiber_tasks,"transfers":transfers,"borrowed":session.borrowed.get(),"owned":session.owned.get(),
        "emitted_bytes":emitted,"runtime_bytes":std::mem::size_of::<Runtime>(),"runtime_alignment":std::mem::align_of::<Runtime>()})
}

pub(super) fn smoke() {
    let fixtures: Json = serde_json::from_str(include_str!("control-fixtures.json")).unwrap();
    for (name, fixture) in fixtures.as_object().unwrap() {
        if fixture["yields"] != 0 {
            continue;
        }
        for mode in ["paired", "paired_reverse", "paired_aa"] {
            let row = measure(mode, name, true);
            assert_eq!(row["pairs"].as_array().unwrap().len(), 4);
            assert_eq!(
                row["pairs"][0]["first"],
                if mode == "paired_reverse" { "B" } else { "A" }
            );
        }
    }
}
