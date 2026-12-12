//! An isolated ownership experiment, deliberately unavailable to production.
//! Nested native callbacks model a parked stack, not an independent scheduler.
use crate::{InvocationContext, Runtime, Value};
use std::mem;

/// The suspended evaluator keeps its own exclusively borrowed Runtime address.
/// Move the language world to another address, leaving its execution state and
/// lookup position in the guard. No arena reference or RefCell guard crosses
/// this boundary; the arena carries the LIFO chain's collector roots with it.
///
/// This prototype only admits a fresh/idle peer and LIFO handoffs. Lent
/// roots protect every ancestor until that ancestor resumes. Arbitrary resume
/// order needs a world-owned registry instead; this is NOT that registry.
struct Handoff<'a> {
    parked: &'a mut Runtime,
    peer: &'a mut Runtime,
    active_len: usize,
    temporary_len: usize,
    stack_len: usize,
    current: usize,
    poisoned: Option<&'a mut bool>,
}

// Prototype the transfer boundary without moving execution-local storage or
// test-only optimization controls. A production design would own these fields
// together in a World; this explicit list is confined to the experiment.
fn swap_world(a: &mut Runtime, b: &mut Runtime) {
    mem::swap(&mut a.execution_cleanups, &mut b.execution_cleanups);
    mem::swap(&mut a.environments, &mut b.environments);
    mem::swap(&mut a.constants, &mut b.constants);
    mem::swap(&mut a.map_indexes, &mut b.map_indexes);
    mem::swap(&mut a.exception_classes, &mut b.exception_classes);
    mem::swap(&mut a.identity, &mut b.identity);
    mem::swap(&mut a.options, &mut b.options);
    mem::swap(&mut a.error_stream, &mut b.error_stream);
    mem::swap(&mut a.input_stream, &mut b.input_stream);
    mem::swap(&mut a.module_policy, &mut b.module_policy);
    mem::swap(&mut a.module_resolver, &mut b.module_resolver);
}

impl<'a> Handoff<'a> {
    fn new(parked: &'a mut Runtime, peer: &'a mut Runtime) -> Self {
        // A peer's placeholder world must never contain resources or script data.
        assert_eq!(peer.environments.live, 1);
        assert!(peer.environments.scope(0).variables.is_empty());
        assert!(peer.environments.scope(0).functions.is_empty());
        assert!(peer.environments.scope(0).classes.is_empty());
        assert!(peer.execution_cleanups.callbacks.is_empty());
        assert!(peer.execution.stack.is_empty());
        assert_eq!(peer.environments.cursor.current, 0);
        assert_eq!(peer.environments.cursor.active, [0]);
        assert!(peer.environments.cursor.temporary_roots.is_empty());
        Self::transfer(parked, peer)
    }

    fn prepared(parked: &'a mut Runtime, peer: &'a mut PreparedPeer) -> Self {
        // The private constructor and this guard are the only ways to create
        // or mutate this prepared Runtime. Its placeholder world stays empty.
        assert!(!peer.poisoned, "poisoned peer cannot be reused");
        let mut guard = Self::transfer(parked, &mut peer.runtime);
        peer.poisoned = true;
        guard.poisoned = Some(&mut peer.poisoned);
        guard
    }

    fn transfer(parked: &'a mut Runtime, peer: &'a mut Runtime) -> Self {
        assert!(
            parked.execution.active_modules.is_empty(),
            "module initialization cannot suspend"
        );

        let active_len = parked.environments.cursor.active.len();
        let temporary_len = parked.environments.cursor.temporary_roots.len();
        let stack_len = parked.execution.stack.len();
        let current = parked.environments.cursor.current;
        swap_world(parked, peer);
        let guard = Self {
            parked,
            peer,
            active_len,
            temporary_len,
            stack_len,
            current,
            poisoned: None,
        };
        // Only the running handle accesses these buffers. Lending their owned
        // storage avoids cloning frame names and copying ancestor scope IDs.
        // The guard retains the parent's lookup position; the peer starts
        // lookup at globals while the arena traces all ancestors' scope roots.
        mem::swap(
            &mut guard.parked.execution.stack,
            &mut guard.peer.execution.stack,
        );
        guard.peer.environments.cursor.current = 0;
        guard.peer.execution.steps = guard.parked.execution.steps;
        guard.peer.execution.source = guard.parked.execution.source.clone();
        guard.peer.execution.class_resolution_depth = guard.parked.execution.class_resolution_depth;
        guard
    }

