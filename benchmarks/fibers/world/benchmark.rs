use super::super::{Handoff, PeerLease, PreparedPeer};
use super::*;
use std::{hint::black_box, time::Instant};

// The public-invocation control supplies an ordinary host stream. Accounting
// stays in Runtime.invoke; task modes supply their scope-owned output policy.
struct RawTarget<'a>(&'a Shared);
impl io::Write for RawTarget<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.bytes.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

pub(super) struct GroupTiming {
    park: u128,
    resume: u128,
    collect: u128,
}

// Owned coroutines permit a bounded vector of independently parked stacks.
// Their Runtime addresses remain distinct; no borrowed runtime is recovered
// while a coroutine can still retain its exclusive reference.
pub(super) fn group(count: usize, cancel: bool) -> GroupTiming {
    assert!([8, MAX_TASKS].contains(&count));
    let (owner, shared, root) = setup(
        "function work($n){$local=$n;Probe::suspend($local);return $local;}",
        RuntimeOptions::default(),
        count,
        true,
    );
    let work = owner.get_callable("work").unwrap();
    let mut permits = vec![root];
    for _ in 1..count {
        permits.push(shared.admit().unwrap());
    }
    assert!(shared.admit().is_err());
    let mut actors = Vec::with_capacity(count);
    let mut initial = Some(owner);
    for (index, permit) in permits.into_iter().enumerate() {
        // Coroutine closure payloads are capped at 1024 bytes by corosensei.
        // Keep the prepared Runtime at a stable heap address, outside timing.
        let mut runtime = Box::new(if index == 0 {
            initial.take().unwrap()
        } else {
            Runtime::new()
        });
        let callable = work.clone();
        let state = shared.clone();
        let actor = corosensei::Coroutine::with_stack(stack(), move |yielder, _| {
            let result = run(
                &mut runtime,
                &permit,
                callable,
                &[Value::Int(index as i64)],
                Some(yielder),
            );
            // An owned root handle will be dropped on return, so transfer its
            // world even if no peer remains. Borrowed-root tasks can retain it.
            if state.fast_root.get() {
                state.detach(&mut runtime, permit.ticket, false).unwrap();
            }
            result
        });
        actors.push(actor);
    }
    let start = Instant::now();
    for (index, actor) in actors.iter_mut().enumerate() {
        assert_eq!(
            actor.resume(Resume::Value(Value::Null)).as_yield(),
            Some(Value::Int(index as i64))
        );
    }
    let park = start.elapsed().as_nanos();
    let start = Instant::now();
    shared.collect_idle();
    let collect = start.elapsed().as_nanos();
    // Each paused call retains its parameter scope and function-body scope.
    assert_eq!(
        shared.state.borrow().carrier.environments.live,
        2 * count + 1
    );
    let start = Instant::now();
    if cancel {
        for actor in &mut actors {
            actor.force_unwind();
        }
    } else {
        // 17 is coprime with both measured powers of two (8 and 64).
        for ordinal in 0..count {
            let index = ordinal * 17 % count;
            assert_eq!(
                actors[index]
                    .resume(Resume::Value(Value::Null))
                    .as_return()
                    .unwrap()
                    .unwrap(),
                Value::Int(index as i64)
            );
        }
    }
    let resume = start.elapsed().as_nanos();
    assert_eq!(shared.admitted_count.get(), 0);
    assert_eq!(shared.transfers.get(), 4 * count - 1);
    shared.collect_idle();
    assert_eq!(shared.state.borrow().carrier.environments.live, 1);
    let mut restored = Runtime::new();
    shared.restore(&mut restored);
    GroupTiming {
        park,
        resume,
        collect,
    }
}

