use scr_cli::pipeline;
use scr_runtime::Runtime;

#[test]
fn known_contract_mismatches_have_specific_static_and_runtime_diagnostics() {
    for (required, actual, detail) in [
        (
            "function send($x, $y);",
            "function send($x) {}",
            "expected 2 parameters, got 1",
        ),
        (
            "function send(): int;",
            "function send(): string {return 'x';}",
            "return annotation requires int, got string",
        ),
        (
            "function send($x: int);",
            "function send($text: string) {}",
            "parameter 1 ($text) requires int, got string",
        ),
        (
            "function send($x: int);",
            "function send($x) {}",
            "requires int, got <unannotated>",
        ),
        (
            "function send($x = 1);",
            "function send($x) {}",
            "parameter 1 ($x) must be optional",
        ),
        (
            "function send($x);",
            "function send($x = 1) {}",
            "parameter 1 ($x) must be required",
        ),
        (
            "function send(...$x);",
            "function send($x) {}",
            "parameter 1 ($x) must be variadic",
        ),
        (
            "function send($x);",
            "function send(...$x) {}",
            "parameter 1 ($x) must be non-variadic",
        ),
    ] {
        let source =
            format!("interface Sink {{{required}}} class Broken implements Sink {{{actual}}}");
        let errors = pipeline::check(&source).unwrap_err();
        let error = errors.iter().find(|e| e.code == "E0311").unwrap();
        assert!(error.message.contains(detail), "{}", error.message);
        assert!(!source[error.span.start..error.span.end].is_empty());
        assert!(error.help.as_ref().unwrap().contains("signature"));
        let runtime_error = Runtime::new()
            .execute_source(&source, &mut Vec::new())
            .unwrap_err();
        assert!(
            runtime_error.message.contains(detail),
            "{}",
            runtime_error.message
        );
        // Existing runtime category and method-name span remain unchanged.
        assert!(runtime_error.message.contains("ClassError"));
        assert_eq!(
            &source[runtime_error.span.start..runtime_error.span.end],
            "send"
        );
    }
}

#[test]
fn local_contracts_cover_hoisting_multiple_interfaces_and_inherited_overrides() {
    for (source, detail) in [
        (
            "class C implements I {} interface I {function missing();}",
            "must implement I->missing",
        ),
        (
            "interface I {} class C implements I, I {}",
            "duplicate implemented interface I",
        ),
        (
            "class I {} class C implements I {}",
            "expected an interface, found a class",
        ),
        (
            "interface I {function f():int;} class Base extends Error implements I {function f():int{return 1;}} class Child extends Base {function f():string{return 'bad';}}",
            "method Child->f does not match interface I",
        ),
    ] {
        let errors = pipeline::check(source).unwrap_err();
        assert!(
            errors
                .iter()
                .any(|e| e.code == "E0311" && e.message.contains(detail)),
            "{errors:?}"
        );
    }
    for source in [
        "class C implements I {function send($different:int=42,...$tail:string):int{return $different;}} interface I {function send($x:int=never(),...$rest:string):int;}",
        "interface I {function f():int;} interface J {function f():int;} class C implements I,J {function f():int{return 1;}}",
        "interface I {function f():int;} class Base extends Error implements I {function f():int{return 1;}} class Child extends Base {}",
        "class User{} interface I {function f($x:User):User;} class C implements I {function f($other:User):User{return $other;}}",
    ] {
        pipeline::check(source).unwrap_or_else(|errors| panic!("{source}: {errors:?}"));
        Runtime::new()
            .execute_source(source, &mut Vec::new())
            .unwrap();
    }
}

