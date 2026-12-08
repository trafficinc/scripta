//! Ordinary-layout benchmark, enabled only in the isolated copied library.
use super::*;
use serde_json::{Value as Json, json};
use std::{hint::black_box, io::Write, time::Instant};

fn fixtures() -> Json {
    serde_json::from_str(include_str!("control-fixtures.json")).unwrap()
}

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

fn case(mode: &str, name: &str, smoke: bool) -> Json {
    let fixtures = fixtures();
    let fixture = &fixtures[name];
    let source = fixture["source"].as_str().expect("unknown fixture");
    let expected = fixture["expected"].as_i64().unwrap();
    let yields = fixture["yields"].as_u64().unwrap() as usize;
    let iterations = if smoke {
        1
    } else {
        fixture["iterations"].as_u64().unwrap() as usize
    };
    let selected = mode == "fiber";
    assert!(selected || mode == "direct");
    let (mut owner, shared, root) = setup(
        source,
        RuntimeOptions {
            max_output_bytes: (name == "output_hints").then_some(1_000_000),
            ..Default::default()
        },
        2,
        selected,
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
    let weak = Rc::downgrade(&session);
    owner
        .register(
            "Probe::handoff",
            NativeFunction::reentrant(
                NativeSignature::new(vec![NativeType::Callable, NativeType::Any], NativeType::Any),
                move |context, args| {
                    if !selected {
                        return context.invoke(args[0].clone(), &args[1..]);
                    }
                    let session = weak.upgrade().unwrap();
                    let ticket = session.create(context, args[0].clone()).unwrap();
                    let mut event = session.start(context, ticket, &args[1..])?;
                    let result = loop {
                        match event {
                            lifecycle::Event::Suspended(value) => {
                                event = session.resume(context, ticket, Resume::Value(value))?
                            }
                            lifecycle::Event::Returned(result) => break result,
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
    let trials = if smoke { 1 } else { 56 };
    let mut observations = Vec::new();
    for trial in 0..trials {
        let start = Instant::now();
        for _ in 0..iterations {
            assert_eq!(
                owner
                    .invoke(black_box(entry.clone()), &[], &mut output)
                    .unwrap(),
                Value::Int(expected)
            );
        }
        let elapsed = start.elapsed().as_nanos();
        if !smoke && trial >= 5 {
            observations.push(elapsed);
        }
    }
    let total = iterations * trials;
    let borrowed = matches!(name, "startup" | "arithmetic" | "output" | "output_hints");
    assert_eq!(
        session.borrowed.get(),
        if selected && borrowed { total } else { 0 }
    );
    assert_eq!(
        session.owned.get(),
        if selected && !borrowed { total } else { 0 }
    );
    let transfers = if selected && !borrowed {
        4 * (yields + 1) * total
    } else {
        0
    };
    assert_eq!(shared.transfers.get(), transfers);
    assert_eq!(shared.admitted_count.get(), 1);
    let emitted = if matches!(name, "output" | "output_hints") {
        1000 * total
    } else {
        0
    };
    assert_eq!(bytes.borrow().len(), emitted);
    assert!(bytes.borrow().iter().all(|b| *b == b'x'));
    assert_eq!(owner.environments.live, 1);
    shared.restore(&mut owner);
    json!({"protocol":"native_world_v1","mode":mode,"case":name,"source":source,
        "expected":expected,"iterations":iterations,"yields_per_task":yields,
        "transfers":transfers,"borrowed":session.borrowed.get(),"owned":session.owned.get(),
        "emitted_bytes":emitted,"runtime_bytes":std::mem::size_of::<Runtime>(),
        "runtime_alignment":std::mem::align_of::<Runtime>(),"observations_ns":observations})
}

fn lifecycle_smoke() {
    let (mut owner, shared, root) = setup("", RuntimeOptions::default(), 4, true);
    let session = select::persistent::Session::new(&owner, root);
    session.bind(&mut owner);
    let source = "function work($n){$read=function(){return $n;};Probe::suspend($n);Probe::collect();return $read();}function plain($n){return $n+1;}$a=Probe::create(work);$b=Probe::create(work);Probe::start($a,[19]);Probe::start($b,[29]);$c=Probe::create(plain);$p=Probe::start($c,[41]);Probe::close($c);Probe::collect();$left=Probe::resume($a,null);Probe::close($b);$stale=false;try{Probe::close($b);}catch(FiberStateError $e){$stale=true;}Probe::close($a);";
    let program = scr_parser::parse(&scr_lexer::lex(source).unwrap()).unwrap();
    session
        .execute(&mut owner, &program, &mut Vec::new())
        .unwrap();
    let completed = |n| Value::list(vec![Value::String("completed".into()), Value::Int(n)]);
    assert_eq!(owner.get_global("p"), Some(&completed(42)));
    assert_eq!(owner.get_global("left"), Some(&completed(19)));
    assert_eq!(owner.get_global("stale"), Some(&Value::Bool(true)));
    assert_eq!(session.borrowed.get(), 1);
    assert_eq!(session.owned.get(), 2);
    assert_eq!(shared.transfers.get(), 16);
    assert_eq!(shared.admitted_count.get(), 1);
    owner.collect_garbage();
    assert_eq!(owner.environments.live, 1);
}

pub(in super::super) fn run(mode: &str, name: &str) -> String {
    if cfg!(test) {
        panic!("ordinary library required");
    }
    if mode == "http_experiment" {
        return super::native_http::measure(name).to_string();
    }
    if mode == "smoke" {
        for name in fixtures().as_object().unwrap().keys() {
            case("direct", name, true);
            case("fiber", name, true);
        }
        lifecycle_smoke();
        return json!({"protocol":"native_world_smoke_v1","fixture_executions":20,
            "runtime_bytes":std::mem::size_of::<Runtime>(),"lifecycle":"passed"})
        .to_string();
    }
    if mode == "paired_smoke" {
        super::native_paired::smoke();
        return json!({"protocol":"native_paired_smoke_v1","configurations":24,"runtime_bytes":std::mem::size_of::<Runtime>()}).to_string();
    }
    if mode == "lifecycle_smoke" {
        select::persistent::native_lifecycle::smoke();
        return json!({"protocol":"native_lifecycle_smoke_v1","phases":16}).to_string();
    }
    if cfg!(debug_assertions) {
        panic!("optimized benchmark required");
    }
    if mode == "lifecycle_profile" {
        return select::persistent::native_lifecycle::measure(name, false).to_string();
    }
    if mode == "cache_profile" {
        return super::native_cache::measure().to_string();
    }
    if matches!(mode, "paired" | "paired_reverse" | "paired_aa") {
        return super::native_paired::measure(mode, name, false).to_string();
    }
    if mode == "setup" {
        let mut observations = Vec::new();
        for trial in 0..56 {
            let mut stacks = Vec::with_capacity(8);
            let start = Instant::now();
            for _ in 0..8 {
                let mut backing = stack();
                ScopedCoroutine::with_stack(&mut backing, |_: &Yielder<(), ()>, ()| ())
                    .scope(|mut c| assert_eq!(c.resume(()).as_return(), Some(())));
                stacks.push(backing);
            }
            let elapsed = start.elapsed().as_nanos();
            if trial >= 5 {
                observations.push(elapsed);
            }
            drop(stacks);
        }
        return json!({"protocol":"native_world_setup_v1","iterations":8,"runtime_bytes":std::mem::size_of::<Runtime>(),"observations_ns":observations}).to_string();
    }
    case(mode, name, false).to_string()
}
