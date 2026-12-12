#![cfg(feature = "experimental-fibers")]
use scr_runtime::{
    ExecutionOutcome, NativeFunction, NativeSignature, NativeType, Runtime, RuntimeOptions, Value,
    fibers::FiberOptions,
};
use std::{
    cell::Cell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

fn execute(
    runtime: &mut Runtime,
    source: &str,
    capacity: usize,
) -> Result<Vec<u8>, scr_runtime::RuntimeError> {
    let mut bytes = Vec::new();
    assert_eq!(
        runtime.execute_source_with_fibers(
            source,
            FiberOptions {
                max_fibers: capacity
            },
            &mut bytes
        )?,
        ExecutionOutcome::Completed
    );
    Ok(bytes)
}
fn event(name: &str, n: i64) -> Value {
    Value::list(vec![Value::String(name.into()), Value::Int(n)])
}
#[test]
fn cleanup_failure_status_follows_the_fiber_world_and_survives_teardown_retry() {
    let mut runtime = Runtime::new();
    let cleanup = runtime.execution_cleanup_status();
    let drops = Rc::new(Cell::new(0));
    hold(&mut runtime, drops.clone());
    let unwound = drops.clone();
    let calls = Rc::new(Cell::new(0));
    let count = calls.clone();
    runtime.add_execution_cleanup(move || {
        assert_eq!(unwound.get(), 1, "children must unwind before cleanup");
        count.set(count.get() + 1);
        if count.get() == 1 {
            Err(scr_runtime::NativeError::new(
                "CleanupError",
                "injected failure",
            ))
        } else {
            Ok(())
        }
    });
    let error = execute(
        &mut runtime,
        "function work(){Host::hold(pause);}$f=Fiber::create(work);Fiber::start($f,[]);",
        1,
    )
    .unwrap_err();
    assert!(error.message.contains("CleanupError"));
    assert!(cleanup.failed());
    drop(runtime);
    assert!(cleanup.failed());
    assert_eq!(calls.get(), 2);
}

#[test]
fn non_lifo_resume_preserves_captures_shared_world_parent_and_utf8() {
    let mut r = Runtime::new();
    let identity = r.native_identity();
    let output=execute(&mut r,"function work($n){$read=function(){return $n;};echo 'é';$reply=Fiber::suspend($n);return $read()+$reply;}function parent(){$local=71;$a=Fiber::create(work);$b=Fiber::create(work);$one=Fiber::start($a,[10]);$two=Fiber::start($b,[20]);$right=Fiber::resume($b,2);$left=Fiber::resume($a,1);Fiber::close($a);Fiber::close($b);return [$local,$one,$two,$left,$right];}$answer=parent();",2).unwrap();
    assert_eq!(output, "éé".as_bytes());
    assert_eq!(
        r.get_global("answer"),
        Some(&Value::list(vec![
            Value::Int(71),
            event("suspended", 10),
            event("suspended", 20),
            event("completed", 11),
            event("completed", 22)
        ]))
    );
    assert!(Rc::ptr_eq(&identity, &r.native_identity()));
    assert!(r.get_callable("Fiber::start").is_none());
}

#[test]
fn capacity_terminal_transitions_and_stale_generations() {
    let mut r = Runtime::new();
    execute(&mut r,"function work(){return 42;}$old=Fiber::create(work);$new=Fiber::status($old);$full=false;try{Fiber::create(work);}catch(FiberLimitError $e){$full=true;}$done=Fiber::start($old,[]);$status=$old->status;$terminal=false;try{Fiber::resume($old,null);}catch(FiberStateError $e){$terminal=true;}$still_full=false;try{Fiber::create(work);}catch(FiberLimitError $e){$still_full=true;}Fiber::close($old);$fresh=Fiber::create(work);$stale=false;try{Fiber::close($old);}catch(FiberStateError $e){$stale=true;}$fresh_status=Fiber::status($fresh);Fiber::close($fresh);",1).unwrap();
    for name in ["full", "terminal", "still_full", "stale"] {
        assert_eq!(r.get_global(name), Some(&Value::Bool(true)));
    }
    assert_eq!(r.get_global("new"), Some(&Value::String("new".into())));
    assert_eq!(
        r.get_global("status"),
        Some(&Value::String("completed".into()))
    );
    assert_eq!(
        r.get_global("fresh_status"),
        Some(&Value::String("new".into()))
    );
    assert_eq!(r.get_global("done"), Some(&event("completed", 42)));
}

#[test]
fn previous_execution_handles_expire_and_bindings_can_be_installed_again() {
    let mut r = Runtime::new();
    execute(
        &mut r,
        "function work(){Fiber::suspend(1);}$old=Fiber::create(work);Fiber::start($old,[]);",
        1,
    )
    .unwrap();
    execute(&mut r,"$expired=false;try{Fiber::resume($old,null);}catch(FiberStateError $e){$expired=true;}$new=Fiber::create(work);Fiber::close($new);",1).unwrap();
    assert_eq!(r.get_global("expired"), Some(&Value::Bool(true)));
    assert!(r.get_callable("Fiber::suspend").is_none());
}

#[test]
fn child_control_and_parent_suspend_are_explicit_errors() {
    let mut r = Runtime::new();
    execute(&mut r,"function plain(){return 1;}function nested(){try{Fiber::create(plain);}catch(FiberStateError $e){return 42;}return 0;}$f=Fiber::create(nested);$result=Fiber::start($f,[]);Fiber::close($f);$parent=false;try{Fiber::suspend(null);}catch(FiberStateError $e){$parent=true;}",1).unwrap();
    assert_eq!(r.get_global("result"), Some(&event("completed", 42)));
    assert_eq!(r.get_global("parent"), Some(&Value::Bool(true)));
}

struct Held(Rc<Cell<usize>>);
impl Drop for Held {
    fn drop(&mut self) {
        self.0.set(self.0.get() + 1);
    }
}
fn hold(runtime: &mut Runtime, drops: Rc<Cell<usize>>) {
    runtime
        .execute_source(
            "function pause($n){return Fiber::suspend($n);}",
            &mut Vec::new(),
        )
        .unwrap();
    runtime
        .register(
            "Host::hold",
            NativeFunction::reentrant(
                NativeSignature::new(vec![NativeType::Callable], NativeType::Any),
                move |context, args| {
                    let _held = Held(drops.clone());
                    context.invoke(args[0].clone(), &[Value::Int(9)])
                },
            ),
        )
        .unwrap();
}
#[test]
fn cancel_and_implicit_teardown_unwind_before_resource_cleanup() {
    for close in ["Fiber::cancel($a);Fiber::close($a);", ""] {
        let mut r = Runtime::new();
        let drops = Rc::new(Cell::new(0));
        hold(&mut r, drops.clone());
        let cleanup = drops.clone();
        let observed = Rc::new(std::cell::RefCell::new(Vec::new()));
        let receipt = observed.clone();
        r.add_execution_cleanup(move || {
            receipt.borrow_mut().push(cleanup.get());
            Ok(())
        });
        let source = format!(
            "function work(){{try{{Host::hold(pause);}}finally{{echo 'not run';}}}}$a=Fiber::create(work);$b=Fiber::create(work);Fiber::start($a,[]);Fiber::start($b,[]);{close}"
        );
        assert!(execute(&mut r, &source, 2).unwrap().is_empty());
        assert_eq!(drops.get(), 2);
        assert_eq!(*observed.borrow(), [2]);
    }
}

#[test]
fn parent_and_writer_panics_unwind_parked_fibers_and_remove_bindings() {
    for writer_panics in [false, true] {
        let mut r = Runtime::new();
        let drops = Rc::new(Cell::new(0));
        hold(&mut r, drops.clone());
        r.register(
            "Host::panic",
            NativeFunction::new(NativeSignature::new(vec![], NativeType::Null), |_, _| {
                panic!("host panic fixture")
            }),
        )
        .unwrap();
        struct Writer;
        impl std::io::Write for Writer {
            fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
                panic!("writer panic fixture")
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if writer_panics {
                r.execute_source_with_fibers(
                    "function work(){echo 'x';}$f=Fiber::create(work);Fiber::start($f,[]);",
                    FiberOptions { max_fibers: 1 },
                    &mut Writer,
                )
                .unwrap();
            } else {
                execute(&mut r,"function work(){Host::hold(pause);}$f=Fiber::create(work);Fiber::start($f,[]);Host::panic();",1).unwrap();
            }
        }));
        assert!(result.is_err());
        assert!(r.get_callable("Fiber::start").is_none());
        if !writer_panics {
            assert_eq!(drops.get(), 1);
        }
        // World identity and ordinary invocation survive unwinding. Execution
        // ancestry after a host panic is not promised as a resumable script.
        assert!(r.get_callable("Host::hold").is_some());
        r.execute_source("$recovered=42;", &mut Vec::new()).unwrap();
        assert_eq!(r.get_global("recovered"), Some(&Value::Int(42)));
    }
}

