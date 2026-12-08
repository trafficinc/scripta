//! Same-process paired timing worker. Parsing is outside measured sections.
use corosensei::{Coroutine, CoroutineResult, stack::DefaultStack};
use scr_runtime::{RuntimeOptions, Value};
use scripta_fiber_probe::{SCRIPT_STACK_BYTES, direct, drive, fiber, parse};
use std::{
    hint::black_box,
    io::{self, BufRead, Write},
    rc::Rc,
    time::Instant,
};

mod pool_bench;

fn source(case: &str, n: usize) -> (String, i64) {
    let n = n as i64;
    match case {
        "startup" => ("$answer=42;".into(), 42),
        "arithmetic" => (
            format!("$answer=0; for ($i=0; $i<{n}; $i+=1) {{ $answer+=$i; }}"),
            n * (n - 1) / 2,
        ),
        "calls" => (
            format!(
                "function add($n: int): int {{ return $n+1; }} $answer=0; for ($i=0; $i<{n}; $i+=1) {{ $answer+=add($i); }}"
            ),
            n * (n + 1) / 2,
        ),
        "collections" => (
            format!(
                "$counts=['value'=>0]; for ($i=0; $i<{n}; $i+=1) {{ $counts['value']+=1; }} $answer=$counts['value'];"
            ),
            n,
        ),
        "script_suspend" => (
            format!(
                "function inner($n: int): int {{ return Probe::suspend($n); }} function outer($n: int): int {{ return inner($n); }} $answer=0; for ($i=0; $i<{n}; $i+=1) {{ $answer+=outer($i); }}"
            ),
            n * (n - 1) / 2,
        ),
        _ => panic!("unknown script case: {case}"),
    }
}

fn timing(case: &str, n: usize, samples: usize, warmups: usize) {
    let script = if case.starts_with("raw_") {
        None
    } else {
        Some(source(case, n))
    };
    let program = script.as_ref().map(|(source, _)| Rc::new(parse(source)));
    let mut direct_ns = Vec::new();
    let mut fiber_ns = Vec::new();
    // Alternate the first measured mode to avoid always giving one mode the
    // warmer CPU. Both modes check the same script result after every sample.
    for trial in 0..warmups + samples {
        for mode in [trial % 2, 1 - trial % 2] {
            let elapsed = if case == "raw_switch" {
                raw_switch(mode == 1, n)
            } else if case == "raw_create" {
                let start = Instant::now();
                let mut sum = 0;
                for i in 0..n {
                    let value = if mode == 0 {
                        black_box(i)
                    } else {
                        let mut coroutine: Coroutine<usize, (), usize> = Coroutine::with_stack(
                            DefaultStack::new(SCRIPT_STACK_BYTES).unwrap(),
                            |_, input: usize| input,
                        );
                        coroutine.resume(i).as_return().unwrap()
                    };
                    sum += black_box(value);
                }
                let elapsed = start.elapsed().as_nanos();
                assert_eq!(sum, n * (n - 1) / 2);
                elapsed
            } else {
                let program = program.as_ref().unwrap();
                let start = Instant::now();
                let completion = if mode == 0 {
                    direct(black_box(program), RuntimeOptions::default())
                } else {
                    drive(&mut fiber(program.clone(), RuntimeOptions::default()).unwrap())
                };
                let elapsed = start.elapsed().as_nanos();
                completion.outcome.unwrap();
                assert_eq!(
                    completion.answer,
                    Some(Value::Int(script.as_ref().unwrap().1))
                );
                assert!(completion.output.is_empty());
                elapsed
            };
            if trial >= warmups {
                if mode == 0 {
                    direct_ns.push(elapsed);
                } else {
                    fiber_ns.push(elapsed);
                }
            }
        }
    }
    println!(
        "{}",
        serde_json::json!({
            "case":case, "iterations":n, "samples":samples, "warmups":warmups,
        "debug_assertions":cfg!(debug_assertions),
        "stack_bytes":if case=="raw_switch"{64*1024}else{SCRIPT_STACK_BYTES},
            "direct_ns":direct_ns, "fiber_ns":fiber_ns,
            "synchronous_review_case":matches!(case, "arithmetic" | "calls" | "collections"),
            "sources":script.map(|(source, _)| source),
        })
    );
}

fn raw_switch(stackful: bool, n: usize) -> u128 {
    if stackful {
        // Stack allocation is deliberately excluded from this switch-only case.
        let mut coroutine = Coroutine::with_stack(
            DefaultStack::new(64 * 1024).unwrap(),
            move |yielder, (): ()| {
                for i in 0..n {
                    yielder.suspend(i);
                }
            },
        );
        let start = Instant::now();
        let mut sum = 0;
        for _ in 0..n {
            sum += black_box(coroutine.resume(()).as_yield().unwrap());
        }
        assert!(matches!(coroutine.resume(()), CoroutineResult::Return(())));
        let elapsed = start.elapsed().as_nanos();
        assert_eq!(sum, n * (n - 1) / 2);
        elapsed
    } else {
        let start = Instant::now();
        let mut sum = 0;
        for i in 0..n {
            sum += black_box(i);
        }
        let elapsed = start.elapsed().as_nanos();
        assert_eq!(sum, n * (n - 1) / 2);
        elapsed
    }
}