    fn invoke(
        &mut self,
        output: &mut dyn crate::ScriptOutput,
        span: crate::Span,
        callable: Value,
        arguments: &[Value],
    ) -> crate::InvocationResult {
        let result = InvocationContext {
            runtime: self.peer,
            output,
            span,
        }
        .invoke(callable, arguments);
        // Interpreter errors/exits have completed evaluator cleanup too. A Rust
        // unwind bypasses this point, so the lease discards the poisoned handle.
        if let Some(poisoned) = self.poisoned.as_mut() {
            **poisoned = false;
        }
        result
    }
}

impl Drop for Handoff<'_> {
    fn drop(&mut self) {
        // Also runs during host unwinding. Restore the parent's rights, frames,
        // source, cursor and owned world without running world cleanup.
        self.parked.execution.steps = self.peer.execution.steps;
        self.peer.execution.stack.truncate(self.stack_len);
        self.peer.execution.source = None;
        self.peer.execution.class_resolution_depth = 0;
        self.peer
            .environments
            .cursor
            .active
            .truncate(self.active_len);
        self.peer
            .environments
            .cursor
            .temporary_roots
            .truncate(self.temporary_len);
        mem::swap(
            &mut self.parked.execution.stack,
            &mut self.peer.execution.stack,
        );
        self.peer.environments.cursor.current = self.current;
        swap_world(self.parked, self.peer);
    }
}

use crate::{NativeFunction, NativeSignature, NativeType, RuntimeOptions};
use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

/// Own a prepared handle without retaining a RefCell guard during script work.
/// Checkout moves one pointer; the Runtime's address remains stable. Allocation
/// happens when preparing the slot, outside the task's measured execution.
struct PreparedPeer {
    runtime: Box<Runtime>,
    poisoned: bool,
}

impl PreparedPeer {
    fn new() -> Self {
        Self {
            runtime: Box::new(Runtime::new()),
            poisoned: false,
        }
    }
}

struct PeerLease<'a> {
    slot: &'a Cell<Option<PreparedPeer>>,
    runtime: Option<PreparedPeer>,
}

impl<'a> PeerLease<'a> {
    fn checkout(slot: &'a Cell<Option<PreparedPeer>>) -> Option<Self> {
        Some(Self {
            slot,
            runtime: Some(slot.take()?),
        })
    }
}

impl Drop for PeerLease<'_> {
    fn drop(&mut self) {
        self.slot
            .set(self.runtime.take().filter(|peer| !peer.poisoned));
    }
}

fn register_handoff(runtime: &mut Runtime, enabled: bool) {
    runtime
        .register(
            "Probe::handoff",
            NativeFunction::reentrant(
                NativeSignature::new(vec![NativeType::Callable, NativeType::Any], NativeType::Any),
                move |context, args| {
                    if !enabled {
                        return context.invoke(args[0].clone(), &args[1..]);
                    }
                    let mut peer = Runtime::new();
                    // Split the context's fields so the parked handle is never borrowed
                    // again while the guard owns it.
                    let mut handoff = Handoff::new(context.runtime, &mut peer);
                    handoff.invoke(context.output, context.span, args[0].clone(), &args[1..])
                },
            ),
        )
        .unwrap();
    runtime
        .register(
            "Probe::collect",
            NativeFunction::reentrant(
                NativeSignature::new(vec![], NativeType::Null),
                |context, _| {
                    context.runtime.collect_garbage();
                    Ok(Value::Null)
                },
            ),
        )
        .unwrap();
}

