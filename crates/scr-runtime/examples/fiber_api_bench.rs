//! Diagnostic public API timing; does not replace historical acceptance gates.
use scr_runtime::{
    NativeFunction, NativeSignature, NativeType, Runtime, Value, fibers::FiberOptions,
};
use std::{cell::RefCell, hint::black_box, rc::Rc, time::Instant};
#[path = "fiber_api_bench/suspension.rs"]
mod suspension;
fn main() {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|arg| arg == "suspend") {
        suspension::run(&args[1..]);
        return;
    }
    assert_eq!(
        args.len(),
        2,
        "usage: fiber_api_bench sync|enabled_direct|fiber tiny|cpu"
    );
    let mode = &args[0];
    let case = &args[1];
    assert!(matches!(mode.as_str(), "sync" | "enabled_direct" | "fiber"));
    assert!(matches!(case.as_str(), "tiny" | "cpu"));
    let iterations = if case == "tiny" { 512 } else { 8 };
    let expected = if case == "tiny" { 42 } else { 49_995_000 };
    let task = if case == "tiny" {
        "function work(){return 42;}"
    } else {
        "function work(){$sum=0;for($i=0;$i<10000;$i=$i+1){$sum+=$i;}return $sum;}"
    };
    let source = format!(
        "{task}function direct(){{return work();}}function fiber(){{$f=Fiber::create(work);$r=Fiber::start($f,[]);Fiber::close($f);return $r[1];}}$result=Host::measure(direct,fiber);"
    );
    let program = scr_parser::parse(&scr_lexer::lex(&source).unwrap()).unwrap();
    let selected = mode == "fiber";
    let observations = Rc::new(RefCell::new(Vec::new()));
    let results = observations.clone();
    let total_batch = Rc::new(RefCell::new(0u128));
    let batch_time = total_batch.clone();
    let mut runtime = Runtime::new();
    runtime
        .register(
            "Host::measure",
            NativeFunction::reentrant(
                NativeSignature::new(
                    vec![NativeType::Callable, NativeType::Callable],
                    NativeType::Int,
                ),
                move |context, args| {
                    let target = &args[usize::from(selected)];
                    for trial in 0..24 {
                        let start = Instant::now();
                        for _ in 0..iterations {
                            assert_eq!(
                                context.invoke(black_box(target.clone()), &[]).unwrap(),
                                Value::Int(expected)
                            );
                        }
                        let elapsed = start.elapsed().as_nanos();
                        *batch_time.borrow_mut() += elapsed;
                        if trial >= 3 {
                            results.borrow_mut().push(elapsed);
                        }
                    }
                    Ok(Value::Int(expected))
                },
            ),
        )
        .unwrap();
    let start = Instant::now();
    if mode == "sync" {
        runtime.execute_outcome(&program, &mut Vec::new()).unwrap();
    } else {
        runtime
            .execute_with_fibers(&program, FiberOptions { max_fibers: 1 }, &mut Vec::new())
            .unwrap();
    }
    let total = start.elapsed().as_nanos();
    assert_eq!(runtime.get_global("result"), Some(&Value::Int(expected)));
    assert!(runtime.get_callable("Fiber::start").is_none());
    println!(
        "{{\"protocol\":\"public_fiber_api_bench_v1\",\"mode\":\"{mode}\",\"case\":\"{case}\",\"iterations\":{iterations},\"observations_ns\":{:?},\"outside_batches_ns\":{},\"runtime_bytes\":{}}}",
        observations.borrow(),
        total - *total_batch.borrow(),
        std::mem::size_of::<Runtime>()
    );
}
