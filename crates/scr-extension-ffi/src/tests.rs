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
pub(super) fn run(runtime: &mut Runtime, source: &str) -> Result<(), scr_runtime::RuntimeError> {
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

fn example(name: &str) -> std::path::PathBuf {
    let compiler = Command::new("rustc").arg("-vV").output().unwrap();
    let compiler = String::from_utf8(compiler.stdout).unwrap();
    let host = compiler
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .unwrap();
    let output = Command::new("cargo")
        .args([
            "build",
            "-p",
            "scr-extension-ffi",
            "--example",
            name,
            "--locked",
            "--offline",
            "--target",
            host,
            "--message-format=json",
        ])
        .env("MACOSX_DEPLOYMENT_TARGET", "15.0")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|event| {
            event["reason"] == "compiler-artifact"
                && event["target"]["name"] == name
                && event["target"]["kind"]
                    .as_array()
                    .is_some_and(|kinds| kinds.iter().any(|kind| kind == "example"))
        })
        .and_then(|event| {
            event["filenames"]
                .as_array()
                .unwrap()
                .iter()
                .find_map(|file| {
                    file.as_str()
                        .filter(|file| file.ends_with(std::env::consts::DLL_SUFFIX))
                        .map(std::path::PathBuf::from)
                })
        })
        .unwrap()
}
pub(super) fn digest() -> Extension {
    static LIBRARY: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    // SAFETY: this is the trusted SDK sample compiled by the selected toolchain.
    unsafe { Extension::load(LIBRARY.get_or_init(|| example("digest"))) }.unwrap()
}
pub(super) fn invoke(
    runtime: &mut Runtime,
    name: &str,
    arguments: &[Value],
) -> scr_runtime::InvocationResult {
    let callee = runtime.get_callable(name).unwrap();
    runtime.invoke(callee, arguments, &mut Vec::new())
}

#[test]
fn sdk_digest_streams_binary_chunks_and_closes_resources_and_aliases() {
    let extension = digest();
    let mut runtime = Runtime::new();
    extension.register(&mut runtime).unwrap();
    runtime
        .register_constant("AB", Value::Bytes(b"ab".to_vec().into()))
        .unwrap();
    runtime
        .register_constant("C", Value::Bytes(b"c".to_vec().into()))
        .unwrap();
    run(&mut runtime,"$hash=Digest::create();$alias=$hash;Digest::update($hash,AB);Digest::update($alias,C);$digest=Digest::finish($hash);$closed=$alias->closed;Digest::close($hash);$active=Digest::active();").unwrap();
    assert_eq!(
        runtime.get_global("digest"),
        Some(&Value::String(
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into()
        ))
    );
    assert_eq!(runtime.get_global("closed"), Some(&Value::Bool(true)));
    assert_eq!(runtime.get_global("active"), Some(&Value::Int(0)));
    let error = run(&mut runtime, "Digest::update($alias,C);").unwrap_err();
    assert!(error.message.starts_with("ResourceClosedError:"));
    assert!(
        error
            .trace
            .iter()
            .any(|frame| frame.function == "Digest::update")
    );
    assert_eq!(
        invoke(&mut runtime, "Digest::active", &[]).unwrap(),
        Value::Int(0)
    );

    let resource = invoke(&mut runtime, "Digest::create", &[]).unwrap();
    assert_eq!(
        invoke(&mut runtime, "Digest::active", &[]).unwrap(),
        Value::Int(1)
    );
    // Last script/host alias disappearance releases the foreign resource immediately.
    drop(resource);
    assert_eq!(
        invoke(&mut runtime, "Digest::active", &[]).unwrap(),
        Value::Int(0)
    );
}

#[test]
fn resource_ownership_rejects_other_runtimes_other_extensions_and_spoofed_objects() {
    let extension = digest();
    let mut first = Runtime::new();
    let mut second = Runtime::new();
    extension.register(&mut first).unwrap();
    extension.register(&mut second).unwrap();
    let resource = invoke(&mut first, "Digest::create", &[]).unwrap();
    let error = invoke(
        &mut second,
        "Digest::close",
        std::slice::from_ref(&resource),
    )
    .unwrap_err();
    assert_eq!(error.exception_kind(), Some("ResourceOwnershipError"));
    assert_eq!(
        invoke(&mut first, "Digest::active", &[]).unwrap(),
        Value::Int(1)
    );
    struct Spoof;
    impl std::fmt::Debug for Spoof {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("spoof")
        }
    }
    impl scr_runtime::NativeObject for Spoof {
        fn type_name(&self) -> &str {
            "ExtensionResource"
        }
        fn get_property(&self, _: &str) -> Result<Value, String> {
            Err("invalid property".into())
        }
    }
    assert!(
        invoke(
            &mut first,
            "Digest::close",
            &[Value::NativeObject(Rc::new(Spoof))]
        )
        .is_err()
    );
    assert!(invoke(&mut first, "Digest::close", &[Value::Int(1)]).is_err());
    invoke(&mut first, "Digest::close", std::slice::from_ref(&resource)).unwrap();
    invoke(&mut first, "Digest::close", &[resource]).unwrap();
    assert_eq!(
        invoke(&mut first, "Digest::active", &[]).unwrap(),
        Value::Int(0)
    );
}

