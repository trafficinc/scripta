use scr_runtime::{NativeError, Runtime, RuntimeOptions};
use std::{
    cell::RefCell,
    io::{self, Write},
    rc::Rc,
    sync::{Arc, atomic::AtomicBool},
};

#[test]
fn cleanup_runs_after_completion_exit_failure_and_fatal_limits() {
    for (source, options) in [
        ("$x=1;", RuntimeOptions::default()),
        ("exit 7;", RuntimeOptions::default()),
        ("missing();", RuntimeOptions::default()),
        (
            "while (true) {}",
            RuntimeOptions {
                instruction_limit: Some(10),
                ..Default::default()
            },
        ),
        (
            "",
            RuntimeOptions {
                interrupt_flag: Some(Arc::new(AtomicBool::new(true))),
                ..Default::default()
            },
        ),
        (
            "",
            RuntimeOptions {
                max_scopes: Some(0),
                ..Default::default()
            },
        ),
    ] {
        let order = Rc::new(RefCell::new(Vec::new()));
        let mut runtime = Runtime::with_options(options);
        for index in 0..3 {
            let order = order.clone();
            runtime.add_execution_cleanup(move || {
                order.borrow_mut().push(index);
                Ok(())
            });
        }
        let _ = runtime.execute_source(source, &mut Vec::new());
        let cleanup = runtime.execution_cleanup_status();
        assert!(!cleanup.failed(), "{source}");
        assert_eq!(*order.borrow(), [2, 1, 0], "{source}");
        order.borrow_mut().clear();
        drop(runtime);
        assert!(!cleanup.failed(), "{source}");
        assert_eq!(*order.borrow(), [2, 1, 0]);
    }
}
#[test]
fn cleanup_errors_preserve_original_failures_and_do_not_skip_other_callbacks() {
    for source in ["$x=1;", "missing();"] {
        let ran = Rc::new(RefCell::new(0));
        let mut runtime = Runtime::new();
        let count = ran.clone();
        runtime.add_execution_cleanup(move || {
            *count.borrow_mut() += 1;
            Ok(())
        });
        runtime.add_execution_cleanup(|| {
            Err(NativeError::new("CleanupError", "injected cleanup failure"))
        });
        let error = runtime.execute_source(source, &mut Vec::new()).unwrap_err();
        assert!(
            error
                .message
                .contains("CleanupError: injected cleanup failure")
        );
        if source == "missing();" {
            assert!(error.message.contains("missing"));
            assert!(error.message.contains("native cleanup failed"));
            assert_eq!(error.span.start, 0);
        }
        assert_eq!(*ran.borrow(), 1);
        assert!(runtime.execution_cleanup_status().failed());
    }
}

#[test]
fn cleanup_status_observes_teardown_without_retaining_resources() {
    let mut runtime = Runtime::new();
    let calls = Rc::new(RefCell::new(Vec::new()));
    let owner = Rc::new(());
    let weak = Rc::downgrade(&owner);
    let count = calls.clone();
    runtime.add_execution_cleanup(move || {
        let _keep = &owner;
        count.borrow_mut().push("last");
        Ok(())
    });
    let count = calls.clone();
    runtime.add_execution_cleanup(move || {
        count.borrow_mut().push("failed");
        Err(NativeError::new("CleanupError", "teardown failed"))
    });
    let cleanup = runtime.execution_cleanup_status();
    assert!(!cleanup.failed());
    drop(runtime);
    assert!(cleanup.failed());
    assert_eq!(*calls.borrow(), ["failed", "last"]);
    assert!(weak.upgrade().is_none());
}

