//! Public API probes; timings are observations, not scheduler/I/O throughput.
use corosensei::stack::DefaultStack;
use scr_runtime::{
    ExecutionOutcome, InvocationContext, NativeFunction, NativeSignature, NativeType, Runtime,
    RuntimeOptions, Value, fibers::FiberOptions,
};
use std::{
    cell::{Cell, RefCell},
    hint::black_box,
    io::{self, Write},
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

const SOURCE: &str = r#"
function step($state,$chunk,$reply) {
    for ($j=0;$j<$chunk;$j+=1) {$state+=$j;}
    return $state+$reply;
}
function task($state,$chunk) {
    while (true) {
        $reply=Fiber::suspend($state);
        if ($reply==null) {return $state;}
        $state=step($state,$chunk,$reply);
    }
}
Host::measure(step,task,create,start,resume,close);
"#;
fn parse(source: &str) -> scr_ast::Program {
    scr_parser::parse(&scr_lexer::lex(source).unwrap()).unwrap()
}
fn call(context: &mut InvocationContext<'_>, target: &Value, args: &[Value]) -> Value {
    context
        .invoke(black_box(target.clone()), black_box(args))
        .unwrap()
}
fn check_event(value: &Value, tag: &str, expected: i64) {
    assert_eq!(
        value,
        &Value::list(vec![Value::String(tag.into()), Value::Int(expected)])
    );
}
fn order(width: usize, cycle: usize, policy: &str) -> Vec<usize> {
    match policy {
        "fifo" => (0..width).collect(),
        "reverse" => (0..width).rev().collect(),
        "rotate" => (0..width).map(|i| (i + cycle) % width).collect(),
        _ => panic!("unknown order"),
    }
}

#[derive(Clone, Copy)]
struct Case {
    width: usize,
    chunk: usize,
    cycles: usize,
    policy: &'static str,
    registry: usize,
}
fn registry(runtime: &mut Runtime, count: usize) {
    for i in 0..count {
        runtime
            .register(
                format!("Fixture::noop{i}"),
                NativeFunction::new(NativeSignature::new(vec![], NativeType::Null), |_, _| {
                    Ok(Value::Null)
                }),
            )
            .unwrap();
    }
}
fn trial(
    context: &mut InvocationContext<'_>,
    args: &[Value],
    case: Case,
    fiber: bool,
) -> (u128, u128, u128) {
    let (create, start, resume, close) = (&args[2], &args[3], &args[4], &args[5]);
    // All allocations, schedules and initial starts are outside execution time.
    let schedules: Vec<_> = (0..case.width)
        .map(|i| order(case.width, i, case.policy))
        .collect();
    let mut states: Vec<_> = (0..case.width).map(|i| Value::Int(i as i64)).collect();
    let mut events = vec![Value::Null; case.width];
    let mut handles = Vec::with_capacity(case.width);
    let setup = Instant::now();
    if fiber {
        for (i, state) in states.iter().enumerate() {
            let handle = call(context, create, &[args[1].clone()]);
            let event = call(
                context,
                start,
                &[
                    handle.clone(),
                    Value::list(vec![state.clone(), Value::Int(case.chunk as i64)]),
                ],
            );
            check_event(&event, "suspended", i as i64);
            handles.push(handle);
        }
    }
    let setup_ns = setup.elapsed().as_nanos();
    let execution = Instant::now();
    for cycle in 0..case.cycles {
        for &i in &schedules[cycle % case.width] {
            if fiber {
                events[i] = call(context, resume, &[handles[i].clone(), Value::Int(1)]);
            } else {
                states[i] = call(
                    context,
                    &args[0],
                    &[
                        states[i].clone(),
                        Value::Int(case.chunk as i64),
                        Value::Int(1),
                    ],
                );
            }
        }
    }
    let execution_ns = execution.elapsed().as_nanos();
    let increment = 1 + (case.chunk as i64) * (case.chunk as i64 - 1) / 2;
    for i in 0..case.width {
        let expected = i as i64 + case.cycles as i64 * increment;
        if fiber {
            check_event(&events[i], "suspended", expected);
        } else {
            assert_eq!(states[i], Value::Int(expected));
        }
    }
    let cleanup = Instant::now();
    if fiber {
        for (i, handle) in handles.iter().enumerate() {
            let result = call(context, resume, &[handle.clone(), Value::Null]);
            check_event(
                &result,
                "completed",
                i as i64 + case.cycles as i64 * increment,
            );
            assert_eq!(
                call(context, close, std::slice::from_ref(handle)),
                Value::Null
            );
        }
    }
    (setup_ns, execution_ns, cleanup.elapsed().as_nanos())
}
fn timing(case: Case, profile: Option<bool>) {
    let mut runtime = Runtime::new();
    registry(&mut runtime, case.registry);
    let entered = Rc::new(Cell::new(None));
    let entry = entered.clone();
    let left = Rc::new(Cell::new(None));
    let exit = left.clone();
    let rows = Rc::new(RefCell::new(Vec::new()));
    let observations = rows.clone();
    runtime
        .register(
            "Host::measure",
            NativeFunction::reentrant(
                NativeSignature::new(vec![NativeType::Callable; 6], NativeType::Null),
                move |context, args| {
                    entry.set(Some(Instant::now()));
                    let count = if profile.is_some() { 1 } else { 9 };
                    for sample in 0..count {
                        for fiber in [sample % 2 == 0, sample % 2 != 0] {
                            if profile.is_some_and(|selected| selected != fiber) {
                                continue;
                            }
                            let (setup, execution, cleanup) = trial(context, args, case, fiber);
                            observations
                                .borrow_mut()
                                .push((sample, fiber, setup, execution, cleanup));
                        }
                    }
                    exit.set(Some(Instant::now()));
                    Ok(Value::Null)
                },
            ),
        )
        .unwrap();
    let mut program = parse(SOURCE);
    // The cached-AST embedding API can retain namespaced native identifiers.
    // Source syntax has static calls but no namespaced callable-reference form.
    let scr_ast::StatementKind::Expression(expression) =
        &mut program.statements.last_mut().unwrap().kind
    else {
        unreachable!()
    };
    let scr_ast::ExprKind::StaticCall { arguments, .. } = &mut expression.kind else {
        unreachable!()
    };
    for (argument, name) in arguments[2..]
        .iter_mut()
        .zip(["create", "start", "resume", "close"])
    {
        argument.kind = scr_ast::ExprKind::Identifier(format!("Fiber::{name}"));
    }
    let begin = Instant::now();
    assert_eq!(
        runtime
            .execute_with_fibers(
                &program,
                FiberOptions {
                    max_fibers: case.width
                },
                &mut Vec::new()
            )
            .unwrap(),
        ExecutionOutcome::Completed
    );
    let end = Instant::now();
    assert!(runtime.get_callable("Fiber::start").is_none());
    let rows = rows.borrow();
    print!(
        "{{\"protocol\":\"public_suspend_v1\",\"debug_assertions\":{},\"width\":{},\"chunk\":{},\"cycles\":{},\"order\":\"{}\",\"registry\":{},\"group_entry_ns\":{},\"group_tail_ns\":{},\"rows\":[",
        cfg!(debug_assertions),
        case.width,
        case.chunk,
        case.cycles,
        case.policy,
        case.registry,
        entered.get().unwrap().duration_since(begin).as_nanos(),
        end.duration_since(left.get().unwrap()).as_nanos()
    );
    for (n, (sample, fiber, setup, execution, cleanup)) in rows.iter().enumerate() {
        if n > 0 {
            print!(",");
        }
        print!(
            "{{\"sample\":{sample},\"fiber\":{fiber},\"setup_ns\":{setup},\"execution_ns\":{execution},\"cleanup_ns\":{cleanup}}}"
        );
    }
    println!("]}}");
}
fn setup() {
    // Match the inert context used by PreparedFiber::new. The one-time
    // options construction is outside allocation timing; each clone is included.
    // This remains a supporting probe, not private-constructor instrumentation.
    let storage_options = RuntimeOptions {
        context: scr_runtime::ContextOptions {
            working_directory: Default::default(),
            script_path: None,
            cli_arguments: Vec::new(),
            environment: Default::default(),
            permissions: scr_runtime::PermissionConfig {
                allowed: Default::default(),
            },
            redacted_values: Vec::new(),
        },
        ..RuntimeOptions::default()
    };
    let mut stack = Vec::new();
    let mut prepared = Vec::new();
    for _ in 0..9 {
        let mut stacks = Vec::new();
        let mut fibers = Vec::new();
        for _ in 0..16 {
            let start = Instant::now();
            stacks.push(black_box(DefaultStack::new(2 * 1024 * 1024).unwrap()));
            stack.push(start.elapsed().as_nanos());
            let start = Instant::now();
            fibers.push(black_box(Box::new((
                Box::new(Runtime::with_options(storage_options.clone())),
                DefaultStack::new(2 * 1024 * 1024).unwrap(),
            ))));
            prepared.push(start.elapsed().as_nanos());
        }
        drop((stacks, fibers));
    }
    println!(
        "{{\"protocol\":\"public_suspend_setup_v1\",\"stack_bytes\":2097152,\"warmup_allocations\":32,\"raw_stack_ns\":{stack:?},\"representative_prepared_ns\":{prepared:?}}}"
    );
}

struct Held {
    drops: Rc<Cell<usize>>,
    _bytes: Vec<u8>,
}
impl Drop for Held {
    fn drop(&mut self) {
        self.drops.set(self.drops.get() + 1);
    }
}
fn checkpoint(label: &str, drops: usize) {
    println!(
        "{{\"protocol\":\"public_suspend_memory_v1\",\"checkpoint\":\"{label}\",\"drops\":{drops}}}"
    );
    io::stdout().flush().unwrap();
    let mut line = String::new();
    io::stdin().read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "continue");
}
fn memory(mode: &str, width: usize, groups: usize, interactive: bool) {
    assert!(matches!(
        mode,
        "complete" | "cancel" | "teardown" | "interrupt"
    ));
    let flag = Arc::new(AtomicBool::new(false));
    let mut runtime = Runtime::with_options(RuntimeOptions {
        interrupt_flag: Some(flag.clone()),
        ..Default::default()
    });
    let drops = Rc::new(Cell::new(0));
    let held_drops = drops.clone();
    runtime
        .register(
            "Host::hold",
            NativeFunction::reentrant(
                NativeSignature::new(
                    vec![NativeType::Callable, NativeType::Callable],
                    NativeType::Any,
                ),
                move |context, args| {
                    let held = Held {
                        drops: held_drops.clone(),
                        _bytes: vec![0x5a; 65536],
                    };
                    let result = context.invoke(args[0].clone(), &[args[1].clone()]);
                    black_box(&held);
                    result
                },
            ),
        )
        .unwrap();
    let interrupted = flag.clone();
    runtime
        .register(
            "Host::interrupt",
            NativeFunction::new(
                NativeSignature::new(vec![], NativeType::Null),
                move |_, _| {
                    interrupted.store(true, Ordering::Relaxed);
                    Ok(Value::Null)
                },
            ),
        )
        .unwrap();
    let observed = drops.clone();
    runtime
        .register(
            "Host::parked",
            NativeFunction::new(
                NativeSignature::new(vec![], NativeType::Null),
                move |_, _| {
                    if interactive {
                        checkpoint("parked", observed.get());
                    }
                    Ok(Value::Null)
                },
            ),
        )
        .unwrap();
    runtime.execute_source(
        "function pause($read){return Fiber::suspend($read());}function task($id){$read=function(){return $id;};Host::hold(pause,$read);}",
        &mut Vec::new(),
    ).unwrap();
    let mut source = String::new();
    for i in 0..width {
        source.push_str(&format!(
            "$f{i}=Fiber::create(task);$e{i}=Fiber::start($f{i},[{i}]);"
        ));
    }
    let mut parked = source.clone();
    parked.push_str("Host::parked();");
    for i in 0..width {
        let action = match mode {
            "complete" => format!("Fiber::resume($f{i},null);Fiber::close($f{i});"),
            "cancel" => format!("Fiber::cancel($f{i});Fiber::close($f{i});"),
            _ => String::new(),
        };
        source.push_str(&action);
        parked.push_str(&action);
    }
    if mode == "interrupt" {
        source.push_str("Host::interrupt();$never=1;");
        parked.push_str("Host::interrupt();$never=1;");
    }
    let program = parse(&source);
    let parked_program = parse(&parked);
    if interactive {
        checkpoint("before", 0);
    }
    let receipt = Rc::new(Cell::new(0));
    let cleanup_observed = Rc::new(Cell::new(0));
    let count = receipt.clone();
    let observed = cleanup_observed.clone();
    let released = drops.clone();
    // Cleanup callbacks persist across executions, including the reuse probe.
    runtime.add_execution_cleanup(move || {
        observed.set(released.get());
        count.set(count.get() + 1);
        Ok(())
    });
    for group in 0..groups {
        let expected = (group + 1) * width;
        let mut output = Vec::new();
        let result = runtime.execute_with_fibers(
            if group == 0 {
                &parked_program
            } else {
                &program
            },
            FiberOptions { max_fibers: width },
            &mut output,
        );
        if mode == "interrupt" {
            assert!(result.unwrap_err().message.contains("interrupted"));
            assert!(runtime.get_global("never").is_none());
            flag.store(false, Ordering::Relaxed);
        } else {
            assert_eq!(result.unwrap(), ExecutionOutcome::Completed);
        }
        assert!(output.is_empty());
        assert_eq!(drops.get(), expected);
        assert_eq!(cleanup_observed.get(), expected);
        assert_eq!(receipt.get(), group * 2 + 1);
        for name in [
            "create", "start", "resume", "suspend", "close", "cancel", "status",
        ] {
            assert!(runtime.get_callable(&format!("Fiber::{name}")).is_none());
        }
        // Drop stale globals without forcing collection; observe normal retention.
        for i in 0..width {
            runtime.set_global(format!("f{i}"), Value::Null).unwrap();
        }
        runtime
            .execute_source("$reused=42;", &mut Vec::new())
            .unwrap();
        assert_eq!(runtime.get_global("reused"), Some(&Value::Int(42)));
        if interactive && (group == 0 || (group + 1) % 32 == 0) {
            checkpoint(&format!("after_{}", group + 1), drops.get());
        }
    }
    drop(runtime);
    if interactive {
        checkpoint("dropped", drops.get());
    }
    println!(
        "{{\"protocol\":\"public_suspend_memory_v1\",\"complete\":true,\"groups\":{groups},\"width\":{width},\"resource_drops\":{}}}",
        drops.get()
    );
}