#[test]
fn handoff_preserves_parent_locals_shared_objects_identity_and_cleanup() {
    for newline in ["\n", "\r\n"] {
        let mut runtime = Runtime::new();
        register_handoff(&mut runtime, true);
        let identity = runtime.native_identity();
        let expected = identity.clone();
        runtime
            .register(
                "Probe::identity",
                NativeFunction::new(
                    NativeSignature::new(vec![], NativeType::Bool),
                    move |context, _| {
                        Ok(Value::Bool(
                            context
                                .runtime_identity
                                .as_ref()
                                .is_some_and(|id| Rc::ptr_eq(id, &expected)),
                        ))
                    },
                ),
            )
            .unwrap();
        let count = Rc::new(Cell::new(0));
        let cleanups = count.clone();
        runtime.add_execution_cleanup(move || {
            cleanups.set(cleanups.get() + 1);
            Ok(())
        });
        runtime.execute_source(&"class Box { $value=1; }\nfunction worker($object) { $object->value+=1; Probe::collect(); return Probe::identity(); }\nfunction parent($work,$object) { $local=71; $same=Probe::handoff($work,$object); return [$local+$object->value,$same]; }\n$object=new Box(); $answer=parent(worker,$object);".replace('\n', newline), &mut Vec::new()).unwrap();
        assert_eq!(
            runtime.get_global("answer"),
            Some(&Value::list(vec![Value::Int(73), Value::Bool(true)]))
        );
        assert!(Rc::ptr_eq(&identity, &runtime.native_identity()));
        assert_eq!(count.get(), 1, "only parent top-level execution cleans up");
        assert_eq!(runtime.environments.cursor.active, [0]);
        assert!(runtime.execution.stack.is_empty());
        drop(runtime);
        assert_eq!(count.get(), 2, "world teardown remains best effort");
    }
}

#[test]
fn handoff_keeps_temporary_scope_roots_and_reclaims_them_after_resume() {
    let mut runtime = Runtime::new();
    let previous = runtime.environments.enter(0);
    let retained = runtime.environments.cursor.current;
    runtime.environments.scope_mut(retained).captured = true;
    runtime.environments.leave(previous);
    runtime.environments.cursor.temporary_roots.push(retained);
    let mut peer = Runtime::new();
    {
        let handoff = Handoff::new(&mut runtime, &mut peer);
        handoff.peer.collect_garbage();
        assert!(handoff.peer.environments.scopes[retained].is_some());
    }
    assert_eq!(
        runtime.environments.cursor.temporary_roots.pop(),
        Some(retained)
    );
    runtime.collect_garbage();
    assert!(runtime.environments.scopes[retained].is_none());
    assert_eq!(runtime.environments.live, 1);
}

#[test]
fn handoff_isolates_private_and_readonly_rights_and_preserves_failure_assignment() {
    let mut runtime = Runtime::new();
    register_handoff(&mut runtime, true);
    runtime.execute_source("class Vault { private readonly $value:int; function __construct($n:int){$this->value=$n;} function call($f){$local=19;try{Probe::handoff($f,$this);}catch(PropertyError $e){}return $local+$this->value;} } $v=new Vault(7); $outside=function($v){return $v->value;}; $answer=$v->call($outside);", &mut Vec::new()).unwrap();
    assert_eq!(runtime.get_global("answer"), Some(&Value::Int(26)));
    let error = runtime
        .execute_source(
            "$unchanged=5;$unchanged=Probe::handoff($outside,$v);",
            &mut Vec::new(),
        )
        .unwrap_err();
    assert!(error.message.contains("private"), "{error}");
    assert_eq!(runtime.get_global("unchanged"), Some(&Value::Int(5)));
    let error = runtime
        .execute_source("$v->__construct(9);", &mut Vec::new())
        .unwrap_err();
    assert!(error.message.contains("readonly"), "{error}");
    assert!(runtime.execution.member_access.is_none());
    assert!(runtime.execution.readonly_initialization.is_none());
}