#[test]
fn cleanup_failure_history_survives_successful_retry_and_independent_runtimes() {
    let mut runtime = Runtime::new();
    let calls = Rc::new(RefCell::new(0));
    let count = calls.clone();
    runtime.add_execution_cleanup(move || {
        *count.borrow_mut() += 1;
        if *count.borrow() == 1 {
            Err(NativeError::new("CleanupError", "first attempt failed"))
        } else {
            Ok(())
        }
    });
    runtime
        .execute_source("$answer=1;", &mut Vec::new())
        .unwrap_err();
    // Obtaining an observer after the first failure must still expose it.
    let cleanup = runtime.execution_cleanup_status();
    assert!(cleanup.failed());
    runtime
        .execute_source("$answer=42;", &mut Vec::new())
        .unwrap();
    assert!(cleanup.failed());
    assert!(!Runtime::new().execution_cleanup_status().failed());
    drop(runtime);
    assert!(cleanup.failed());
    assert_eq!(*calls.borrow(), 3);
}
struct FailingOutput;
impl Write for FailingOutput {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        Err(io::Error::other("injected output failure"))
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
#[test]
fn output_failures_still_run_native_cleanup() {
    let ran = Rc::new(RefCell::new(false));
    let mark = ran.clone();
    let mut runtime = Runtime::new();
    runtime.add_execution_cleanup(move || {
        *mark.borrow_mut() = true;
        Ok(())
    });
    assert!(
        runtime
            .execute_source("echo 'value';", &mut FailingOutput)
            .is_err()
    );
    assert!(*ran.borrow());
}

#[test]
fn repeated_interruption_and_cleanup_failure_preserve_fatal_errors_and_sticky_history() {
    use scr_runtime::{NativeFunction, NativeSignature, NativeType, Value};
    use std::{cell::Cell, sync::atomic::Ordering};
    let flag = Arc::new(AtomicBool::new(false));
    let fail = Rc::new(Cell::new(false));
    let runs = Rc::new(Cell::new([0usize; 3]));
    let mut runtime = Runtime::with_options(RuntimeOptions {
        interrupt_flag: Some(flag.clone()),
        ..Default::default()
    });
    let signal = flag.clone();
    runtime
        .register(
            "Test::cancel",
            NativeFunction::new(
                NativeSignature::new(vec![], NativeType::Null),
                move |_, _| {
                    signal.store(true, Ordering::Release);
                    Ok(Value::Null)
                },
            ),
        )
        .unwrap();
    for index in 0..3 {
        let fail = fail.clone();
        let counts = runs.clone();
        runtime.add_execution_cleanup(move || {
            let mut all = counts.get();
            all[index] += 1;
            counts.set(all);
            if index == 1 && fail.get() {
                Err(NativeError::new(
                    "CleanupError",
                    "injected repeated cleanup failure",
                ))
            } else {
                Ok(())
            }
        });
    }
    let mut diagnostic = None;
    for round in 0..32 {
        let cleanup_failure = round % 3 == 1;
        fail.set(cleanup_failure);
        let error = runtime
            .execute_source(
                "$finallyRan=false;try{Test::cancel();}finally{$finallyRan=true;}",
                &mut Vec::new(),
            )
            .unwrap_err();
        assert!(error.message.contains("interrupted"));
        assert_eq!(
            error.message.contains("injected repeated cleanup failure"),
            cleanup_failure
        );
        if let Some((span, trace)) = &diagnostic {
            assert_eq!(&error.span, span);
            assert_eq!(&error.trace, trace);
        } else {
            diagnostic = Some((error.span, error.trace.clone()));
        }
        assert_eq!(runtime.get_global("finallyRan"), Some(&Value::Bool(false)));
        assert_eq!(runs.get(), [round * 2 + 1; 3]);
        flag.store(false, Ordering::Release);
        fail.set(false);
        runtime
            .execute_source("$recovered=42;", &mut Vec::new())
            .unwrap();
        assert_eq!(runtime.get_global("recovered"), Some(&Value::Int(42)));
        assert_eq!(runs.get(), [(round + 1) * 2; 3]);
        assert_eq!(runtime.execution_cleanup_status().failed(), round >= 1);
    }
    let status = runtime.execution_cleanup_status();
    drop(runtime);
    assert_eq!(runs.get(), [65; 3]);
    assert!(status.failed());
}