fn memory(case: &str, count: usize) {
    // Retain all objects until the parent has sampled RSS at the checkpoint.
    let program = Rc::new(parse(
        "function inner() { return Probe::suspend(1); } $answer=inner();",
    ));
    let mut scripts = Vec::new();
    let mut raw = Vec::new();
    let mut runtimes = Vec::new();
    println!("{}", serde_json::json!({"checkpoint":"before","count":0}));
    io::stdout().flush().unwrap();
    let stdin = io::stdin();
    let mut lines = stdin.lock().lines();
    assert_eq!(lines.next().unwrap().unwrap(), "continue");
    for _ in 0..count {
        match case {
            "script" => {
                let mut script = fiber(program.clone(), RuntimeOptions::default()).unwrap();
                assert_eq!(
                    script
                        .resume(scripta_fiber_probe::Resume::Value(Value::Null))
                        .as_yield(),
                    Some(Value::Int(1))
                );
                scripts.push(script);
            }
            "raw" => {
                let mut coroutine = Coroutine::with_stack(
                    DefaultStack::new(SCRIPT_STACK_BYTES).unwrap(),
                    |yielder, ()| {
                        yielder.suspend(());
                    },
                );
                assert!(matches!(coroutine.resume(()), CoroutineResult::Yield(())));
                raw.push(coroutine);
            }
            "runtime" => runtimes.push(scr_runtime::Runtime::new()),
            _ => panic!("unknown memory case"),
        }
    }
    println!(
        "{}",
        serde_json::json!({"checkpoint":"retained","count":count,"configured_stack_bytes_each":if case=="runtime"{0}else{SCRIPT_STACK_BYTES}})
    );
    io::stdout().flush().unwrap();
    assert_eq!(lines.next().unwrap().unwrap(), "continue");
    // Finish script fibers normally so this memory trial includes ordinary
    // interpreter cleanup. The test suite separately checks forced stack drops.
    for script in &mut scripts {
        drive(script).outcome.unwrap();
    }
    drop(scripts);
    for coroutine in &mut raw {
        assert!(matches!(coroutine.resume(()), CoroutineResult::Return(())));
    }
    drop(raw);
    drop(runtimes);
    println!("{}", serde_json::json!({"checkpoint":"dropped","count":0}));
    io::stdout().flush().unwrap();
    assert_eq!(lines.next().unwrap().unwrap(), "continue");
}

fn main() {
    let args: Vec<_> = std::env::args().collect();
    if cfg!(debug_assertions) {
        panic!("benchmark requires an optimized build");
    }
    match args.get(1).map(String::as_str) {
        Some("timing" | "pool_timing" | "preallocation_timing" | "ready_timing") => {
            assert_eq!(args.len(), 7, "timing CASE ITERATIONS SAMPLES WARMUPS");
            let n = args[3].parse::<usize>().unwrap();
            let samples = args[4].parse::<usize>().unwrap();
            let warmups = args[5].parse::<usize>().unwrap();
            // Last argument identifies this protocol version, avoiding accidental
            // comparisons with incompatible worker executables.
            let preparation_mode = if args[1] == "ready_timing" {
                2
            } else if args[1] == "preallocation_timing" {
                1
            } else {
                0
            };
            let prepared = preparation_mode != 0;
            let pooled = args[1] != "timing";
            assert_eq!(
                args[6],
                if preparation_mode == 2 {
                    "v4"
                } else if prepared {
                    "v3"
                } else if pooled {
                    "v2"
                } else {
                    "v1"
                }
            );
            assert!(
                (1..=1_000_000).contains(&n) && (1..=1000).contains(&samples) && warmups <= 100
            );
            if pooled {
                pool_bench::timing(&args[2], n, samples, warmups, preparation_mode);
            } else {
                timing(&args[2], n, samples, warmups);
            }
        }
        Some("memory" | "pool_memory" | "preallocation_memory" | "ready_memory") => {
            assert_eq!(args.len(), 5, "memory CASE COUNT v1");
            let prepared = args[1] == "preallocation_memory";
            let ready = args[1] == "ready_memory";
            let pooled = args[1] != "memory";
            assert_eq!(
                args[4],
                if ready {
                    "v4"
                } else if prepared {
                    "v3"
                } else if pooled {
                    "v2"
                } else {
                    "v1"
                }
            );
            let count = args[3].parse::<usize>().unwrap();
            assert!((1..=4096).contains(&count));
            if pooled {
                pool_bench::memory(&args[2], count);
            } else {
                memory(&args[2], count);
            }
        }
        Some("preallocation_setup") => {
            assert_eq!(
                args.len(),
                6,
                "preallocation_setup COUNT SAMPLES WARMUPS v4"
            );
            assert_eq!(args[5], "v4");
            let count = args[2].parse::<usize>().unwrap();
            let samples = args[3].parse::<usize>().unwrap();
            let warmups = args[4].parse::<usize>().unwrap();
            assert!((1..=8).contains(&count) && (1..=1000).contains(&samples) && warmups <= 100);
            pool_bench::setup(count, samples, warmups);
        }
        _ => panic!("expected timing or memory"),
    }
}
