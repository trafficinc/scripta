//! Frozen public-API control, built independently of experimental fiber modules.
use scr_runtime::{
    NativeError, NativeFunction, NativeSignature, NativeType, Runtime, RuntimeOptions, Value,
};
use serde_json::{Value as Json, json};
use std::{cell::RefCell, hint::black_box, io, rc::Rc, time::Instant};

const FIXTURES: &str = include_str!("../../world/control-fixtures.json");

struct Output(Rc<RefCell<Vec<u8>>>);
impl io::Write for Output {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.borrow_mut().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn fixture(case: &str) -> Json {
    let fixtures: Json = serde_json::from_str(FIXTURES).unwrap();
    fixtures.get(case).expect("unknown control case").clone()
}

fn prepared(source: &str, hints: bool) -> Runtime {
    let mut runtime = Runtime::with_options(RuntimeOptions {
        max_output_bytes: hints.then_some(1_000_000),
        ..Default::default()
    });
    runtime
        .register(
            "Probe::suspend",
            NativeFunction::reentrant(
                NativeSignature::new(vec![NativeType::Any], NativeType::Any),
                |context, args| {
                    context.checkpoint()?;
                    Ok(args[0].clone())
                },
            ),
        )
        .unwrap();
    // The shared fixture never calls this binding. Keep the global symbol set
    // comparable without adding experimental runtime access to the control.
    runtime
        .register(
            "Probe::collect",
            NativeFunction::new(NativeSignature::new(vec![], NativeType::Null), |_, _| {
                Ok(Value::Null)
            }),
        )
        .unwrap();
    runtime.execute_source(source, &mut Vec::new()).unwrap();
    runtime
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
    runtime
        .register(
            "Probe::handoff",
            NativeFunction::reentrant(
                NativeSignature::new(vec![NativeType::Callable, NativeType::Any], NativeType::Any),
                |context, args| context.invoke(args[0].clone(), &args[1..]),
            ),
        )
        .unwrap();
    runtime
}

fn measure(case: &str, placement: &str) -> Json {
    if cfg!(debug_assertions) {
        panic!("optimized control required");
    }
    let fixture = fixture(case);
    let source = fixture["source"].as_str().unwrap();
    let expected = fixture["expected"].as_i64().unwrap();
    let iterations = fixture["iterations"].as_u64().unwrap() as usize;
    let mut runtime = prepared(source, case == "output_hints");
    let entry = runtime.get_callable("entry").unwrap();
    let bytes = Rc::new(RefCell::new(Vec::new()));
    let mut output = Output(bytes.clone());
    let mut observations = Vec::new();
    for trial in 0..56 {
        let start = Instant::now();
        for _ in 0..iterations {
            assert_eq!(
                runtime
                    .invoke(black_box(entry.clone()), &[], &mut output)
                    .unwrap(),
                Value::Int(expected)
            );
        }
        let elapsed = start.elapsed().as_nanos();
        if trial >= 5 {
            observations.push(elapsed);
        }
    }
    let emitted = if matches!(case, "output" | "output_hints") {
        1000 * iterations * 56
    } else {
        0
    };
    assert_eq!(bytes.borrow().len(), emitted);
    assert!(bytes.borrow().iter().all(|b| *b == b'x'));
    json!({"protocol":"public_control_v1", "case":case, "placement":placement,
        "source":source, "expected":expected, "iterations":iterations,
        "yields_per_task":fixture["yields"], "emitted_bytes":emitted,
        "runtime_bytes":std::mem::size_of::<Runtime>(), "runtime_alignment":std::mem::align_of::<Runtime>(),
        "observations_ns":observations})
}

fn main() {
    let mut args = std::env::args().skip(1);
    let case = args
        .next()
        .expect("usage: scripta-fiber-control CASE [thread|main]");
    let placement = args.next().unwrap_or_else(|| "thread".into());
    assert!(args.next().is_none(), "unexpected control argument");
    let row = match placement.as_str() {
        "thread" => std::thread::Builder::new()
            .name("fiber-control".into())
            .stack_size(2 * 1024 * 1024)
            .spawn(move || measure(&case, "thread"))
            .unwrap()
            .join()
            .expect("control worker panic"),
        "main" => measure(&case, "main"),
        _ => panic!("control placement must be thread or main"),
    };
    println!("CONTROL_BENCH {row}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_control_fixture_executes_with_exact_result_and_output() {
        let fixtures: Json = serde_json::from_str(FIXTURES).unwrap();
        for (case, fixture) in fixtures.as_object().unwrap() {
            let mut runtime = prepared(fixture["source"].as_str().unwrap(), case == "output_hints");
            let entry = runtime.get_callable("entry").unwrap();
            let mut bytes = Vec::new();
            assert_eq!(
                runtime.invoke(entry.clone(), &[], &mut bytes).unwrap(),
                Value::Int(fixture["expected"].as_i64().unwrap())
            );
            if matches!(case.as_str(), "output" | "output_hints") {
                assert_eq!(bytes, vec![b'x'; 1000]);
            } else {
                assert!(bytes.is_empty());
            }
            assert_eq!(
                runtime.invoke(entry, &[], &mut Vec::new()).unwrap(),
                Value::Int(fixture["expected"].as_i64().unwrap())
            );
        }
    }
}
