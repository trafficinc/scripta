use super::{
    tests::{digest, invoke, run},
    *,
};
use scr_runtime::RuntimeOptions;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicI64, Ordering},
};

static ALIVE: AtomicI64 = AtomicI64::new(0);
static STARTED: AtomicBool = AtomicBool::new(false);
static STATE_DROPS: AtomicI64 = AtomicI64::new(0);
static REMEMBERED: std::sync::Mutex<Option<sdk::Handle>> = std::sync::Mutex::new(None);
struct ProbeState;
impl Drop for ProbeState {
    fn drop(&mut self) {
        STATE_DROPS.fetch_add(1, Ordering::SeqCst);
    }
}
struct Tracked(bool);
impl Tracked {
    fn new(panic: bool) -> Self {
        ALIVE.fetch_add(1, Ordering::SeqCst);
        Self(panic)
    }
}
impl Drop for Tracked {
    fn drop(&mut self) {
        ALIVE.fetch_sub(1, Ordering::SeqCst);
        assert!(!self.0, "resource destructor fixture panic");
    }
}
struct Probe;
impl sdk::Plugin for Probe {
    type State = ProbeState;
    const NAME: &'static str = "probe";
    const VERSION: &'static str = "0.1.0";
    fn create(settings: &sdk::Settings<'_>) -> sdk::Result<ProbeState> {
        if settings
            .get("panic")?
            .is_some_and(|value| matches!(value.bool(), Ok(true)))
        {
            let _guard = Tracked::new(false);
            panic!("initialization fixture panic");
        }
        Ok(ProbeState)
    }
    fn functions() -> &'static [sdk::Function<ProbeState>] {
        &[
            sdk::Function {
                name: "Probe::create",
                parameters: &[sdk::Type::Bool],
                returns: sdk::Type::Resource,
                callback: |_, ctx, args| {
                    Ok(sdk::Output::Resource(
                        ctx.resource(Tracked::new(args[0].bool()?), 0)?,
                    ))
                },
            },
            sdk::Function {
                name: "Probe::fail",
                parameters: &[],
                returns: sdk::Type::Resource,
                callback: |_, ctx, _| {
                    let _ = ctx.resource(Tracked::new(false), 0)?;
                    Err(sdk::Error::Failed)
                },
            },
            sdk::Function {
                name: "Probe::panic",
                parameters: &[],
                returns: sdk::Type::Resource,
                callback: |_, ctx, _| {
                    let _ = ctx.resource(Tracked::new(false), 0)?;
                    panic!("invocation fixture panic");
                },
            },
            sdk::Function {
                name: "Probe::wrongResult",
                parameters: &[],
                returns: sdk::Type::Int,
                callback: |_, ctx, _| {
                    Ok(sdk::Output::Resource(ctx.resource(Tracked::new(false), 0)?))
                },
            },
            sdk::Function {
                name: "Probe::wrong",
                parameters: &[sdk::Type::Resource],
                returns: sdk::Type::Null,
                callback: |_, ctx, args| {
                    ctx.with_resource::<String, _>(args[0].resource()?, |_| ())?;
                    Ok(sdk::Output::Null)
                },
            },
            sdk::Function {
                name: "Probe::spin",
                parameters: &[],
                returns: sdk::Type::Null,
                callback: |_, ctx, _| {
                    let _ = ctx.resource(Tracked::new(false), 0)?;
                    STARTED.store(true, Ordering::SeqCst);
                    loop {
                        ctx.checkpoint()?;
                        std::thread::yield_now();
                    }
                },
            },
            sdk::Function {
                name: "Probe::remember",
                parameters: &[sdk::Type::Resource],
                returns: sdk::Type::Null,
                callback: |_, _, args| {
                    *REMEMBERED.lock().unwrap() = Some(args[0].resource()?);
                    Ok(sdk::Output::Null)
                },
            },
            sdk::Function {
                name: "Probe::recall",
                parameters: &[],
                returns: sdk::Type::Null,
                callback: |_, ctx, _| {
                    let handle = REMEMBERED.lock().unwrap().ok_or(sdk::Error::Failed)?;
                    ctx.with_resource::<Tracked, _>(handle, |_| ())?;
                    Ok(sdk::Output::Null)
                },
            },
        ]
    }
}
fn extension() -> Extension {
    use sdk::Plugin;
    static EXPORT: sdk::Export<Probe> = sdk::Export::new();
    // SAFETY: this trusted SDK export owns immutable descriptor storage. Loader
    // integration is exercised independently by the compiled digest/greeting libraries.
    let descriptor = unsafe { *EXPORT.entry().cast::<abi::Descriptor>() };
    Extension {
        name: Probe::NAME.into(),
        version: Probe::VERSION.into(),
        functions: Probe::functions()
            .iter()
            .enumerate()
            .map(|(index, function)| RegisteredFunction {
                name: function.name.into(),
                signature: NativeSignature::new(
                    function
                        .parameters
                        .iter()
                        .map(|ty| native_type(*ty as u32).unwrap())
                        .collect(),
                    native_type(function.returns as u32).unwrap(),
                ),
                // SAFETY: the descriptor has one immutable entry per SDK function.
                invoke: unsafe { (*descriptor.functions.add(index)).invoke.unwrap() },
            })
            .collect(),
        create: descriptor.create.unwrap(),
        destroy: descriptor.destroy.unwrap(),
        create_configured: descriptor.create_configured,
        _thread: PhantomData,
    }
}
#[test]
fn sdk_rolls_back_failed_results_contains_panics_and_cleans_all_resources() {
    let extension = extension();
    {
        let mut runtime = Runtime::new();
        extension.register(&mut runtime).unwrap();
        let cleanup = runtime.execution_cleanup_status();
        let bad = invoke(&mut runtime, "Probe::create", &[Value::Bool(true)]).unwrap();
        drop(bad);
        assert_eq!(ALIVE.load(Ordering::SeqCst), 0);
        let error = run(&mut runtime, "$ready=1;").unwrap_err();
        assert!(error.message.contains("native resource cleanup failed"));
        assert!(
            cleanup.failed(),
            "a dropped resource's destructor failure must remain visible"
        );
    }
    let mut runtime = Runtime::new();
    extension.register(&mut runtime).unwrap();
    assert_eq!(ALIVE.load(Ordering::SeqCst), 0);
    for (call, kind) in [
        ("Probe::fail()", "ExtensionError:"),
        ("Probe::panic()", "ExtensionError:"),
        ("Probe::wrongResult()", "NativeError:"),
    ] {
        runtime.set_global("result", Value::Int(7)).unwrap();
        let error = run(&mut runtime, &format!("$result={call};")).unwrap_err();
        assert!(error.message.starts_with(kind), "{call}: {}", error.message);
        assert!(!error.message.contains("fixture panic"));
        assert_eq!(runtime.get_global("result"), Some(&Value::Int(7)));
        assert_eq!(ALIVE.load(Ordering::SeqCst), 0);
    }
    run(&mut runtime,"$open=false;$handle=Probe::create(false);try{Probe::wrong($handle);}catch(TypeError $error){$open=!$handle->closed;}").unwrap();
    assert_eq!(runtime.get_global("open"), Some(&Value::Bool(true)));
    assert_eq!(ALIVE.load(Ordering::SeqCst), 0);

    let digest = digest();
    digest.register(&mut runtime).unwrap();
    let handle = invoke(&mut runtime, "Digest::create", &[]).unwrap();
    assert_eq!(
        invoke(&mut runtime, "Probe::wrong", &[handle])
            .unwrap_err()
            .exception_kind(),
        Some("ResourceOwnershipError")
    );

    let error = run(
        &mut runtime,
        "$bad=Probe::create(true);$good=Probe::create(false);missing();",
    )
    .unwrap_err();
    assert!(error.message.contains("missing"));
    assert!(error.message.contains("native cleanup failed"));
    assert_eq!(
        ALIVE.load(Ordering::SeqCst),
        0,
        "one failing destructor must not skip later resources"
    );
    for name in ["bad", "good"] {
        let Value::NativeObject(handle) = runtime.get_global(name).unwrap() else {
            panic!("resource required")
        };
        assert_eq!(handle.get_property("closed"), Ok(Value::Bool(true)));
    }
    assert!(
        extension
            .register_with_settings(&mut Runtime::new(), &[("panic".into(), Value::Bool(true))])
            .is_err()
    );
    assert_eq!(ALIVE.load(Ordering::SeqCst), 0);

    let cancelled = Arc::new(AtomicBool::new(false));
    let mut runtime = Runtime::with_options(RuntimeOptions {
        interrupt_flag: Some(cancelled.clone()),
        ..RuntimeOptions::default()
    });
    extension.register(&mut runtime).unwrap();
    let trigger = std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !STARTED.load(Ordering::SeqCst) && std::time::Instant::now() < deadline {
            std::thread::yield_now();
        }
        cancelled.store(true, Ordering::SeqCst);
    });
    let error = run(&mut runtime, "Probe::spin();").unwrap_err();
    trigger.join().unwrap();
    assert!(
        STARTED.load(Ordering::SeqCst),
        "cancellation must occur inside the native loop"
    );
    assert!(error.message.contains("interrupted"));
    assert_eq!(ALIVE.load(Ordering::SeqCst), 0);

    let mut runtime = Runtime::with_options(RuntimeOptions {
        instruction_limit: Some(20),
        ..RuntimeOptions::default()
    });
    extension.register(&mut runtime).unwrap();
    let error = run(&mut runtime, "$handle=Probe::create(false);while(true){}").unwrap_err();
    assert!(error.message.contains("instruction limit"));
    assert_eq!(ALIVE.load(Ordering::SeqCst), 0);

    // Borrowed SDK tokens must not accidentally resolve an equal local counter
    // in a different runtime, even when both runtimes own the same resource type.
    {
        let mut first = Runtime::new();
        let mut second = Runtime::new();
        extension.register(&mut first).unwrap();
        extension.register(&mut second).unwrap();
        let left = invoke(&mut first, "Probe::create", &[Value::Bool(false)]).unwrap();
        let right = invoke(&mut second, "Probe::create", &[Value::Bool(false)]).unwrap();
        invoke(&mut first, "Probe::remember", std::slice::from_ref(&left)).unwrap();
        invoke(&mut first, "Probe::recall", &[]).unwrap();
        assert_eq!(
            invoke(&mut second, "Probe::recall", &[])
                .unwrap_err()
                .exception_kind(),
            Some("ResourceOwnershipError")
        );
        assert_eq!(ALIVE.load(Ordering::SeqCst), 2);
        *REMEMBERED.lock().unwrap() = None;
        drop((left, right));
        assert_eq!(ALIVE.load(Ordering::SeqCst), 0);
    }

    let before = STATE_DROPS.load(Ordering::SeqCst);
    let mut runtime = Runtime::new();
    extension.register(&mut runtime).unwrap();
    let handle = invoke(&mut runtime, "Probe::create", &[Value::Bool(false)]).unwrap();
    drop(runtime);
    assert_eq!(
        STATE_DROPS.load(Ordering::SeqCst),
        before + 1,
        "external handle aliases must not keep runtime state alive"
    );
    let Value::NativeObject(handle) = handle else {
        panic!("resource required")
    };
    assert_eq!(handle.get_property("closed"), Ok(Value::Bool(true)));
    assert_eq!(ALIVE.load(Ordering::SeqCst), 0);
}
