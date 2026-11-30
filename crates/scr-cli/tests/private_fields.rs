use scr_cli::{formatter, pipeline};
use std::process::Command;

fn run(source: &str, expected: &str) {
    pipeline::check(source).unwrap();
    let mut output = Vec::new();
    pipeline::run(source, &mut output).unwrap();
    assert_eq!(output, expected.as_bytes());
}

#[test]
fn private_fields_allow_declaring_class_instances_dynamic_access_and_escaping_closures() {
    run(
        r#"
        class Account {
            private $balance: int = 0;
            private $items: list = [];
            function add($n: int): int { $this->balance += $n; return $this->balance; }
            function copy($other: Account): int { return $other->balance; }
            function reader(): callable { return function (): int { $field = "balance"; return $this->$field; }; }
            function append() { $field = "items"; $this->$field[] = 7; }
            function size(): int { return len($this->items); }
        }
        $a = new Account(); $b = new Account();
        for ($i = 0; $i < 100; $i += 1) { $a->add(1); }
        $read = $a->reader(); $a->append();
        echo str($b->copy($a)) . ":" . str($read()) . ":" . str($a->size());
    "#,
        "100:100:1",
    );
}

#[test]
fn external_reads_writes_compounds_indexes_and_callable_fields_are_denied_after_warmup() {
    run(
        r#"
        class Box {
            private $secret: int = 7;
            private $values: list = [1];
            private $callback = function (): int { return 9; };
            private $unset: string;
            function read(): int { return $this->secret; }
            function write($n: int) { $this->secret = $n; }
        }
        $o = new Box(); $caught = 0;
        for ($i = 0; $i < 100; $i += 1) { $o->read(); $o->write(7); }
        try { $o->secret; } catch (PropertyError $e) { $caught += 1; }
        try { $o->secret = 8; } catch (PropertyError $e) { $caught += 1; }
        try { $o->secret += 1; } catch (PropertyError $e) { $caught += 1; }
        try { $o->values[0] = 2; } catch (PropertyError $e) { $caught += 1; }
        try { $o->values[] = 3; } catch (PropertyError $e) { $caught += 1; }
        try { $o->callback(); } catch (PropertyError $e) { $caught += 1; }
        try { $o->unset; } catch (PropertyError $e) { $caught += 1; }
        $field = "secret";
        try { $o->$field; } catch (PropertyError $e) { $caught += 1; }
        try { $o->$field = 8; } catch (PropertyError $e) { $caught += 1; }
        try { $o->{"callback"}(); } catch (PropertyError $e) { $caught += 1; }
        echo str($caught) . ":" . str($o->read());
    "#,
        "10:7",
    );
}

#[test]
fn caller_privileges_do_not_leak_into_external_callbacks_or_global_functions() {
    run(
        r#"
        class Vault {
            private $value: int = 5;
            function apply($callback: callable): int { return $callback($this); }
            function global(): int { return outsider($this); }
            function get(): int { return $this->value; }
        }
        function outsider($v: Vault): int { return $v->value; }
        $v = new Vault(); $caught = 0;
        $outside = function ($o: Vault): int { return $o->{"value"}; };
        try { $v->apply($outside); } catch (PropertyError $e) { $caught += 1; }
        try { $v->global(); } catch (PropertyError $e) { $caught += 1; }
        echo str($caught) . ":" . str($v->get());
    "#,
        "2:5",
    );
}

#[test]
fn exception_subclasses_do_not_gain_base_private_access_but_inherited_methods_keep_it() {
    run(
        r#"
        class ParentError extends Error {
            private $secret: int = 12;
            function read(): int { return $this->secret; }
        }
        class ChildError extends ParentError { function steal(): int { return $this->secret; } }
        $e = new ChildError("message");
        $caught = false;
        try { $e->steal(); } catch (PropertyError $error) { $caught = true; }
        echo str($e->read()) . ":" . str($caught);
    "#,
        "12:true",
    );
}

