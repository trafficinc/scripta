use super::*;
use scr_runtime::RuntimeOptions;
use std::{
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

fn build(root: &Path, variant: &str) -> std::path::PathBuf {
    let path = root.join(format!("{variant}{}", std::env::consts::DLL_SUFFIX));
    let compiler = Command::new("rustc").arg("-vV").output().unwrap();
    assert!(compiler.status.success());
    let compiler = String::from_utf8(compiler.stdout).unwrap();
    let host = compiler
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .unwrap();
    let mut command = Command::new("rustc");
    command
        .args([
            "--edition=2024",
            "--crate-type=cdylib",
            "--crate-name=greeting",
        ])
        .arg("--target")
        .arg(host)
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/greeting.rs"))
        .arg("-o")
        .arg(&path);
    if variant != "valid" {
        command.arg("--cfg").arg(variant);
    }
    let output = command.output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    path
}
fn run(runtime: &mut Runtime, source: &str) -> Result<(), scr_runtime::RuntimeError> {
    let tokens = scr_lexer::lex(source).unwrap();
    runtime
        .execute(&scr_parser::parse(&tokens).unwrap(), &mut Vec::new())
        .map(|_| ())
}
fn value(runtime: &mut Runtime, source: &str) -> Value {
    run(runtime, &format!("$result={source};")).unwrap();
    runtime.get_global("result").unwrap().clone()
}

#[test]
fn independent_rust_library_calls_strict_types_and_cleans_up_runtime_instances() {
    let root = tempfile::tempdir().unwrap();
    let path = build(root.path(), "valid");
    // SAFETY: the independently compiled fixture is trusted and obeys the ABI.
    let extension = unsafe { Extension::load(&path) }.unwrap();
    assert_eq!(extension.name(), "greeting");
    assert_eq!(extension.version(), "0.1.0");
    let mut first = Runtime::new();
    let mut second = Runtime::new();
    extension.register(&mut first).unwrap();
    extension.register(&mut second).unwrap();
    drop(extension); // Registered callbacks and state survive descriptor ownership.
    assert_eq!(
        value(&mut first, "Greeting::hello('世界')"),
        Value::String("Hello, 世界!".into())
    );
    assert_eq!(value(&mut first, "Greeting::next()"), Value::Int(1));
    assert_eq!(value(&mut first, "Greeting::next()"), Value::Int(2));
    assert_eq!(value(&mut second, "Greeting::next()"), Value::Int(1));
    assert_eq!(value(&mut second, "Greeting::live()"), Value::Int(2));
    second
        .register_constant("PAYLOAD", Value::Bytes(vec![0, 255, 128].into()))
        .unwrap();
    assert_eq!(
        value(&mut second, "Greeting::roundtrip(PAYLOAD)"),
        Value::Bytes(vec![0, 255, 128].into())
    );
    second
        .register_constant("EMPTY", Value::Bytes(Vec::<u8>::new().into()))
        .unwrap();
    assert_eq!(
        value(&mut second, "Greeting::roundtrip(EMPTY)"),
        Value::Bytes(Vec::<u8>::new().into())
    );
    drop(first);
    assert_eq!(value(&mut second, "Greeting::live()"), Value::Int(1));
    for source in [
        "Greeting::hello(1);",
        "Greeting::hello();",
        "Greeting::next(1);",
    ] {
        assert!(
            run(&mut second, source)
                .unwrap_err()
                .message
                .contains("TypeError")
        );
    }
    assert!(
        run(&mut second, "Greeting::hello('');")
            .unwrap_err()
            .message
            .contains("ExtensionError")
    );
    for mode in 0..=9 {
        assert!(
            run(&mut second, &format!("Greeting::bad({mode});")).is_err(),
            "mode {mode}"
        );
    }
    drop(second);
    // SAFETY: same trusted library; process lifetime retention preserves LIVE.
    let extension = unsafe { Extension::load(&path) }.unwrap();
    let mut third = Runtime::new();
    extension.register(&mut third).unwrap();
    assert_eq!(value(&mut third, "Greeting::live()"), Value::Int(1));
    assert_eq!(
        extension.register(&mut third).unwrap_err().kind,
        "RegistryError"
    );
    assert_eq!(value(&mut third, "Greeting::live()"), Value::Int(1));
}

#[test]
fn contract_failures_value_boundaries_and_cancellation_are_preserved() {
    let root = tempfile::tempdir().unwrap();
    for variant in [
        "bad_abi",
        "bad_size",
        "bad_count",
        "null_entry",
        "missing_symbol",
        "create_error",
    ] {
        let path = build(root.path(), variant);
        // SAFETY: fixture violates only checked metadata/status, never memory rules.
        let extension = unsafe { Extension::load(&path) };
        if variant != "create_error" {
            assert!(extension.is_err());
        } else {
            assert!(extension.unwrap().register(&mut Runtime::new()).is_err());
            // SAFETY: fixture diagnostic export returns an atomic counter only.
            let library = ManuallyDrop::new(unsafe { Library::new(&path) }.unwrap());
            // SAFETY: independently compiled fixture exports exactly this signature.
            let live = unsafe {
                library.get::<unsafe extern "C" fn() -> usize>(b"greeting_live_instances\0")
            }
            .unwrap();
            // SAFETY: no state pointers or borrows cross this diagnostic call.
            assert_eq!(
                unsafe { live() },
                0,
                "failed creation must release partial state"
            );
        }
    }
    let path = build(root.path(), "valid");
    // SAFETY: trusted fixture with the declared ABI.
    let extension = unsafe { Extension::load(&path) }.unwrap();
    let mut runtime = Runtime::with_options(RuntimeOptions {
        max_value_bytes: Some(size_of::<Value>() + 9),
        ..RuntimeOptions::default()
    });
    extension.register(&mut runtime).unwrap();
    // Exact output payload limit succeeds; plus one is rejected by the host before copying.
    assert_eq!(
        value(&mut runtime, "Greeting::hello('a')"),
        Value::String("Hello, a!".into())
    );
    assert!(
        run(&mut runtime, "Greeting::blob(6);")
            .unwrap_err()
            .message
            .contains("ResourceLimitError")
    );
    // Failed assignment preserves the previous value.
    run(&mut runtime, "$result=7;").unwrap();
    assert!(run(&mut runtime, "$result=Greeting::blob(6);").is_err());
    assert_eq!(runtime.get_global("result"), Some(&Value::Int(7)));

    let cancelled = Arc::new(AtomicBool::new(true));
    let mut runtime = Runtime::with_options(RuntimeOptions {
        interrupt_flag: Some(cancelled),
        ..RuntimeOptions::default()
    });
    extension.register(&mut runtime).unwrap();
    assert!(run(&mut runtime, "Greeting::next();").is_err());

    let cancelled = Arc::new(AtomicBool::new(false));
    let mut runtime = Runtime::with_options(RuntimeOptions {
        interrupt_flag: Some(cancelled.clone()),
        ..RuntimeOptions::default()
    });
    extension.register(&mut runtime).unwrap();
    // SAFETY: trusted fixture's diagnostic reads an atomic and is thread-safe.
    let library = ManuallyDrop::new(unsafe { Library::new(&path) }.unwrap());
    // SAFETY: this symbol has the exact fixture-declared signature.
    let started =
        *unsafe { library.get::<unsafe extern "C" fn() -> usize>(b"greeting_started\0") }.unwrap();
    let trigger = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        // SAFETY: the library stays mapped and this diagnostic reads only an atomic.
        while unsafe { started() } == 0 && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }
        cancelled.store(true, Ordering::SeqCst);
    });
    let error = run(&mut runtime, "Greeting::spin();").unwrap_err();
    trigger.join().unwrap();
    assert!(error.message.contains("interrupted"), "{error}");
}
