use scr_cli::{formatter, pipeline};
use std::process::Command;

fn run(source: &str, expected: &str) {
    pipeline::check(source).unwrap();
    let mut output = Vec::new();
    pipeline::run(source, &mut output).unwrap();
    assert_eq!(output, expected.as_bytes());
}

#[test]
fn constructor_injection_accepts_interfaces_and_keeps_referenced_objects_mutable() {
    run(
        r#"
        interface Store { function add(): int; }
        class Memory implements Store {
            $count: int = 0;
            function add(): int { $this->count += 1; return $this->count; }
        }
        class Service {
            private readonly $store: Store;
            readonly $name;
            function __construct($store: Store) {
                $field = "store"; $this->$field = $store;
                $this->{"name"} = "service";
            }
            function add(): int { return $this->store->add(); }
            function replace($store: Store) { $this->store = $store; }
        }
        $memory = new Memory(); $service = new Service($memory);
        echo str($service->add()) . ':' . str($service->add()) . ':' . $service->name;
        $caught = 0;
        try { $service->replace(new Memory()); } catch (PropertyError $e) { $caught += 1; }
        try { $service->store; } catch (PropertyError $e) { $caught += 1; }
        echo ':' . str($caught) . ':' . str($memory->count);
        "#,
        "1:2:service:2:2",
    );
}

#[test]
fn defaults_null_and_successful_constructor_writes_are_permanently_initialized() {
    run(
        r#"
        class Box {
            readonly $value: int;
            readonly $empty = null;
            readonly $fixed: int = 9;
            $caught: int = 0;
            function __construct($bad) {
                try { $this->value = $bad; } catch (TypeError $e) { $this->caught += 1; }
                $this->value = 4;
                try { $this->value = 5; } catch (PropertyError $e) { $this->caught += 1; }
                try { $this->empty = 1; } catch (PropertyError $e) { $this->caught += 1; }
                try { $this->fixed = 1; } catch (PropertyError $e) { $this->caught += 1; }
            }
        }
        $box = new Box("bad");
        echo str($box->value) . ':' . str($box->empty == null) . ':' . str($box->fixed) . ':' . str($box->caught);
        "#,
        "4:true:9:4",
    );
}

#[test]
fn readonly_writes_reject_dynamic_compound_and_collection_updates_after_warmup() {
    run(
        r#"
        class Box {
            readonly $value: int = 7;
            readonly $items: list = [1];
            readonly $map: map = ["a" => 1];
            function read(): int { return $this->value; }
            function change() { $this->value += 1; }
            function loop() { for ($i = 0; $i < 2; $i += 1) { $this->value += 1; } }
            function append() { $this->items[] = 2; }
        }
        $o = new Box(); $caught = 0;
        for ($i = 0; $i < 100; $i += 1) { $o->read(); }
        try { $o->value = 8; } catch (PropertyError $e) { $caught += 1; }
        try { $o->value += 1; } catch (PropertyError $e) { $caught += 1; }
        $field = "value";
        try { $o->$field = 8; } catch (PropertyError $e) { $caught += 1; }
        try { $o->{$field} += 1; } catch (PropertyError $e) { $caught += 1; }
        try { $o->items[0] = 2; } catch (PropertyError $e) { $caught += 1; }
        try { $o->items[] = 2; } catch (PropertyError $e) { $caught += 1; }
        try { $o->map["a"] = 2; } catch (PropertyError $e) { $caught += 1; }
        try { $o->change(); } catch (PropertyError $e) { $caught += 1; }
        try { $o->loop(); } catch (PropertyError $e) { $caught += 1; }
        try { $o->append(); } catch (PropertyError $e) { $caught += 1; }
        $copy = $o->items; $copy[] = 3;
        echo str($caught) . ':' . str($o->value) . ':' . str($o->items[0]) . ':' . str(len($o->items)) . ':' . str($o->map["a"]) . ':' . str(len($copy));
        "#,
        "10:7:1:1:1:2",
    );
}

#[test]
fn initialization_is_not_granted_to_helpers_closures_callbacks_or_peer_instances() {
    run(
        r#"
        class Box {
            readonly $value: int;
            $caught: int = 0;
            $later;
            function write() { $this->value = 10; }
            function __construct($peer, $callback: callable) {
                try { $this->write(); } catch (PropertyError $e) { $this->caught += 1; }
                $f = function () { $this->value = 20; };
                try { $f(); } catch (PropertyError $e) { $this->caught += 1; }
                try { $callback($this); } catch (PropertyError $e) { $this->caught += 1; }
                if ($peer != null) {
                    try { $peer->value = 30; } catch (PropertyError $e) { $this->caught += 1; }
                }
                $this->later = $f;
                if ($peer != null) { $this->value = 4; }
            }
        }
        $outside = function ($o) { $o->value = 40; };
        $first = new Box(null, $outside); $second = new Box($first, $outside);
        $caught = 0;
        try { $first->value; } catch (PropertyError $e) { $caught += 1; }
        try { $first->value = 50; } catch (PropertyError $e) { $caught += 1; }
        try { $first->__construct($second, $outside); } catch (PropertyError $e) { $caught += 1; }
        try { $first->later(); } catch (PropertyError $e) { $caught += 1; }
        echo str($first->caught) . ':' . str($second->caught) . ':' . str($second->value) . ':' . str($caught);
        "#,
        "7:4:4:4",
    );
}

