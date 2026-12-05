use scr_cli::{formatter, pipeline};
use scr_runtime::{ContextOptions, Runtime, RuntimeOptions, Value};

#[test]
fn formatting_preserves_bare_constants_and_executes_with_lf_and_crlf() {
    let source = "$OPTION='variable';function option($value:int=OPTION):int{return $value;} $result=option(OPTION);echo LABEL;";
    for source in [source.to_owned(), source.replace(';', ";\r\n")] {
        let formatted = formatter::format(&source).unwrap();
        assert_eq!(formatter::format(&formatted).unwrap(), formatted);
        for text in [&source, &formatted] {
            let mut runtime = Runtime::new();
            runtime.register_constant("OPTION", Value::Int(10)).unwrap();
            runtime
                .register_constant("LABEL", Value::String("ok".into()))
                .unwrap();
            let program = scr_parser::parse(&scr_lexer::lex(text).unwrap()).unwrap();
            assert!(runtime.check_program(&program).is_empty());
            let mut output = Vec::new();
            runtime.execute_source(text, &mut output).unwrap();
            assert_eq!(output, b"ok");
            assert_eq!(runtime.get_global("result"), Some(&Value::Int(10)));
            assert_eq!(
                runtime.get_global("OPTION"),
                Some(&Value::String("variable".into()))
            );
        }
    }
}

#[test]
fn constants_format_check_and_execute_with_lf_and_crlf() {
    let source = "const MAX_RETRIES=2+1;\nconst LABEL='Attempts: ';\n$MAX_RETRIES=9;\necho LABEL.str(MAX_RETRIES);\n";
    let expected = "const MAX_RETRIES = 2 + 1;\nconst LABEL = 'Attempts: ';\n$MAX_RETRIES = 9;\necho LABEL . str(MAX_RETRIES);\n";
    for input in [source.to_owned(), source.replace('\n', "\r\n")] {
        pipeline::check(&input).unwrap();
        let formatted = formatter::format(&input).unwrap();
        assert_eq!(formatted, expected);
        assert_eq!(formatter::format(&formatted).unwrap(), formatted);
        for source in [&input, &formatted] {
            let mut runtime = Runtime::new();
            scr_stdlib::register(&mut runtime).unwrap();
            let mut output = Vec::new();
            runtime.execute_source(source, &mut output).unwrap();
            assert_eq!(output, b"Attempts: 3");
        }
    }
}

#[test]
fn checking_rejects_duplicate_names_writes_and_known_type_errors() {
    for source in [
        "const X = 1; const X = 2;",
        "function X() {} const X = 1;",
        "const X = 1; function X() {}",
        "{ const X = 1; const X = 2; }",
        "const X = 1; X = 2;",
        "const X = 1; X += 1;",
        "const X = 1; echo X;",
        "const X = 1 + 1.0;",
        "const X = 1; X();",
        "const X = 1; X + 'bad';",
        "const X = false && [];",
    ] {
        assert!(pipeline::check(source).is_err(), "{source}");
    }
    for source in [
        "const X = 1; { const X = 'local'; echo X; } $n = X + 1;",
        "const X = 1; $X = 2;",
        "const camelCase = 1;",
        "if ($unknown) const X = 1; else const X = 'maybe'; echo str(X);",
    ] {
        pipeline::check(source).unwrap_or_else(|errors| panic!("{source}: {errors:?}"));
    }
}

#[test]
fn constants_obey_shared_include_and_isolated_module_boundaries() {
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("shared.scripta"), "const SHARED = 5;").unwrap();
    std::fs::write(
        directory.path().join("module.scripta"),
        "const VALUE = 7; function value() { return VALUE; }",
    )
    .unwrap();
    std::fs::write(
        directory.path().join("hidden.scripta"),
        "const BAD = CALLER;",
    )
    .unwrap();
    let mut runtime = Runtime::with_options(RuntimeOptions {
        context: ContextOptions {
            script_path: Some(directory.path().join("main.scripta")),
            ..Default::default()
        },
        ..Default::default()
    });
    runtime.execute_source("const CALLER = 9; require_once 'shared.scripta'; require_once 'shared.scripta'; require 'module.scripta' as Mod; $shared = SHARED; $module = Mod::value();", &mut Vec::new()).unwrap();
    assert_eq!(runtime.get_global("shared"), Some(&Value::Int(5)));
    assert_eq!(runtime.get_global("module"), Some(&Value::Int(7)));
    runtime.collect_garbage();
    runtime
        .execute_source("$again = Mod::value();", &mut Vec::new())
        .unwrap();
    assert_eq!(runtime.get_global("again"), Some(&Value::Int(7)));
    for source in ["VALUE;", "require 'hidden.scripta' as Hidden;"] {
        assert!(
            runtime.execute_source(source, &mut Vec::new()).is_err(),
            "{source}"
        );
    }
}