#[test]
fn private_field_syntax_and_formatting_preserve_spans_and_keyword_property_names() {
    let source = "class Box{private $value:int=1;$private=2;function read():int{return $this->value;}}$b=new Box();echo str($b->private);";
    let expected = "class Box {\n    private $value: int = 1;\n    $private = 2;\n    function read(): int {\n        return $this->value;\n    }\n}\n$b = new Box();\necho str($b->private);\n";
    for newline in ["\n", "\r\n"] {
        let formatted = formatter::format(&source.replace(';', &format!(";{newline}"))).unwrap();
        assert_eq!(formatted, expected);
        assert_eq!(formatter::format(&formatted).unwrap(), formatted);
        run(&formatted, "2");
    }
    for bad in [
        "class C { private function f() {} }",
        "class C { private private $x; }",
        "private $x = 1;",
        "interface I { private $x; }",
    ] {
        assert!(pipeline::check(bad).is_err(), "{bad}");
    }
}

#[test]
fn failed_type_checks_preserve_private_values_and_access_restores_after_throw() {
    run(
        r#"
        class Box {
            private $value: int = 3;
            function fail($bad) { $this->value = $bad; }
            function read(): int { return $this->value; }
        }
        $b = new Box(); $caught = 0;
        try { $b->fail("bad"); } catch (TypeError $e) { $caught += 1; }
        try { $b->value; } catch (PropertyError $e) { $caught += 1; }
        echo str($caught) . ":" . str($b->read());
    "#,
        "2:3",
    );
}

#[test]
fn same_named_classes_in_different_modules_do_not_share_private_access() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["a.scripta", "b.scripta"] {
        std::fs::write(dir.path().join(name), "class Vault { private $value: int = 1; function read($other): int { return $other->value; } }").unwrap();
    }
    let source = format!(
        "require {:?} as A; require {:?} as B; $a = new A::Vault(); $b = new B::Vault(); $caught = false; try {{ $a->read($b); }} catch (PropertyError $e) {{ $caught = true; }} echo str($caught) . ':' . str($a->read($a));",
        dir.path().join("a.scripta").to_string_lossy(),
        dir.path().join("b.scripta").to_string_lossy()
    );
    run(&source, "true:1");
}

#[test]
fn loaded_files_do_not_inherit_private_access_from_the_including_method() {
    let dir = tempfile::tempdir().unwrap();
    let module = dir.path().join("outside.scripta");
    std::fs::write(
        &module,
        "function read($object): int { return $object->balance; }",
    )
    .unwrap();
    for require in [
        "require $path as Outside; return Outside::read($this);",
        "require $path; return read($this);",
    ] {
        let source = format!(
            "class Vault {{ private $balance: int = 4; function load($path: string): int {{ {require} }} function get(): int {{ return $this->balance; }} }} $v = new Vault(); $caught = false; try {{ $v->load({:?}); }} catch (PropertyError $e) {{ $caught = true; }} echo str($caught) . ':' . str($v->get());",
            module.to_string_lossy()
        );
        run(&source, "true:4");
    }
    let direct = dir.path().join("direct.scripta");
    std::fs::write(&direct, "$this->balance;").unwrap();
    let source = format!(
        "class Vault {{ private $balance: int = 4; function load($path: string): list {{ $caught = false; try {{ require $path; }} catch (PropertyError $e) {{ $caught = true; }} return [$caught, $this->balance]; }} }} $v = new Vault(); $result = $v->load({:?}); echo str($result[0]) . ':' . str($result[1]);",
        direct.to_string_lossy()
    );
    run(&source, "true:4");
}

#[test]
fn private_access_diagnostics_keep_exact_lf_and_crlf_source_locations() {
    for bytes in [
        &b"class C { private $balance = 42; }\n$o = new C();\n$o->balance;\n"[..],
        &b"class C { private $balance = 42; }\r\n$o = new C();\r\n$o->balance;\r\n"[..],
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("private.scripta");
        std::fs::write(&path, bytes).unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_scripta"))
            .arg("run")
            .arg(&path)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(1));
        assert!(result.stdout.is_empty());
        let stderr = String::from_utf8(result.stderr).unwrap();
        assert!(stderr.contains("field balance is private to C"), "{stderr}");
        assert!(stderr.contains("private.scripta:3:1"), "{stderr}");
    }
}
