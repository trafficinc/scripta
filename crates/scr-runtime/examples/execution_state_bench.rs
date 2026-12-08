//! Paired-build worker for the execution-state ownership refactor.
//! Parsing is excluded; fresh runtime setup, execution and drop are included.
use scr_runtime::{Runtime, Value};
use std::{hint::black_box, io, time::Instant};

fn fixture(case: &str, n: usize) -> (String, i64) {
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
        "classes" => (
            format!(
                "class Counter {{ private $value: int=0; function next(): int {{ $this->value+=1; return $this->value; }} }} $c=new Counter(); $answer=0; for ($i=0; $i<{n}; $i+=1) {{ $answer+=$c->next(); }}"
            ),
            n * (n + 1) / 2,
        ),
        "closures" => (
            format!(
                "function make($n): callable {{ return function ($v: int): int {{ return $n+$v; }}; }} $f=make(7); $answer=0; for ($i=0; $i<{n}; $i+=1) {{ $answer+=$f($i); }}"
            ),
            n * (n - 1) / 2 + 7 * n,
        ),
        "scope_churn" => (
            format!(
                "function make($n): callable {{ return function (): int {{ return $n; }}; }} $answer=0; for ($i=0; $i<{n}; $i+=1) {{ $f=make($i); $answer+=$f(); $f=null; }}"
            ),
            n * (n - 1) / 2,
        ),
        "exceptions" => (
            format!(
                "function attempt($n): int {{ try {{ throw new Error('expected'); }} catch (Error $e) {{ return $n; }} finally {{ $done=true; }} }} $answer=0; for ($i=0; $i<{n}; $i+=1) {{ $answer+=attempt($i); }}"
            ),
            n * (n - 1) / 2,
        ),
        _ => panic!("unknown case"),
    }
}

fn main() {
    if cfg!(debug_assertions) {
        panic!("benchmark requires an optimized build");
    }
    let args: Vec<_> = std::env::args().collect();
    assert_eq!(args.len(), 5, "CASE ITERATIONS SAMPLES WARMUPS");
    let n: usize = args[2].parse().unwrap();
    let samples: usize = args[3].parse().unwrap();
    let warmups: usize = args[4].parse().unwrap();
    assert!((1..=1_000_000).contains(&n) && (1..=1000).contains(&samples) && warmups <= 100);
    let (source, expected) = fixture(&args[1], n);
    let program = scr_parser::parse(&scr_lexer::lex(&source).unwrap()).unwrap();
    let mut observations = Vec::new();
    for trial in 0..samples + warmups {
        let start = Instant::now();
        let answer = {
            let mut runtime = Runtime::new();
            assert_eq!(
                runtime
                    .execute(black_box(&program), &mut io::sink())
                    .unwrap(),
                0
            );
            runtime.get_global("answer").cloned()
        };
        let elapsed = start.elapsed().as_nanos();
        assert_eq!(answer, Some(Value::Int(expected)));
        if trial >= warmups {
            observations.push(elapsed);
        }
    }
    println!(
        "{{\"protocol\":\"execution_state_v1\",\"case\":\"{}\",\"iterations\":{n},\"samples\":{samples},\"warmups\":{warmups},\"runtime_bytes\":{},\"debug_assertions\":{},\"observations_ns\":{:?}}}",
        args[1],
        std::mem::size_of::<Runtime>(),
        cfg!(debug_assertions),
        observations
    );
}