#[test]
fn handoff_preserves_nested_parent_budgets_and_error_kinds() {
    for limit in [1, 20, 100, 500, 5000] {
        let mut results = Vec::new();
        for enabled in [false, true] {
            let mut runtime = Runtime::with_options(RuntimeOptions {
                instruction_limit: Some(limit),
                ..RuntimeOptions::default()
            });
            register_handoff(&mut runtime, enabled);
            let result = runtime.execute_source("function work($n){if($n>0){return Probe::handoff(work,$n-1)+1;}Probe::collect();return 0;} $answer=Probe::handoff(work,8);", &mut Vec::new());
            results.push((
                result,
                runtime.execution.steps,
                runtime.get_global("answer").cloned(),
            ));
            assert_eq!(runtime.environments.cursor.active, [0]);
        }
        assert_eq!(results[0], results[1], "limit {limit}");
    }
}

#[test]
fn handoff_preserves_parent_recursion_scope_and_output_limits() {
    for options in [
        RuntimeOptions {
            recursion_limit: 1,
            ..RuntimeOptions::default()
        },
        RuntimeOptions {
            recursion_limit: 4,
            ..RuntimeOptions::default()
        },
        RuntimeOptions {
            recursion_limit: 12,
            ..RuntimeOptions::default()
        },
        RuntimeOptions {
            max_scopes: Some(4),
            ..RuntimeOptions::default()
        },
        RuntimeOptions {
            max_output_bytes: Some(3),
            ..RuntimeOptions::default()
        },
        RuntimeOptions {
            max_output_bytes: Some(4),
            ..RuntimeOptions::default()
        },
    ] {
        let mut results = Vec::new();
        for enabled in [false, true] {
            let mut runtime = Runtime::with_options(options.clone());
            register_handoff(&mut runtime, enabled);
            let mut output = Vec::new();
            let result = runtime.execute_source("function work($n){if($n>0){return Probe::handoff(work,$n-1)+1;}echo 'abcd';return 0;} $answer=Probe::handoff(work,8);", &mut output);
            results.push((
                result,
                output,
                runtime.execution.steps,
                runtime.get_global("answer").cloned(),
            ));
            assert_eq!(runtime.environments.cursor.active, [0]);
        }
        assert_eq!(results[0], results[1], "options {options:?}");
    }
}

#[test]
fn handoff_restores_owned_world_when_host_unwinds() {
    let mut runtime = Runtime::new();
    runtime.set_global("answer", Value::Int(7)).unwrap();
    let identity = runtime.native_identity();
    let previous = runtime.environments.enter(0);
    let current = runtime.environments.cursor.current;
    let frame = crate::StackFrame {
        function: "parent".into(),
        span: crate::Span::default(),
        source: None,
    };
    runtime.execution.stack.push(frame.clone().into());
    let mut peer = Runtime::new();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let handoff = Handoff::new(&mut runtime, &mut peer);
        handoff.peer.set_global("answer", Value::Int(8)).unwrap();
        handoff.peer.execution.steps += 3;
        handoff.peer.execution.stack.push(
            crate::StackFrame {
                function: "child".into(),
                span: crate::Span::default(),
                source: None,
            }
            .into(),
        );
        // A native panic bypasses ordinary script frame/scope cleanup. The
        // handoff guard must remove child roots before restoring the parent.
        handoff.peer.environments.enter(0);
        panic!("host unwind");
    }));
    assert!(result.is_err());
    assert_eq!(runtime.get_global("answer"), Some(&Value::Int(8)));
    assert!(Rc::ptr_eq(&identity, &runtime.native_identity()));
    assert_eq!(runtime.execution.steps, 3);
    assert_eq!(runtime.environments.cursor.current, current);
    assert_eq!(
        runtime
            .execution
            .stack
            .iter()
            .map(|f| f.snapshot())
            .collect::<Vec<_>>(),
        [frame]
    );
    runtime.collect_garbage();
    assert_eq!(runtime.environments.live, 2);
    runtime.execution.stack.pop();
    runtime.environments.leave(previous);
    assert_eq!(peer.environments.cursor.active, [0]);
    assert!(peer.get_global("answer").is_none());
}

