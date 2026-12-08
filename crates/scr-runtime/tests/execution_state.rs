use scr_runtime::{NativeFunction, NativeSignature, NativeType, Runtime, SourceFile, Value};
use std::{cell::Cell, rc::Rc, sync::Arc};

#[test]
fn nested_callbacks_keep_source_access_identity_and_cleanup_across_failures() {
    for newline in ["\n", "\r\n"] {
        let mut runtime = Runtime::new();
        let identity = runtime.native_identity();
        let expected = identity.clone();
        runtime
            .register(
                "Host::sameIdentity",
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
        runtime
            .register(
                "Host::invoke",
                NativeFunction::reentrant(
                    NativeSignature::new(
                        vec![NativeType::Callable, NativeType::Any],
                        NativeType::Any,
                    ),
                    |context, args| context.invoke(args[0].clone(), &[args[1].clone()]),
                ),
            )
            .unwrap();
        let cleanups = Rc::new(Cell::new(0));
        let count = cleanups.clone();
        runtime.add_execution_cleanup(move || {
            count.set(count.get() + 1);
            Ok(())
        });
        let text = "class Vault {\nprivate readonly $value: int;\nfunction __construct($n: int) { $this->value=$n; }\nfunction reader(): callable { return function ($other): int { return $other->value; }; }\nfunction apply($f: callable) { return Host::invoke($f, $this); }\n}\n$v=new Vault(7); $reader=$v->reader();\n$outside=function ($other) { return $other->value; };\n".replace('\n', newline);
        let source = Arc::new(SourceFile {
            path: std::env::current_dir().unwrap().join("ownership.scripta"),
            text: text.clone(),
        });
        let program = scr_parser::parse(&scr_lexer::lex(&text).unwrap()).unwrap();
        runtime
            .execute_program_with_source(&program, source.clone(), &mut Vec::new())
            .unwrap();
        let error = runtime
            .execute_source("$target=7; $target=$v->apply($outside);", &mut Vec::new())
            .unwrap_err();
        assert!(error.message.starts_with("PropertyError:"), "{error}");
        assert_eq!(error.source.as_ref().unwrap().path, source.path);
        assert_eq!(error.source.as_ref().unwrap().text, text);
        assert!(
            error
                .trace
                .iter()
                .any(|frame| frame.function == "Host::invoke")
        );
        assert_eq!(runtime.get_global("target"), Some(&Value::Int(7)));
        runtime.collect_garbage();
        let error = runtime
            .execute_source("$v->__construct(99);", &mut Vec::new())
            .unwrap_err();
        assert!(error.message.contains("readonly"));
        let error = runtime
            .execute_source("$v->value=99;", &mut Vec::new())
            .unwrap_err();
        assert!(error.message.contains("private"));
        runtime
            .execute_source(
                "$answer=Host::invoke($reader, $v); $identity=Host::sameIdentity();",
                &mut Vec::new(),
            )
            .unwrap();
        assert_eq!(runtime.get_global("answer"), Some(&Value::Int(7)));
        assert_eq!(runtime.get_global("identity"), Some(&Value::Bool(true)));
        assert!(Rc::ptr_eq(&identity, &runtime.native_identity()));
        assert_eq!(cleanups.get(), 5);
    }
}