#[test]
fn unresolved_modules_and_ancestry_stay_dynamic_without_loading_files() {
    for source in [
        "require 'not-present.scripta' as Contracts; class C implements Contracts::I {}",
        "require 'not-present.scripta'; class C implements Imported {}",
        "interface I {function f();} class C extends Imported::Base implements I {}",
        "require 'missing-a' as A; require 'missing-b' as B; interface I {function f($x:A::User):A::User;} class C implements I {function f($x:B::User):B::User{return $x;}}",
        "interface I {function f($x:UnknownA);} class C implements I {function f($x:UnknownB){}}",
    ] {
        pipeline::check(source).unwrap_or_else(|errors| panic!("{source}: {errors:?}"));
    }
    // Unknown nominal types do not hide a definite signature-shape mismatch.
    let errors = pipeline::check("interface I {function f($x:A::User=never());} class C implements I {function f($x:B::User){}}").unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| e.code == "E0311" && e.message.contains("must be optional"))
    );
}

#[test]
fn static_and_runtime_contract_decisions_agree_for_known_signature_shapes() {
    let annotations = ["", ":int", ":string"];
    for expected in annotations {
        for actual in annotations {
            for expected_optional in [false, true] {
                for actual_optional in [false, true] {
                    let default = |optional: bool, annotation: &str| {
                        if !optional {
                            ""
                        } else if annotation == ":string" {
                            "='x'"
                        } else {
                            "=1"
                        }
                    };
                    let source = format!(
                        "interface I{{function f($x{expected}{});}} class C implements I{{function f($renamed{actual}{}){{}}}}",
                        default(expected_optional, expected),
                        default(actual_optional, actual)
                    );
                    let static_ok = pipeline::check(&source).is_ok();
                    let runtime_ok = Runtime::new()
                        .execute_source(&source, &mut Vec::new())
                        .is_ok();
                    assert_eq!(static_ok, runtime_ok, "{source}");
                    assert_eq!(
                        static_ok,
                        expected == actual && expected_optional == actual_optional
                    );
                }
            }
        }
    }
}

#[test]
fn nominal_type_identity_distinguishes_local_types_and_defers_import_aliases() {
    let errors = pipeline::check(
        "class A{}class B{}interface I{function f($x:A);}class C implements I{function f($x:B){}}",
    )
    .unwrap_err();
    assert!(
        errors
            .iter()
            .any(|e| e.code == "E0311" && e.message.contains("requires A, got B"))
    );
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("models.scripta"), "class User {}").unwrap();
    std::fs::write(directory.path().join("other.scripta"), "class User {}").unwrap();
    for (second_module, accepted) in [("models.scripta", true), ("other.scripta", false)] {
        let source = format!(
            "require 'models.scripta' as A; require '{second_module}' as B; interface I{{function f($x:A::User):A::User;}}class C implements I{{function f($x:B::User):B::User{{return $x;}}}}$result=(new C())->f(new A::User());"
        );
        pipeline::check(&source).unwrap();
        let mut runtime = Runtime::with_options(scr_runtime::RuntimeOptions {
            context: scr_runtime::ContextOptions {
                working_directory: directory.path().into(),
                ..Default::default()
            },
            ..Default::default()
        });
        let result = runtime.execute_source(&source, &mut Vec::new());
        assert_eq!(result.is_ok(), accepted, "{result:?}");
        if let Err(error) = result {
            assert!(error.message.contains("does not match interface"));
        }
    }
}

#[test]
fn cli_contract_diagnostics_keep_lf_crlf_locations_without_execution() {
    use std::{fs, process::Command};
    let directory = tempfile::tempdir().unwrap();
    for (name, source) in [
        ("lf.scripta", b"echo 'never-run';\ninterface I {function send($x:int);}\nclass C implements I {function send($value:string){}}\n".as_slice()),
        ("crlf.scripta", b"echo 'never-run';\r\ninterface I {function send($x:int);}\r\nclass C implements I {function send($value:string){}}\r\n".as_slice()),
    ] {
        let path = directory.path().join(name);
        fs::write(&path, source).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_scripta")).arg("check").arg(&path).output().unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let errors = String::from_utf8(output.stderr).unwrap();
        assert!(errors.contains("E0311"), "{errors}");
        assert!(errors.contains(":3:"), "{errors}");
        assert!(errors.contains("parameter 1 ($value) requires int, got string"), "{errors}");
    }
}