#[test]
fn prepared_peer_has_bounded_admission_and_stable_address() {
    let slot = Cell::new(Some(PreparedPeer::new()));
    let mut owner = Runtime::new();
    owner.set_global("answer", Value::Int(7)).unwrap();
    let address;
    {
        let mut lease = PeerLease::checkout(&slot).unwrap();
        address = &*lease.runtime.as_ref().unwrap().runtime as *const Runtime;
        assert!(
            PeerLease::checkout(&slot).is_none(),
            "no fallback allocation while busy"
        );
        {
            let handoff = Handoff::new(&mut owner, &mut lease.runtime.as_mut().unwrap().runtime);
            handoff.peer.set_global("answer", Value::Int(8)).unwrap();
        }
        assert!(PeerLease::checkout(&slot).is_none());
    }
    let lease = PeerLease::checkout(&slot).unwrap();
    assert_eq!(
        &*lease.runtime.as_ref().unwrap().runtime as *const Runtime,
        address
    );
    assert!(
        lease
            .runtime
            .as_ref()
            .unwrap()
            .runtime
            .get_global("answer")
            .is_none()
    );
    assert_eq!(owner.get_global("answer"), Some(&Value::Int(8)));
}

#[test]
fn unwound_prepared_child_is_discarded_after_world_restoration() {
    let slot = Cell::new(Some(PreparedPeer::new()));
    let mut owner = Runtime::new();
    owner.set_global("answer", Value::Int(7)).unwrap();
    let mut lease = PeerLease::checkout(&slot).unwrap();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let handoff = Handoff::prepared(&mut owner, lease.runtime.as_mut().unwrap());
        handoff.peer.set_global("answer", Value::Int(8)).unwrap();
        panic!("unwind child evaluation");
    }));
    assert!(result.is_err());
    assert_eq!(owner.get_global("answer"), Some(&Value::Int(8)));
    assert!(lease.runtime.as_ref().unwrap().poisoned);
    drop(lease);
    assert!(
        PeerLease::checkout(&slot).is_none(),
        "no reuse or fallback after unwind"
    );
}

#[test]
fn prepared_peer_remains_reusable_after_script_error_and_exit() {
    let slot = Cell::new(Some(PreparedPeer::new()));
    let mut owner = Runtime::new();
    owner.execute_source("function fail($unused){throw new Error('expected');}function stop($unused){exit(3);}function ok($unused){return 42;}", &mut Vec::new()).unwrap();
    for name in ["fail", "ok", "stop", "ok"] {
        let callable = owner.get_callable(name).unwrap();
        let mut lease = PeerLease::checkout(&slot).expect("reusable prepared peer");
        {
            let mut handoff = Handoff::prepared(&mut owner, lease.runtime.as_mut().unwrap());
            let result = handoff.invoke(
                &mut Vec::new(),
                crate::Span::default(),
                callable,
                &[Value::Null],
            );
            match name {
                "fail" => assert_eq!(result.unwrap_err().exception_kind(), Some("Error")),
                "stop" => assert_eq!(result.unwrap_err().exit_code(), Some(3)),
                _ => assert_eq!(result.unwrap(), Value::Int(42)),
            }
        }
        assert!(!lease.runtime.as_ref().unwrap().poisoned);
        assert_eq!(owner.environments.cursor.active, [0]);
        assert!(owner.execution.stack.is_empty());
    }
}

#[test]
fn handoff_propagates_cancellation_without_child_cleanup_or_lost_parent_roots() {
    let flag = Arc::new(AtomicBool::new(false));
    let mut runtime = Runtime::with_options(RuntimeOptions {
        interrupt_flag: Some(flag.clone()),
        ..RuntimeOptions::default()
    });
    register_handoff(&mut runtime, true);
    let cancel = flag.clone();
    runtime
        .register(
            "Probe::cancel",
            NativeFunction::new(
                NativeSignature::new(vec![], NativeType::Null),
                move |_, _| {
                    cancel.store(true, Ordering::Relaxed);
                    Ok(Value::Null)
                },
            ),
        )
        .unwrap();
    let result = runtime.execute_source("function work($unused){Probe::cancel();return 1;}function parent($work){$local=7;return Probe::handoff($work,null);} $answer=parent(work);", &mut Vec::new());
    assert!(result.unwrap_err().message.contains("interrupted"));
    assert_eq!(runtime.environments.cursor.active, [0]);
    assert!(runtime.execution.stack.is_empty());
    flag.store(false, Ordering::Relaxed);
    runtime
        .execute_source("$answer=9;", &mut Vec::new())
        .unwrap();
    assert_eq!(runtime.get_global("answer"), Some(&Value::Int(9)));
}