#[test]
fn interruption_unwinds_suspended_native_frames_before_cleanup() {
    let flag = Arc::new(AtomicBool::new(false));
    let mut r = Runtime::with_options(RuntimeOptions {
        interrupt_flag: Some(flag.clone()),
        ..Default::default()
    });
    let drops = Rc::new(Cell::new(0));
    hold(&mut r, drops.clone());
    r.register(
        "Host::interrupt",
        NativeFunction::new(
            NativeSignature::new(vec![], NativeType::Null),
            move |_, _| {
                flag.store(true, Ordering::Relaxed);
                Ok(Value::Null)
            },
        ),
    )
    .unwrap();
    let cleanup = drops.clone();
    let observed = Rc::new(std::cell::RefCell::new(Vec::new()));
    let receipt = observed.clone();
    r.add_execution_cleanup(move || {
        receipt.borrow_mut().push(cleanup.get());
        Ok(())
    });
    let error=execute(&mut r,"function work(){Host::hold(pause);}$f=Fiber::create(work);Fiber::start($f,[]);Host::interrupt();$never=1;",1).unwrap_err();
    assert!(error.message.contains("interrupted"));
    assert_eq!(drops.get(), 1);
    assert_eq!(*observed.borrow(), [1]);
    assert!(r.get_global("never").is_none());
}

