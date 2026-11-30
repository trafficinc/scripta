use scr_cli::{formatter, pipeline};
use std::process::Command;

#[test]
fn switch_formatter_indents_labels_bodies_comments_and_nested_blocks() {
    let source = "switch($x){case 1,2:// chosen\necho 'ok';if(true){echo 'nested';}case 3:default:echo 'other';}";
    let expected = "switch ($x) {\n    case 1, 2: // chosen\n        echo 'ok';\n        if (true) {\n            echo 'nested';\n        }\n    case 3:\n    default:\n        echo 'other';\n}\n";
    for source in [source.to_owned(), source.replace('\n', "\r\n")] {
        let formatted = formatter::format(&source).unwrap();
        assert_eq!(formatted, expected);
        assert_eq!(formatter::format(&formatted).unwrap(), formatted);
    }
}

#[test]
fn switch_checks_cases_scopes_defaults_and_break_paths() {
    for source in [
        "function f($x: int): int { switch ($x) { case 1, 2: return 3; default: return 4; } }",
        "function f($x: int): int { switch ($x) { case 1: break; default: return 4; } return 5; }",
        "function f($x: int): int { switch ($x) { case 1: try { break; } finally { return 7; } default: return 4; } }",
        "function f($x: int): int { switch ($x) { case 1: if (false) break; return 3; default: return 4; } }",
        "function f(): int { while (true) { switch (1) { case 1: break; } } }",
        "$x = 1; switch ($unknown) { case 1: $x = 'changed'; break; } echo str($x);",
        "$x = 1; switch ($unknown) { case ($x = 'changed'), 1: break; } echo str($x);",
        "switch (1) { case '1': echo 'strict'; default: echo 'ok'; }",
        "switch (1) { case 1: function local() {} case 2: function local() {} }",
        "function f($x: int): int { switch ($x) { default: while (true) { break; } return 1; } }",
    ] {
        pipeline::check(source).unwrap_or_else(|e| panic!("{source}: {e:?}"));
    }
    for (source, message) in [
        (
            "function f($x: int): int { switch ($x) { case 1: return 3; } }",
            "return requires int, got null",
        ),
        (
            "function f($x: int): int { switch ($x) { default: break; } }",
            "return requires int, got null",
        ),
        ("switch (1) { case 1: len(123); }", "argument 1"),
        ("switch (1) { case len(123): break; }", "argument 1"),
        (
            "switch (1) { case 1: function local() {} function local() {} }",
            "duplicate function",
        ),
        (
            "switch (1) { case 1: $f = function ($x, $x) {}; }",
            "duplicate parameter",
        ),
        (
            "function f($n: int): int { switch ($n) { default: return 'bad'; } }",
            "return requires int, got string",
        ),
    ] {
        let errors = pipeline::check(source).unwrap_err();
        assert!(
            errors.iter().any(|e| e.message.contains(message)),
            "{source}: {errors:?}"
        );
    }
}

#[test]
fn switch_capture_writes_are_not_inferred_as_stale_values() {
    let source = "function f(): string { $x = 1; $change = function () { switch (1) { default: $x = 'changed'; } }; $change(); return $x; } echo f();";
    pipeline::check(source).unwrap();
    let mut output = Vec::new();
    pipeline::run(source, &mut output).unwrap();
    assert_eq!(output, b"changed");
}

#[test]
fn switch_keywords_remain_valid_property_names() {
    let source = "class C { $switch = 1; $case = 2; $default = 3; } $c = new C(); echo str($c->switch + $c->case + $c->default);";
    pipeline::check(source).unwrap();
    let mut output = Vec::new();
    pipeline::run(source, &mut output).unwrap();
    assert_eq!(output, b"6");
    let formatted = formatter::format(source).unwrap();
    assert_eq!(formatter::format(&formatted).unwrap(), formatted);
}

#[test]
fn cli_reports_switch_errors_for_exact_lf_and_crlf_fixtures_without_execution() {
    for bytes in [
        &b"File::write('effect', 'bad');\nswitch (1) {\ndefault:\ndefault:\n}\n"[..],
        &b"File::write('effect', 'bad');\r\nswitch (1) {\r\ndefault:\r\ndefault:\r\n}\r\n"[..],
    ] {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("switch.scripta");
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
        assert!(stderr.contains("duplicate default arm"), "{stderr}");
        assert!(stderr.contains("switch.scripta:4:1"), "{stderr}");
    }
}