/// Manual paired benchmark. Both modes use the same optimized cfg(test) binary;
/// the peer is prepared and reused. This measures ownership transfer, not stack
/// allocation, stack switching, a scheduler, or production runtime performance.
#[test]
#[ignore = "manual optimized ownership benchmark"]
fn handoff_benchmark() {
    use std::{hint::black_box, time::Instant};
    if cfg!(debug_assertions) {
        panic!("use --release or --profile dist");
    }
    let mode = std::env::var("SCRIPTA_HANDOFF_MODE").unwrap();
    assert!(matches!(mode.as_str(), "direct" | "handoff"));
    let case = std::env::var("SCRIPTA_HANDOFF_CASE").unwrap();
    let (body, expected) = match case.as_str() {
        "startup" => ("return 42;", 42),
        "arithmetic" => (
            "$sum=0;for($i=0;$i<5000;$i+=1){$sum+=$i;}return $sum;",
            12_497_500,
        ),
        "calls" => (
            "$sum=0;for($i=0;$i<1000;$i+=1){$sum+=add($i);}return $sum;",
            500_500,
        ),
        "closures" => (
            "$f=make(7);$sum=0;for($i=0;$i<1000;$i+=1){$sum+=$f($i);}return $sum;",
            506_500,
        ),
        "classes" => (
            "$c=new Counter();$sum=0;for($i=0;$i<1000;$i+=1){$sum+=$c->next();}return $sum;",
            500_500,
        ),
        "exceptions" => (
            "$sum=0;for($i=0;$i<100;$i+=1){try{throw new Error('expected');}catch(Error $e){$sum+=$i;}finally{$done=true;}}return $sum;",
            4950,
        ),
        _ => panic!("unknown case"),
    };
    let slot = Rc::new(Cell::new(Some(PreparedPeer::new())));
    let enabled = mode == "handoff";
    let mut runtime = Runtime::new();
    runtime
        .register(
            "Probe::handoff",
            NativeFunction::reentrant(
                NativeSignature::new(vec![NativeType::Callable, NativeType::Any], NativeType::Any),
                move |context, args| {
                    if !enabled {
                        return context.invoke(args[0].clone(), &args[1..]);
                    }
                    let mut lease = PeerLease::checkout(&slot).expect("idle peer");
                    let mut handoff =
                        Handoff::prepared(context.runtime, lease.runtime.as_mut().unwrap());
                    handoff.invoke(context.output, context.span, args[0].clone(), &args[1..])
                },
            ),
        )
        .unwrap();
    let source = format!(
        "function add($n:int):int{{return $n+1;}}function make($n){{return function($v:int):int{{return $n+$v;}};}}class Counter{{private $n=0;function next():int{{$this->n+=1;return $this->n;}}}}function task($unused){{{body}}}function entry(){{$local=19;return Probe::handoff(task,null)+$local;}}"
    );
    runtime
        .execute_source(&source, &mut std::io::sink())
        .unwrap();
    let entry = runtime.get_callable("entry").unwrap();
    let iterations = if case == "startup" { 2000 } else { 5 };
    let mut observations = Vec::new();
    for sample in 0..56 {
        let start = Instant::now();
        for _ in 0..iterations {
            let answer = runtime
                .invoke(black_box(entry.clone()), &[], &mut std::io::sink())
                .unwrap();
            assert_eq!(answer, Value::Int(expected + 19));
        }
        let elapsed = start.elapsed().as_nanos();
        if sample >= 5 {
            observations.push(elapsed);
        }
    }
    println!(
        "HANDOFF_BENCH {{\"protocol\":\"handoff_probe_v1\",\"mode\":\"{mode}\",\"case\":\"{case}\",\"iterations\":{iterations},\"runtime_bytes\":{},\"observations_ns\":{observations:?}}}",
        std::mem::size_of::<Runtime>()
    );
}
