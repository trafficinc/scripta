use scr_cli::{formatter, pipeline};
use std::process::Command;

#[test]
fn checks_dynamic_name_types_and_literal_contracts_without_inventing_unknown_signatures() {
    for (source, message) in [
        ("$o->{123};", "dynamic member name requires string"),
        (
            "$name = 1; $o->$name();",
            "dynamic member name requires string",
        ),
        (
            "class Box { $n: int; } $o = new Box(); $o->{'n'} = 'bad';",
            "field assignment requires int",
        ),
        (
            "interface I { function save($n: int): string; } function f($o: I) { $o->{'save'}('bad'); }",
            "argument 1 requires int",
        ),
        (
            "class Box { function save(): string { return 'ok'; } } $o = new Box(); $o->{'save'}() + 1;",
            "incompatible operands",
        ),
        ("$o->{(function ($x, $x) {})};", "duplicate parameter"),
    ] {
        let errors = pipeline::check(source).unwrap_err();
        assert!(
            errors.iter().any(|e| e.message.contains(message)),
            "{source}: {errors:?}"
        );
    }
    for source in [
        "$o->$unknown('bad');",
        "$name = 'save'; $o->$name('bad');",
        "$o->{$config[0]}();",
    ] {
        pipeline::check(source).unwrap();
    }
}

#[test]
fn formatter_keeps_member_braces_inline_and_preserves_nested_function_layout() {
    let source = "$o->$method();$o->{ $prefix.'Name' }[0] = 1;$o->{(function(){return 'name';})()} += 2;echo \"{$o->$field}\";";
    let expected = "$o->$method();\n$o->{$prefix . 'Name'}[0] = 1;\n$o->{(function () {\n    return 'name';\n})()} += 2;\necho \"{$o->$field}\";\n";
    for source in [source.to_owned(), source.replace(';', ";\r\n")] {
        let formatted = formatter::format(&source).unwrap();
        assert_eq!(formatted, expected);
        assert_eq!(formatter::format(&formatted).unwrap(), formatted);
    }
}

#[test]
fn dynamic_name_closures_and_interpolation_are_checked_and_executed() {
    let source = "class Box { $name: string = 'Ada'; } function f(): string { $x = 1; $o = new Box(); $member = function (): string { $x = 'changed'; return 'name'; }; $value = $o->{$member()}; $field = 'name'; return $x . ':' . \"{$o->$field}\"; } echo f();";
    pipeline::check(source).unwrap();
    let mut output = Vec::new();
    pipeline::run(source, &mut output).unwrap();
    assert_eq!(output, b"changed:Ada");
}

#[test]
fn cli_reports_exact_name_spans_for_lf_and_crlf_without_running_effects() {
    for bytes in [
        &b"File::write('effect', 'bad');\n$o->{123};\n"[..],
        &b"File::write('effect', 'bad');\r\n$o->{123};\r\n"[..],
    ] {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("dynamic.scripta");
        std::fs::write(&file, bytes).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_scripta"))
            .current_dir(dir.path())
            .arg("check")
            .arg(&file)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty());
        assert!(!dir.path().join("effect").exists());
        let stderr = String::from_utf8(result.stderr).unwrap();
        assert!(stderr.contains("error[E0310]"), "{stderr}");
        assert!(stderr.contains("dynamic.scripta:2:6"), "{stderr}");
    }
}