#[test]
fn resource_value_and_count_limits_are_exact_and_failures_preserve_destinations() {
    let extension = digest();
    let mut runtime = Runtime::new();
    extension.register(&mut runtime).unwrap();
    let handle = invoke(&mut runtime, "Digest::create", &[]).unwrap();
    let Value::NativeObject(object) = &handle else {
        panic!("resource required")
    };
    let required = size_of::<Value>() + object.payload_bytes();
    drop(handle);
    for (limit, success) in [(required, true), (required - 1, false)] {
        let mut runtime = Runtime::with_options(RuntimeOptions {
            max_value_bytes: Some(limit),
            ..RuntimeOptions::default()
        });
        extension.register(&mut runtime).unwrap();
        runtime.set_global("result", Value::Int(7)).unwrap();
        let result = run(&mut runtime, "$result=Digest::create();");
        assert_eq!(result.is_ok(), success);
        if !success {
            assert!(
                result
                    .unwrap_err()
                    .message
                    .starts_with("ResourceLimitError:")
            );
            assert_eq!(runtime.get_global("result"), Some(&Value::Int(7)));
        }
        assert_eq!(
            invoke(&mut runtime, "Digest::active", &[]).unwrap(),
            Value::Int(0)
        );
    }
    let mut handles = Vec::new();
    for _ in 0..resources::MAX_RESOURCES {
        handles.push(invoke(&mut runtime, "Digest::create", &[]).unwrap());
    }
    assert_eq!(
        invoke(&mut runtime, "Digest::active", &[]).unwrap(),
        Value::Int(resources::MAX_RESOURCES as i64)
    );
    assert_eq!(
        invoke(&mut runtime, "Digest::create", &[])
            .unwrap_err()
            .exception_kind(),
        Some("ResourceLimitError")
    );
    assert_eq!(
        invoke(&mut runtime, "Digest::active", &[]).unwrap(),
        Value::Int(resources::MAX_RESOURCES as i64)
    );
    drop(handles.remove(0));
    handles.push(invoke(&mut runtime, "Digest::create", &[]).unwrap());
    run(&mut runtime, "").unwrap();
    assert!(handles.iter().all(|value|matches!(value,Value::NativeObject(object) if object.get_property("closed")==Ok(Value::Bool(true)))));
    assert_eq!(
        invoke(&mut runtime, "Digest::active", &[]).unwrap(),
        Value::Int(0)
    );
}

#[test]
fn resources_cleanup_after_success_exit_errors_limits_cancellation_and_runtime_drop() {
    let extension = digest();
    for source in [
        "$handle=Digest::create();",
        "$handle=Digest::create();exit 0;",
        "$handle=Digest::create();throw new Error('failed');",
        "$handle=Digest::create();echo 'too much';",
    ] {
        let mut runtime = Runtime::with_options(RuntimeOptions {
            max_output_bytes: Some(0),
            ..RuntimeOptions::default()
        });
        extension.register(&mut runtime).unwrap();
        let _ = run(&mut runtime, source);
        assert_eq!(
            invoke(&mut runtime, "Digest::active", &[]).unwrap(),
            Value::Int(0)
        );
        let Value::NativeObject(handle) = runtime.get_global("handle").unwrap() else {
            panic!("resource required")
        };
        assert_eq!(handle.get_property("closed"), Ok(Value::Bool(true)));
    }
    let mut runtime = Runtime::new();
    extension.register(&mut runtime).unwrap();
    let Value::NativeObject(handle) = invoke(&mut runtime, "Digest::create", &[]).unwrap() else {
        panic!("resource required")
    };
    drop(runtime);
    assert_eq!(handle.get_property("closed"), Ok(Value::Bool(true)));
}