pub(super) fn run(args: &[String]) {
    match args[0].as_str() {
        "setup" => setup(),
        "memory" => memory(&args[1], 16, 128, true),
        "smoke" => {
            timing(
                Case {
                    width: 4,
                    chunk: 3,
                    cycles: 8,
                    policy: "rotate",
                    registry: 0,
                },
                None,
            );
        }
        "profile" if args[1] == "setup" => {
            let mut runtime = Runtime::new();
            let program = parse("$answer=42;");
            let start = Instant::now();
            let mut groups = 0;
            while start.elapsed().as_secs() < 8 {
                runtime
                    .execute_with_fibers(&program, FiberOptions { max_fibers: 16 }, &mut Vec::new())
                    .unwrap();
                groups += 1;
            }
            assert_eq!(runtime.get_global("answer"), Some(&Value::Int(42)));
            println!("{{\"protocol\":\"public_suspend_group_profile_v1\",\"groups\":{groups}}}");
        }
        "profile" => {
            let fiber = args[1] == "fiber";
            assert!(fiber || args[1] == "direct");
            timing(
                Case {
                    width: 4,
                    chunk: 0,
                    cycles: if fiber { 1_000_000 } else { 8_000_000 },
                    policy: "rotate",
                    registry: 256,
                },
                Some(fiber),
            );
        }
        "timing" => {
            let policy = match args[4].as_str() {
                "fifo" => "fifo",
                "reverse" => "reverse",
                "rotate" => "rotate",
                _ => panic!("unknown order"),
            };
            let case = Case {
                width: args[1].parse().unwrap(),
                chunk: args[2].parse().unwrap(),
                cycles: args[3].parse().unwrap(),
                policy,
                registry: args[5].parse().unwrap(),
            };
            assert!((1..=63).contains(&case.width));
            assert!(case.cycles > 0);
            timing(case, None);
        }
        _ => panic!(
            "usage: suspend setup|smoke|timing WIDTH CHUNK CYCLES ORDER REGISTRY|memory MODE|profile direct|fiber"
        ),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn non_lifo_schedules_visit_every_fiber_once_and_change_order() {
        assert_eq!(order(4, 0, "fifo"), vec![0, 1, 2, 3]);
        assert_eq!(order(4, 0, "reverse"), vec![3, 2, 1, 0]);
        assert_eq!(order(4, 1, "rotate"), vec![1, 2, 3, 0]);
        assert_eq!(order(4, 2, "rotate"), vec![2, 3, 0, 1]);
    }
    #[test]
    fn repeated_groups_check_drop_order_cleanup_callbacks_and_runtime_reuse() {
        for mode in ["complete", "cancel", "teardown", "interrupt"] {
            memory(mode, 4, 3, false);
        }
    }
    #[test]
    fn actual_public_suspension_and_completion_match_direct_work() {
        for policy in ["fifo", "reverse", "rotate"] {
            timing(
                Case {
                    width: 4,
                    chunk: 3,
                    cycles: 8,
                    policy,
                    registry: 8,
                },
                None,
            );
        }
    }
}