#[test]
#[ignore = "manual optimized deferred-world benchmark"]
fn measure() {
    if cfg!(debug_assertions) {
        panic!("optimized build required");
    }
    let mode = std::env::var("SCRIPTA_WORLD_MODE").unwrap();
    let case = std::env::var("SCRIPTA_WORLD_CASE").unwrap();
    let mut observations = Vec::new();
    if mode == "group" {
        let count = if case == "parked8" {
            8
        } else {
            assert!(matches!(case.as_str(), "parked64" | "cancel64"));
            64
        };
        let cancel = case == "cancel64";
        let mut resume_ns = Vec::new();
        let mut collect_ns = Vec::new();
        for trial in 0..56 {
            let row = group(count, cancel);
            if trial >= 5 {
                observations.push(row.park);
                resume_ns.push(row.resume);
                collect_ns.push(row.collect);
            }
        }
        println!(
            "WORLD_BENCH {{\"protocol\":\"deferred_world_v1\",\"mode\":\"group\",\"case\":\"{case}\",\"iterations\":{count},\"yields_per_task\":1,\"transfers\":{},\"eager_handoffs\":0,\"observations_ns\":{observations:?},\"resume_ns\":{resume_ns:?},\"collect_ns\":{collect_ns:?},\"peak_live_scopes\":{},\"final_live_scopes\":1}}",
            (4 * count - 1) * 56,
            2 * count + 1
        );
        return;
    }
    if mode == "setup" {
        for trial in 0..56 {
            let mut stacks = Vec::with_capacity(8);
            let start = Instant::now();
            for _ in 0..8 {
                let mut backing = stack();
                ScopedCoroutine::with_stack(&mut backing, |_: &Yielder<(), ()>, ()| ()).scope(
                    |mut c| {
                        assert_eq!(c.resume(()).as_return(), Some(()));
                    },
                );
                stacks.push(backing);
            }
            let elapsed = start.elapsed().as_nanos();
            if trial >= 5 {
                observations.push(elapsed);
            }
            drop(stacks);
        }
        println!(
            "WORLD_BENCH {{\"protocol\":\"deferred_world_v1\",\"mode\":\"setup\",\"case\":\"setup\",\"iterations\":8,\"yields_per_task\":0,\"transfers\":0,\"eager_handoffs\":0,\"observations_ns\":{observations:?}}}"
        );
        return;
    }
    assert!(matches!(
        mode.as_str(),
        "direct"
            | "wrapper"
            | "coroutine"
            | "eager"
            | "parent_direct"
            | "parent_coroutine"
            | "active_direct"
            | "active_coroutine"
            | "loan_direct"
            | "loan_coroutine"
            | "select_direct"
            | "select_coroutine"
    ));
    let (body, expected, yields) = match case.as_str() {
        "startup" => ("return 42;", 42, 0),
        "arithmetic" => (
            "$sum=0;for($i=0;$i<5000;$i+=1){$sum+=$i;}return $sum;",
            12_497_500,
            0,
        ),
        "calls" => (
            "$sum=0;for($i=0;$i<1000;$i+=1){$sum+=add($i);}return $sum;",
            500_500,
            0,
        ),
        "closures" => (
            "$f=make(7);$sum=0;for($i=0;$i<1000;$i+=1){$sum+=$f($i);}return $sum;",
            506_500,
            0,
        ),
        "classes" => (
            "$c=new Counter();$sum=0;for($i=0;$i<1000;$i+=1){$sum+=$c->next();}return $sum;",
            500_500,
            0,
        ),
        "exceptions" => (
            "$sum=0;for($i=0;$i<100;$i+=1){try{throw new Error('expected');}catch(Error $e){$sum+=$i;}finally{$done=true;}}return $sum;",
            4950,
            0,
        ),
        "output" => ("for($i=0;$i<1000;$i+=1){echo 'x';}return 1000;", 1000, 0),
        "output_hints" => (
            "$sum=0;for($i=0;$i<1000;$i+=1){$sum+=Probe::hintEmit();}return $sum;",
            1000,
            0,
        ),
        "yield_one" => ("return Probe::suspend(42);", 42, 1),
        "yield_many" => (
            "$sum=0;for($i=0;$i<100;$i+=1){$sum+=Probe::suspend($i);}return $sum;",
            4950,
            100,
        ),
        _ => panic!("unknown case"),
    };
    assert!(
        yields == 0
            || matches!(
                mode.as_str(),
                "direct"
                    | "coroutine"
                    | "parent_direct"
                    | "parent_coroutine"
                    | "active_direct"
                    | "active_coroutine"
                    | "loan_direct"
                    | "loan_coroutine"
                    | "select_direct"
                    | "select_coroutine"
            )
    );
    let source = format!(
        "function add($n:int):int{{return $n+1;}}function make($n){{return function($v:int):int{{return $n+$v;}};}}class Counter{{private $n=0;function next():int{{$this->n+=1;return $this->n;}}}}function task($unused){{{body}}}function entry(){{$local=19;return Probe::handoff(task,null)+$local;}}"
    );
    let (mut owner, shared, root) = setup(
        &source,
        RuntimeOptions {
            max_output_bytes: if case == "output_hints" {
                Some(1_000_000)
            } else {
                None
            },
            ..Default::default()
        },
        2,
        !matches!(
            mode.as_str(),
            "direct"
                | "eager"
                | "parent_direct"
                | "active_direct"
                | "loan_direct"
                | "select_direct"
        ),
    );
    let eager = mode == "eager";
    let active = mode == "active_coroutine";
    let loan = mode == "loan_coroutine";
    let selected = mode == "select_coroutine";
    let root = Rc::new(root);
    let weak_root = Rc::downgrade(&root);
    let active_slot = (mode.starts_with("active_") || mode.starts_with("loan_"))
        .then(|| Cell::new(Some(parent::active::PreparedFiber::new())));
    let session = mode
        .starts_with("select_")
        .then(|| select::persistent::Session::new_shared(&owner, root.clone()));
    let weak_session = session.as_ref().map(Rc::downgrade);
    owner
        .register(
            "Probe::hintEmit",
            NativeFunction::new(
                NativeSignature::new(vec![], NativeType::Int),
                |context, _| {
                    let generated = context.output.generated_bytes().unwrap();
                    let remaining = context.output.remaining_bytes().unwrap();
                    assert_eq!(generated + remaining, 1_000_000);
                    context
                        .output
                        .write_all(b"x")
                        .map_err(|e| NativeError::new("OutputError", e.to_string()))?;
                    Ok(Value::Int(1))
                },
            ),
        )
        .unwrap();
    let slot = Rc::new(Cell::new(Some(PreparedPeer::new())));
    if let Some(session) = &session {
        session.prepare(&owner, &owner.get_callable("task").unwrap());
    }
    let handoffs = Rc::new(Cell::new(0));
    let counter = handoffs.clone();
    owner
        .register(
            "Probe::handoff",
            NativeFunction::reentrant(
                NativeSignature::new(vec![NativeType::Callable, NativeType::Any], NativeType::Any),
                move |context, args| {
                    if selected {
                        let session = weak_session.as_ref().unwrap().upgrade().unwrap();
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
                        return result;
                    }
                    if loan {
                        let root = weak_root.upgrade().unwrap();
                        let mut lease =
                            parent::active::Lease::checkout(active_slot.as_ref().unwrap()).unwrap();
                        let prepared = lease.prepared.as_mut().unwrap();
                        prepared.peer.poisoned = true;
                        let result = parent::loan::run(
                            context,
                            &root,
                            &mut prepared.stack,
                            args[0].clone(),
                            &args[1..],
                            |mut fiber| {
                                let mut event = fiber.start().unwrap();
                                loop {
                                    match event {
                                        lifecycle::Event::Suspended(value) => {
                                            event = fiber.resume(value).unwrap()
                                        }
                                        lifecycle::Event::Returned(result) => break result,
                                    }
                                }
                            },
                        );
                        prepared.peer.poisoned = false;
                        return result?;
                    }
                    if active {
                        let root = weak_root.upgrade().unwrap();
                        let mut lease =
                            parent::active::Lease::checkout(active_slot.as_ref().unwrap()).unwrap();
                        let prepared = lease.prepared.as_mut().unwrap();
                        return parent::active::scope(context, &root, |scope| {
                            let mut child = scope.child(&mut prepared.peer).unwrap();
                            child
                                .run(
                                    args[0].clone(),
                                    &args[1..],
                                    &mut prepared.stack,
                                    |mut fiber| {
                                        let mut event = fiber.start().unwrap();
                                        loop {
                                            match event {
                                                lifecycle::Event::Suspended(value) => {
                                                    event = fiber.resume(value).unwrap()
                                                }
                                                lifecycle::Event::Returned(result) => break result,
                                            }
                                        }
                                    },
                                )
                                .unwrap()
                        })?;
                    }
                    if !eager {
                        return context.invoke(args[0].clone(), &args[1..]);
                    }
                    let mut lease = PeerLease::checkout(&slot).unwrap();
                    counter.set(counter.get() + 1);
                    let mut guard =
                        Handoff::prepared(context.runtime, lease.runtime.as_mut().unwrap());
                    guard.invoke(context.output, context.span, args[0].clone(), &args[1..])
                },
            ),
        )
        .unwrap();
    let entry = owner.get_callable("entry").unwrap();
    let iterations = if case == "startup" { 2000 } else { 5 };
    let mut backing = stack();
    // Prepare the backing stack outside timing, as in the approved setup gate.
    ScopedCoroutine::with_stack(&mut backing, |_: &Yielder<(), ()>, ()| ()).scope(|mut c| {
        c.resume(());
    });
    if mode.starts_with("parent_") {
        use crate::ScriptOutput;
        use std::io::Write;
        let options = owner.options.clone();
        let mut target = Vec::new();
        let mut output = crate::output::ExecutionOutput::new(&mut target, &options);
        // The host's existing counter and stream are adopted, not recreated at
        // each fiber invocation. Prefix creation and scope entry are untimed.
        output.write_all(b"p").unwrap();
        if mode == "parent_direct" {
            for trial in 0..56 {
                let start = Instant::now();
                for _ in 0..iterations {
                    let result = owner.invoke_with_output(
                        black_box(entry.clone()),
                        &[],
                        &mut output,
                        crate::output::ExecutionOutput::finish,
                    );
                    assert_eq!(result.unwrap(), Value::Int(expected + 19));
                }
                if trial >= 5 {
                    observations.push(start.elapsed().as_nanos());
                }
            }
            shared.restore(&mut owner);
            drop(root);
        } else {
            parent::scope(
                &mut owner,
                Rc::try_unwrap(root).ok().unwrap(),
                &mut output,
                |scope| {
                    for trial in 0..56 {
                        let start = Instant::now();
                        for _ in 0..iterations {
                            let result = scope
                                .root(black_box(entry.clone()), &[], &mut backing, |mut fiber| {
                                    let mut event = fiber.start().unwrap();
                                    loop {
                                        match event {
                                            lifecycle::Event::Suspended(value) => {
                                                event = fiber.resume(value).unwrap()
                                            }
                                            lifecycle::Event::Returned(result) => break result,
                                        }
                                    }
                                })
                                .unwrap();
                            assert_eq!(result.unwrap(), Value::Int(expected + 19));
                        }
                        if trial >= 5 {
                            observations.push(start.elapsed().as_nanos());
                        }
                    }
                },
            )
            .unwrap();
        }
        let total = iterations * 56;
        assert_eq!(
            output.generated_bytes(),
            Some(
                1 + if matches!(case.as_str(), "output" | "output_hints") {
                    1000 * total
                } else {
                    0
                }
            )
        );
        output.finish().unwrap();
        let transfers = shared.transfers.get();
        assert_eq!(
            transfers,
            if mode == "parent_coroutine" {
                2 * yields * total
            } else {
                0
            }
        );
        assert!(shared.state.borrow().restored);
        assert_eq!(shared.admitted_count.get(), 0);
        assert!(shared.bytes.borrow().is_empty());
        assert_eq!(handoffs.get(), 0);
        println!(
            "WORLD_BENCH {{\"protocol\":\"deferred_world_v1\",\"mode\":\"{mode}\",\"case\":\"{case}\",\"iterations\":{iterations},\"yields_per_task\":{yields},\"transfers\":{transfers},\"eager_handoffs\":0,\"observations_ns\":{observations:?}}}"
        );
        return;
    }
    // Optional diagnostic hold for native sampling. Normal acceptance runs
    // still execute exactly five warmups and 51 measured batches.
    let profile_seconds: u64 = std::env::var("SCRIPTA_WORLD_PROFILE_SECONDS")
        .unwrap_or_else(|_| "0".into())
        .parse()
        .unwrap();
    assert!(profile_seconds <= 60);
    if profile_seconds > 0 {
        assert_eq!(case, "classes");
        assert!(matches!(mode.as_str(), "direct" | "coroutine"));
    }
    let mut profile_start = None;
    let mut trial = 0;
    loop {
        if trial == 56 {
            if profile_seconds == 0 {
                break;
            }
            eprintln!("WORLD_PROFILE_READY");
            profile_start = Some(Instant::now());
        }
        if profile_start.is_some_and(|start: Instant| start.elapsed().as_secs() >= profile_seconds)
        {
            break;
        }
        let start = Instant::now();
        for _ in 0..iterations {
            let result = match mode.as_str() {
                "coroutine" => lifecycle::scope(
                    &mut owner,
                    &root,
                    black_box(entry.clone()),
                    &[],
                    &mut backing,
                    |mut fiber| {
                        let mut event = fiber.start().unwrap();
                        loop {
                            match event {
                                lifecycle::Event::Suspended(value) => {
                                    event = fiber.resume(value).unwrap();
                                }
                                lifecycle::Event::Returned(result) => break result,
                            }
                        }
                    },
                )
                .unwrap(),
                "wrapper" => run(&mut owner, &root, black_box(entry.clone()), &[], None),
                _ => owner.invoke(black_box(entry.clone()), &[], &mut RawTarget(&shared)),
            };
            assert_eq!(result.unwrap(), Value::Int(expected + 19));
        }
        let elapsed = start.elapsed().as_nanos();
        if (5..56).contains(&trial) {
            observations.push(elapsed);
        }
        trial += 1;
    }
    let total = iterations * trial;
    let transfers = shared.transfers.get();
    let eager_handoffs = handoffs.get();
    if matches!(case.as_str(), "output" | "output_hints") {
        assert_eq!(shared.bytes.borrow().len(), 1000 * total);
    }
    assert_eq!(
        transfers,
        if selected {
            if matches!(
                case.as_str(),
                "startup" | "arithmetic" | "output" | "output_hints"
            ) {
                0
            } else {
                4 * (yields + 1) * total
            }
        } else if mode == "active_coroutine" {
            (4 + 2 * yields) * total
        } else if matches!(mode.as_str(), "coroutine" | "loan_coroutine") {
            2 * yields * total
        } else {
            0
        }
    );
    assert_eq!(eager_handoffs, if eager { total } else { 0 });
    if selected {
        let s = session.as_ref().unwrap();
        let borrowed = matches!(
            case.as_str(),
            "startup" | "arithmetic" | "output" | "output_hints"
        );
        assert_eq!(s.borrowed.get(), if borrowed { total } else { 0 });
        assert_eq!(s.owned.get(), if borrowed { 0 } else { total });
        assert_eq!(shared.admitted_count.get(), 1);
    }
    shared.restore(&mut owner);
    println!(
        "WORLD_BENCH {{\"protocol\":\"deferred_world_v1\",\"mode\":\"{mode}\",\"case\":\"{case}\",\"iterations\":{iterations},\"yields_per_task\":{yields},\"transfers\":{transfers},\"eager_handoffs\":{eager_handoffs},\"observations_ns\":{observations:?}}}"
    );
}