#[test]
fn inherited_exception_constructors_keep_only_the_declaring_classes_initialization_access() {
    run(
        r#"
        class BaseError extends Error {
            readonly $number: int;
            function __construct($message: string) { $this->number = 7; }
        }
        class InheritedError extends BaseError {}
        class OwnError extends BaseError {
            readonly $own: int;
            function __construct($message: string) {
                $this->own = 9;
                $this->number = 9;
            }
        }
        $error = new InheritedError("message"); $caught = 0;
        try { $error->number = 1; } catch (PropertyError $e) { $caught += 1; }
        try { new OwnError("message"); } catch (PropertyError $e) { $caught += 1; }
        echo str($error->number) . ':' . str($caught);
        "#,
        "7:2",
    );
}

#[test]
fn nested_constructors_and_defaults_restore_the_outer_initialization_context() {
    run(
        r#"
        class Inner {
            readonly $value: int;
            function __construct() { $this->value = 8; }
        }
        class Defaults { readonly $inner = new Inner(); }
        class Outer {
            readonly $inner: Inner;
            readonly $value: int;
            readonly $callback = function (): int { return 3; };
            function __construct() {
                $nested = new Defaults();
                $this->inner = $nested->inner;
                $this->value = 2;
            }
        }
        $o = new Outer();
        echo str($o->inner->value) . ':' . str($o->value) . ':' . str($o->callback());
        class Guard {
            readonly $value: int;
            function __construct($arg = ($this->value = 1)) { $this->value = 2; }
        }
        $caught = false;
        try { new Guard(); } catch (PropertyError $e) { $caught = true; }
        $good = new Guard(null);
        echo ':' . str($caught) . ':' . str($good->value);
        "#,
        "8:2:3:true:2",
    );
}

#[test]
fn included_code_cannot_initialize_a_readonly_field_and_constructor_access_is_restored() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("outside.scripta");
    std::fs::write(&path, "$this->value = 99;").unwrap();
    run(
        &format!(
            "class Box {{ readonly $value: int; $caught = false; function __construct($path: string) {{ try {{ require $path; }} catch (PropertyError $e) {{ $this->caught = true; }} $this->value = 3; }} }} $o = new Box({:?}); echo str($o->caught) . ':' . str($o->value);",
            path.to_string_lossy()
        ),
        "true:3",
    );
}

#[test]
fn modifiers_format_in_both_orders_and_reject_duplicates_and_nonfield_uses() {
    for modifiers in ["private readonly", "readonly private", "readonly"] {
        let source = format!(
            "class Box{{{modifiers} $value:int=1;$readonly=2;function read():int{{return $this->value;}}}}$o=new Box();echo str($o->read()) . ':' . str($o->readonly);"
        );
        for newline in ["\n", "\r\n"] {
            let formatted =
                formatter::format(&source.replace(';', &format!(";{newline}"))).unwrap();
            assert!(
                formatted.contains(&format!("    {modifiers} $value: int = 1;")),
                "{formatted}"
            );
            assert_eq!(formatter::format(&formatted).unwrap(), formatted);
            run(&formatted, "1:2");
        }
    }
    for bad in [
        "class C { readonly readonly $x; }",
        "class C { private readonly private $x; }",
        "class C { readonly function f() {} }",
        "interface I { readonly $x; }",
        "readonly $x = 1;",
    ] {
        assert!(pipeline::check(bad).is_err(), "{bad}");
    }
}

#[test]
fn denied_writes_keep_rhs_effects_and_exact_diagnostics_for_lf_and_crlf() {
    run(
        "class C { readonly $value = 1; } $o = new C(); $effect = 0; try { $o->value = ($effect = 2); } catch (PropertyError $e) {} echo str($effect) . ':' . str($o->value);",
        "2:1",
    );
    for bytes in [
        &b"class C { readonly $value = 1; }\n$o = new C();\n$o->value = 2;\n"[..],
        &b"class C { readonly $value = 1; }\r\n$o = new C();\r\n$o->value = 2;\r\n"[..],
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("readonly.scripta");
        std::fs::write(&path, bytes).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_scripta"))
            .arg("run")
            .arg(&path)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let error = String::from_utf8(output.stderr).unwrap();
        assert!(error.contains("field value is readonly"), "{error}");
        assert!(error.contains("readonly.scripta:3:1"), "{error}");
    }
}