#[test]
fn output_exact_limit_plus_one_and_sticky_errors() {
    for limit in [4, 5] {
        let mut r = Runtime::with_options(RuntimeOptions {
            max_output_bytes: Some(limit),
            ..Default::default()
        });
        let mut output = Vec::new();
        let result=r.execute_source_with_fibers("function work(){echo 'é';Fiber::suspend(null);echo 'cd';}$f=Fiber::create(work);Fiber::start($f,[]);echo 'a';try{Fiber::resume($f,null);}catch(OutputError $e){$caught=true;}",FiberOptions{max_fibers:1},&mut output);
        if limit == 5 {
            result.unwrap();
            assert_eq!(output, "éacd".as_bytes());
        } else {
            assert!(result.unwrap_err().message.contains("output"));
            assert_eq!(output, "éa".as_bytes());
            assert!(r.get_global("caught").is_none());
        }
    }
}

struct Directory(std::path::PathBuf);
impl Directory {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let p = std::env::temp_dir().join(format!(
            "scripta-fibers-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Directory {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
#[test]
fn entry_files_work_but_module_initialization_control_and_suspend_are_refused() {
    for newline in ["\n", "\r\n"] {
        let directory = Directory::new();
        let entry = directory.0.join("main.scripta");
        std::fs::write(&entry, b"// actual entry marker\n").unwrap();
        std::fs::write(
            directory.0.join("control.scripta"),
            "$denied=false;try{Fiber::create(work);}catch(FiberStateError $e){$denied=true;}"
                .replace(';', &format!(";{newline}")),
        )
        .unwrap();
        std::fs::write(directory.0.join("suspend.scripta"), "Fiber::suspend(9);").unwrap();
        let mut options = RuntimeOptions::default();
        options.context.script_path = Some(entry.clone());
        let mut r = Runtime::with_options(options);
        execute(&mut r,"function work(){return 42;}function bad(){require 'suspend.scripta';}$f=Fiber::create(work);$result=Fiber::start($f,[]);Fiber::close($f);require 'control.scripta';$b=Fiber::create(bad);$module=false;try{Fiber::start($b,[]);}catch(FiberLimitError $e){$module=true;}Fiber::close($b);",1).unwrap();
        assert_eq!(r.get_global("result"), Some(&event("completed", 42)));
        assert_eq!(r.get_global("denied"), Some(&Value::Bool(true)));
        assert_eq!(r.get_global("module"), Some(&Value::Bool(true)));
    }
}

#[test]
fn source_diagnostics_preserve_entry_and_child_frames() {
    let d = Directory::new();
    let path = d.0.join("trace.scripta");
    std::fs::write(&path, b"// entry\n").unwrap();
    let mut options = RuntimeOptions::default();
    options.context.script_path = Some(path.clone());
    let mut r = Runtime::with_options(options);
    let e=execute(&mut r,"function broken(){Fiber::suspend(1);return missing();}\n$f=Fiber::create(broken);Fiber::start($f,[]);Fiber::resume($f,null);",1).unwrap_err();
    assert!(e.message.contains("missing"));
    assert!(e.trace.iter().any(|f| f.function == "broken"));
    assert!(
        e.trace
            .iter()
            .any(|f| f.source.as_ref().is_some_and(|s| s.path == path))
    );
}

#[test]
fn private_readonly_grants_are_not_lent_to_children() {
    let mut r = Runtime::new();
    execute(&mut r,"class Vault{private readonly $n:int;$entered=false;$denied=0;function __construct(){if(!$this->entered){$this->entered=true;$fiber=Fiber::create(attack);$result=Fiber::start($fiber,[$this]);$this->denied=$result[1];Fiber::close($fiber);}$this->n=7;}function read(){return $this->n;}}function attack($object){try{$object->__construct();}catch(PropertyError $e){return 5;}return 0;}$object=new Vault();$answer=[$object->read(),$object->denied];",1).unwrap();
    assert_eq!(
        r.get_global("answer"),
        Some(&Value::list(vec![Value::Int(7), Value::Int(5)]))
    );
}

#[test]
fn invalid_capacity_and_namespace_conflicts_preserve_existing_bindings() {
    let mut r = Runtime::new();
    for capacity in [0, 64, usize::MAX] {
        assert!(
            execute(&mut r, "$never=1;", capacity)
                .unwrap_err()
                .message
                .contains("max_fibers")
        );
        assert!(r.get_global("never").is_none());
        assert!(r.get_callable("Fiber::create").is_none());
    }
    r.register(
        "Fiber::start",
        NativeFunction::new(NativeSignature::new(vec![], NativeType::Int), |_, _| {
            Ok(Value::Int(42))
        }),
    )
    .unwrap();
    assert!(
        execute(&mut r, "$never=1;", 1)
            .unwrap_err()
            .message
            .contains("RegistryError")
    );
    r.execute_source("$answer=Fiber::start();", &mut Vec::new())
        .unwrap();
    assert_eq!(r.get_global("answer"), Some(&Value::Int(42)));
}

#[test]
fn child_exits_and_errors_retain_control_signals_and_failed_assignment() {
    for target in [
        "function work(){exit 7;}",
        "function work(){Fiber::suspend(1);exit 7;}",
    ] {
        let mut r = Runtime::new();
        let source = format!(
            "{target}$f=Fiber::create(work);$result=Fiber::start($f,[]);Fiber::resume($f,null);"
        );
        assert_eq!(
            r.execute_source_with_fibers(&source, FiberOptions { max_fibers: 1 }, &mut Vec::new())
                .unwrap(),
            ExecutionOutcome::Exited(7)
        );
    }
    let mut r = Runtime::new();
    execute(&mut r,"function work(){Fiber::suspend(1);return 1/0;}$f=Fiber::create(work);Fiber::start($f,[]);$answer=7;try{$answer=Fiber::resume($f,null);}catch(ArithmeticError $e){}$status=Fiber::status($f);Fiber::close($f);",1).unwrap();
    assert_eq!(r.get_global("answer"), Some(&Value::Int(7)));
    assert_eq!(
        r.get_global("status"),
        Some(&Value::String("failed".into()))
    );
}

#[test]
fn recursion_limit_fails_cleanly_on_owned_stack() {
    let mut r = Runtime::new();
    let error = execute(&mut r,"function recurse($n){if($n==0){Fiber::suspend(1);return 42;}return recurse($n-1);}function task(){return recurse(100);}$f=Fiber::create(task);$denied=false;try{Fiber::start($f,[]);}catch(Exception $e){$denied=true;}$never=1;",1).unwrap_err();
    assert!(error.message.contains("maximum call depth"));
    assert!(error.trace.iter().any(|f| f.function == "recurse"));
    assert_eq!(r.get_global("denied"), Some(&Value::Bool(false)));
    assert!(r.get_global("never").is_none());
    assert!(r.get_callable("Fiber::start").is_none());
}

#[test]
fn ignored_native_output_failure_remains_sticky_after_catch() {
    let mut r = Runtime::with_options(RuntimeOptions {
        max_output_bytes: Some(1),
        ..Default::default()
    });
    r.register(
        "Host::ignore",
        NativeFunction::new(
            NativeSignature::new(vec![], NativeType::Null),
            |context, _| {
                let _ = context.output.write_all("é".as_bytes());
                Ok(Value::Null)
            },
        ),
    )
    .unwrap();
    let mut output = Vec::new();
    let error=r.execute_source_with_fibers("function work(){Fiber::suspend(1);Host::ignore();}$f=Fiber::create(work);Fiber::start($f,[]);$caught=false;try{Fiber::resume($f,null);}catch(OutputError $e){$caught=true;}",FiberOptions{max_fibers:1},&mut output).unwrap_err();
    assert!(error.message.contains("output"));
    assert!(output.is_empty());
    assert_eq!(r.get_global("caught"), Some(&Value::Bool(true)));
}

#[test]
fn maximum_capacity_and_plus_one_are_bounded() {
    let mut r = Runtime::new();
    let mut source = String::from("function work(){return 42;}");
    for n in 0..63 {
        source.push_str(&format!("$f{n}=Fiber::create(work);"));
    }
    source.push_str("$full=false;try{Fiber::create(work);}catch(FiberLimitError $e){$full=true;}");
    for n in 0..63 {
        source.push_str(&format!("Fiber::close($f{n});"));
    }
    execute(&mut r, &source, 63).unwrap();
    assert_eq!(r.get_global("full"), Some(&Value::Bool(true)));
}

#[test]
fn child_preserves_entry_file_circular_include_detection() {
    let d = Directory::new();
    let entry = d.0.join("main.scripta");
    std::fs::write(&entry, b"// entry already executing\n").unwrap();
    let mut options = RuntimeOptions::default();
    options.context.script_path = Some(entry);
    let mut r = Runtime::with_options(options);
    execute(&mut r,"function work(){try{require 'main.scripta';}catch(CircularIncludeError $e){return 7;}return 0;}$f=Fiber::create(work);$result=Fiber::start($f,[]);Fiber::close($f);",1).unwrap();
    assert_eq!(r.get_global("result"), Some(&event("completed", 7)));
}

#[test]
fn foreign_callable_refused_without_losing_capacity_or_world_identity() {
    let mut foreign = Runtime::new();
    foreign
        .execute_source("function foreign(){return 9;}", &mut Vec::new())
        .unwrap();
    let target = foreign.get_callable("foreign").unwrap();
    let mut r = Runtime::new();
    let identity = r.native_identity();
    let expected = identity.clone();
    r.register(
        "Host::foreign",
        NativeFunction::new(
            NativeSignature::new(vec![], NativeType::Callable),
            move |_, _| Ok(target.clone()),
        ),
    )
    .unwrap();
    r.register(
        "Host::identity",
        NativeFunction::new(
            NativeSignature::new(vec![], NativeType::Bool),
            move |context, _| {
                Ok(Value::Bool(
                    context
                        .runtime_identity
                        .as_ref()
                        .is_some_and(|id| Rc::ptr_eq(id, &expected)),
                ))
            },
        ),
    )
    .unwrap();
    execute(&mut r,"function work(){Fiber::suspend(1);return Host::identity();}$bad=false;try{Fiber::create(Host::foreign());}catch(TypeError $e){$bad=true;}$f=Fiber::create(work);Fiber::start($f,[]);$result=Fiber::resume($f,null);Fiber::close($f);",1).unwrap();
    assert_eq!(r.get_global("bad"), Some(&Value::Bool(true)));
    assert_eq!(
        r.get_global("result"),
        Some(&Value::list(vec![
            Value::String("completed".into()),
            Value::Bool(true)
        ]))
    );
    assert!(Rc::ptr_eq(&identity, &r.native_identity()));
}

#[test]
fn source_byte_boundary_and_parse_failure_leave_runtime_reusable() {
    let mut r = Runtime::with_options(RuntimeOptions {
        max_source_bytes: 5,
        ..Default::default()
    });
    execute(&mut r, "$x=1;", 1).unwrap();
    let error = execute(&mut r, "$x=2; ", 1).unwrap_err();
    assert!(error.message.contains("source byte limit"));
    assert_eq!(r.get_global("x"), Some(&Value::Int(1)));
    let syntax = execute(&mut r, "if (", 1).unwrap_err();
    assert!(syntax.message.contains("ModuleSyntaxError"));
    assert!(r.get_callable("Fiber::start").is_none());
    execute(&mut r, "$x=3;", 1).unwrap();
    assert_eq!(r.get_global("x"), Some(&Value::Int(3)));
}

#[test]
fn strict_handle_signatures_also_reject_spoofed_native_objects() {
    #[derive(Debug)]
    struct Fake;
    impl scr_runtime::NativeObject for Fake {
        fn type_name(&self) -> &str {
            "Fiber"
        }
        fn get_property(&self, _name: &str) -> Result<Value, String> {
            Err("no properties".into())
        }
    }
    let mut r = Runtime::new();
    r.register(
        "Host::fake",
        NativeFunction::new(
            NativeSignature::new(vec![], NativeType::Object("Fiber")),
            |_, _| Ok(Value::NativeObject(Rc::new(Fake))),
        ),
    )
    .unwrap();
    execute(&mut r,"$denied=0;try{Fiber::start(0,[]);}catch(TypeError $e){$denied+=1;}try{Fiber::start(Host::fake(),[]);}catch(TypeError $e){$denied+=1;}function work(){return 42;}$f=Fiber::create(work);$answer=Fiber::start($f,[]);Fiber::close($f);",1).unwrap();
    assert_eq!(r.get_global("denied"), Some(&Value::Int(2)));
    assert_eq!(r.get_global("answer"), Some(&event("completed", 42)));
}

#[test]
fn checking_signatures_are_typed_and_inert() {
    let mut runtime = Runtime::new();
    scr_runtime::fibers::register_signatures(&mut runtime).unwrap();
    let source = "Fiber::start(7, []);";
    let program = scr_parser::parse(&scr_lexer::lex(source).unwrap()).unwrap();
    assert!(!runtime.check_program(&program).is_empty());
    let error = runtime
        .execute_source("Fiber::suspend(null);", &mut Vec::new())
        .unwrap_err();
    assert!(
        error
            .message
            .contains("checking-only fiber signature cannot execute")
    );
}

#[test]
fn index_operands_can_suspend_and_resume_on_owned_stacks() {
    let mut r = Runtime::new();
    execute(&mut r, "function key(){return [7,42][Fiber::suspend(0)];} function base(){return Fiber::suspend(0)[0];}$a=Fiber::create(key);$first=Fiber::start($a,[]);$one=Fiber::resume($a,1);Fiber::close($a);$b=Fiber::create(base);$second=Fiber::start($b,[]);$two=Fiber::resume($b,[42]);Fiber::close($b);", 1).unwrap();
    for name in ["first", "second"] {
        assert_eq!(r.get_global(name), Some(&event("suspended", 0)));
    }
    for name in ["one", "two"] {
        assert_eq!(r.get_global(name), Some(&event("completed", 42)));
    }
}

#[test]
fn proven_index_reads_preserve_errors_and_do_not_call_native_properties() {
    #[derive(Debug)]
    struct Object(Rc<Cell<usize>>);
    impl scr_runtime::NativeObject for Object {
        fn type_name(&self) -> &str {
            "IndexFixture"
        }
        fn get_property(&self, _: &str) -> Result<Value, String> {
            self.0.set(self.0.get() + 1);
            Ok(Value::Int(42))
        }
    }
    let calls = Rc::new(Cell::new(0));
    let counter = calls.clone();
    let mut r = Runtime::new();
    r.register(
        "Host::object",
        NativeFunction::new(
            NativeSignature::new(vec![], NativeType::Object("IndexFixture")),
            move |_, _| Ok(Value::NativeObject(Rc::new(Object(counter.clone())))),
        ),
    )
    .unwrap();
    execute(&mut r, "function read($v,$key){return $v[$key];} function object(){return Host::object()['answer'];}$valid=Fiber::create(read);$answer=Fiber::start($valid,[[7,42],-1]);Fiber::close($valid);$errors=0;$f=Fiber::create(read);try{Fiber::start($f,[[1],2]);}catch(IndexError $e){$errors+=1;}Fiber::close($f);$f=Fiber::create(read);try{Fiber::start($f,[[1],'x']);}catch(TypeError $e){$errors+=1;}Fiber::close($f);$f=Fiber::create(read);try{Fiber::start($f,[42,0]);}catch(TypeError $e){$errors+=1;}Fiber::close($f);$f=Fiber::create(object);try{Fiber::start($f,[]);}catch(TypeError $e){$errors+=1;}Fiber::close($f);", 1).unwrap();
    assert_eq!(r.get_global("answer"), Some(&event("completed", 42)));
    assert_eq!(r.get_global("errors"), Some(&Value::Int(4)));
    assert_eq!(calls.get(), 0);
}

#[test]
fn storage_world_receives_owner_context_and_keeps_mutations_across_yields() {
    let mut options = RuntimeOptions::default();
    options.context.working_directory = "fixture-owner".into();
    options.context.cli_arguments = vec!["é".into()];
    options.context.environment.clear();
    options
        .context
        .environment
        .insert("FIBER_FIXTURE".into(), "0".into());
    options.context.permissions.allowed.clear();
    let mut runtime = Runtime::with_options(options);
    let identity = runtime.native_identity();
    let calls = Rc::new(Cell::new(0));
    let observed = calls.clone();
    runtime
        .register(
            "Host::context",
            NativeFunction::new(
                NativeSignature::new(vec![], NativeType::Int),
                move |context, _| {
                    assert_eq!(
                        *context.working_directory,
                        std::path::PathBuf::from("fixture-owner")
                    );
                    assert_eq!(context.cli_arguments, [std::ffi::OsString::from("é")]);
                    assert!(context.permissions.require("filesystem.read").is_err());
                    assert!(Rc::ptr_eq(
                        context.runtime_identity.as_ref().unwrap(),
                        &identity
                    ));
                    let expected = observed.get().to_string();
                    assert_eq!(
                        context.environment[std::ffi::OsStr::new("FIBER_FIXTURE")],
                        std::ffi::OsStr::new(&expected)
                    );
                    observed.set(observed.get() + 1);
                    context
                        .environment
                        .insert("FIBER_FIXTURE".into(), observed.get().to_string().into());
                    Ok(Value::Int(42))
                },
            ),
        )
        .unwrap();
    execute(&mut runtime, "function task(){Fiber::suspend(Host::context());return Host::context();}$f=Fiber::create(task);$first=Fiber::start($f,[]);Host::context();$last=Fiber::resume($f,null);Fiber::close($f);Host::context();",1).unwrap();
    assert_eq!(calls.get(), 4);
    assert_eq!(runtime.get_global("first"), Some(&event("suspended", 42)));
    assert_eq!(runtime.get_global("last"), Some(&event("completed", 42)));
}
