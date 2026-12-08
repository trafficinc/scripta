use super::*;
use std::{
    cell::Cell,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

#[test]
fn nested_calls_preserve_locals_and_accept_resume_values() {
    for newline in ["\n", "\r\n"] {
        let source = "function inner($n: int): int { return Probe::suspend($n) + 1; }\nfunction outer($n: int): int { $saved=40; return $saved + inner($n); }\n$answer=outer(7);\n";
        let mut fiber = fiber(
            Rc::new(parse(&source.replace('\n', newline))),
            RuntimeOptions::default(),
        )
        .unwrap();
        assert_eq!(
            fiber.resume(Resume::Value(Value::Null)).as_yield(),
            Some(Value::Int(7))
        );
        let completion = fiber
            .resume(Resume::Value(Value::Int(9)))
            .as_return()
            .unwrap();
        assert_eq!(completion.outcome.unwrap(), ExecutionOutcome::Completed);
        assert_eq!(completion.answer, Some(Value::Int(50)));
    }
}

#[test]
fn independent_runtimes_interleave_without_losing_scopes_or_closures() {
    let program = Rc::new(parse(
        "function make($n) { return function () { return $n; }; } $f=make(3); $first=Probe::suspend($f()); $answer=$first + Probe::suspend($f());",
    ));
    let mut left = fiber(program.clone(), RuntimeOptions::default()).unwrap();
    let mut right = fiber(program, RuntimeOptions::default()).unwrap();
    for fiber in [&mut left, &mut right] {
        assert_eq!(
            fiber.resume(Resume::Value(Value::Null)).as_yield(),
            Some(Value::Int(3))
        );
    }
    assert_eq!(
        left.resume(Resume::Value(Value::Int(10))).as_yield(),
        Some(Value::Int(3))
    );
    assert_eq!(
        right.resume(Resume::Value(Value::Int(20))).as_yield(),
        Some(Value::Int(3))
    );
    let left = left
        .resume(Resume::Value(Value::Int(1)))
        .as_return()
        .unwrap();
    let right = right
        .resume(Resume::Value(Value::Int(2)))
        .as_return()
        .unwrap();
    left.outcome.unwrap();
    right.outcome.unwrap();
    assert_eq!(left.answer, Some(Value::Int(11)));
    assert_eq!(right.answer, Some(Value::Int(22)));
}

#[test]
fn injected_exceptions_keep_typed_catches_finally_and_failed_assignment() {
    let program = Rc::new(parse(
        "$answer=7; try { $answer=Probe::suspend(1); } catch (ProbeError $e) { echo $e->name; } finally { echo ':finally'; }",
    ));
    let mut fiber = fiber(program, RuntimeOptions::default()).unwrap();
    assert!(
        fiber
            .resume(Resume::Value(Value::Null))
            .as_yield()
            .is_some()
    );
    let completion = fiber
        .resume(Resume::Throw {
            kind: "ProbeError".into(),
            message: "injected".into(),
        })
        .as_return()
        .unwrap();
    completion.outcome.unwrap();
    assert_eq!(completion.answer, Some(Value::Int(7)));
    assert_eq!(completion.output, b"ProbeError:finally");
}

#[test]
fn uncaught_errors_preserve_native_trace_and_script_location() {
    let mut fiber = fiber(
        Rc::new(parse(
            "function nested() {\nreturn Probe::suspend(1);\n}\nnested();",
        )),
        RuntimeOptions::default(),
    )
    .unwrap();
    assert!(
        fiber
            .resume(Resume::Value(Value::Null))
            .as_yield()
            .is_some()
    );
    let completion = fiber
        .resume(Resume::Throw {
            kind: "ProbeError".into(),
            message: "injected".into(),
        })
        .as_return()
        .unwrap();
    let error = completion.outcome.unwrap_err();
    assert!(error.message.contains("ProbeError"));
    assert!(!error.trace.is_empty());
    assert!(error.span.end > error.span.start);
}

#[test]
fn cancellation_and_output_limits_cannot_be_swallowed_by_catches() {
    let flag = Arc::new(AtomicBool::new(false));
    let options = RuntimeOptions {
        interrupt_flag: Some(flag.clone()),
        ..Default::default()
    };
    let mut fiber = fiber(
        Rc::new(parse(
            "$answer=7; try { $answer=Probe::suspend(1); } catch (Error $e) { $answer=99; }",
        )),
        options,
    )
    .unwrap();
    assert!(
        fiber
            .resume(Resume::Value(Value::Null))
            .as_yield()
            .is_some()
    );
    flag.store(true, Ordering::Relaxed);
    let completion = fiber
        .resume(Resume::Value(Value::Int(8)))
        .as_return()
        .unwrap();
    assert!(completion.outcome.is_err());
    assert_eq!(completion.answer, Some(Value::Int(7)));
    for (limit, valid) in [(2, true), (1, false)] {
        let options = RuntimeOptions {
            max_output_bytes: Some(limit),
            ..Default::default()
        };
        let mut fiber = super::fiber(
            Rc::new(parse(
                "Probe::suspend(1); try { echo 'ab'; } catch (Error $e) { $answer=99; }",
            )),
            options,
        )
        .unwrap();
        let completion = drive(&mut fiber);
        assert_eq!(completion.outcome.is_ok(), valid);
        assert_ne!(completion.answer, Some(Value::Int(99)));
    }
}

#[test]
fn explicit_exit_is_distinct_from_completion_after_suspension() {
    let mut fiber = fiber(
        Rc::new(parse("Probe::suspend(1); exit 0;")),
        RuntimeOptions::default(),
    )
    .unwrap();
    assert_eq!(
        drive(&mut fiber).outcome.unwrap(),
        ExecutionOutcome::Exited(0)
    );
}

#[test]
fn dropping_suspended_stacks_releases_owned_values() {
    struct Tracked(Rc<Cell<usize>>);
    impl Drop for Tracked {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }
    let drops = Rc::new(Cell::new(0));
    let watched = drops.clone();
    let mut fiber = Coroutine::new(move |yielder, ()| {
        let tracked = Tracked(watched);
        yielder.suspend(());
        drop(tracked);
    });
    assert!(matches!(fiber.resume(()), CoroutineResult::Yield(())));
    assert_eq!(drops.get(), 0);
    drop(fiber);
    assert_eq!(drops.get(), 1);
    // Also unwind the real interpreter from inside its nested native call.
    let mut script = super::fiber(
        Rc::new(parse(
            "function deep() { $f=function () { return 42; }; Probe::suspend($f()); } deep();",
        )),
        RuntimeOptions::default(),
    )
    .unwrap();
    assert!(
        script
            .resume(Resume::Value(Value::Null))
            .as_yield()
            .is_some()
    );
    drop(script);
}

#[test]
fn dropping_a_suspended_interpreter_releases_its_native_objects() {
    #[derive(Debug)]
    struct Tracked(Rc<Cell<usize>>);
    impl scr_runtime::NativeObject for Tracked {
        fn type_name(&self) -> &str {
            "Tracked"
        }
        fn get_property(&self, _: &str) -> Result<Value, String> {
            Err("no properties".into())
        }
    }
    impl Drop for Tracked {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }
    let drops = Rc::new(Cell::new(0));
    let mut script = fiber(
        Rc::new(parse("$kept=Probe::suspend(1); Probe::suspend(2);")),
        RuntimeOptions::default(),
    )
    .unwrap();
    assert!(
        script
            .resume(Resume::Value(Value::Null))
            .as_yield()
            .is_some()
    );
    assert_eq!(
        script
            .resume(Resume::Value(Value::NativeObject(Rc::new(Tracked(
                drops.clone()
            )))))
            .as_yield(),
        Some(Value::Int(2))
    );
    assert_eq!(drops.get(), 0);
    drop(script);
    assert_eq!(drops.get(), 1);
}
