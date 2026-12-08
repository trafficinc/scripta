use scr_cli::{formatter, pipeline};
use std::{fs, process::Command};

#[test]
fn construction_formats_checks_and_runs_with_lf_and_crlf() {
    let source = "class Data{$name:string;$tags:list=[];}class Service{private readonly $data:Data;function __construct($data:Data){$this->data=$data;}function read():string{return $this->data->name;}}$service=new Service(data:new Data{name:'Ada',tags:['developer'],});echo $service->read();";
    for source in [source.to_owned(), source.replace(';', ";\r\n")] {
        let formatted = formatter::format(&source).unwrap();
        assert_eq!(formatter::format(&formatted).unwrap(), formatted);
        assert!(
            formatted.contains("new Service(data: new Data {"),
            "{formatted}"
        );
        pipeline::check(&formatted).unwrap();
        let mut output = Vec::new();
        pipeline::run(&formatted, &mut output).unwrap();
        assert_eq!(output, b"Ada");
    }
}

#[test]
fn imported_construction_uses_lexical_field_and_parameter_types() {
    let directory = tempfile::tempdir().unwrap();
    fs::write(directory.path().join("models.scripta"), "class Data { readonly $name: string; } class Service { readonly $data: Data; function __construct($data: Data) { $this->data = $data; } }").unwrap();
    fs::write(
        directory.path().join("other.scripta"),
        "class Data { readonly $name: string; }",
    )
    .unwrap();
    for (expression, expected) in [
        (
            "new Models::Service(data: new Models::Data { name: 'Ada' })",
            Some("Ada"),
        ),
        (
            "new Models::Service(data: new Other::Data { name: 'Ada' })",
            None,
        ),
    ] {
        let source = format!(
            "require 'models.scripta' as Models; require 'other.scripta' as Other; $service = {expression}; echo $service->data->name;"
        );
        let script = directory.path().join("main.scripta");
        fs::write(&script, source).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_scripta"))
            .current_dir(directory.path())
            .arg("run")
            .arg(&script)
            .output()
            .unwrap();
        if let Some(expected) = expected {
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(output.stdout, expected.as_bytes());
        } else {
            assert!(!output.status.success());
            assert!(String::from_utf8_lossy(&output.stderr).contains("TypeError"));
        }
    }
}

#[test]
fn check_reports_label_spans_without_running_effects_for_both_line_endings() {
    for bytes in [
        &b"class Service { function __construct($value: int) {} }\nnew Service(unknown: File::write('effect', 'bad'));\n"[..],
        &b"class Service { function __construct($value: int) {} }\r\nnew Service(unknown: File::write('effect', 'bad'));\r\n"[..],
    ] {
        let directory = tempfile::tempdir().unwrap();
        let script = directory.path().join("main.scripta");
        fs::write(&script, bytes).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_scripta")).current_dir(directory.path()).arg("check").arg(&script).output().unwrap();
        assert!(!output.status.success());
        assert!(!directory.path().join("effect").exists());
        let stderr = String::from_utf8(output.stderr).unwrap();
        assert!(stderr.contains("unknown constructor argument"), "{stderr}");
        assert!(stderr.contains("error[E0310]"), "{stderr}");
    }
}

#[test]
fn imported_initializer_type_errors_point_to_the_callers_value() {
    let directory = tempfile::tempdir().unwrap();
    fs::write(
        directory.path().join("models.scripta"),
        "class Data { readonly $name: string; }",
    )
    .unwrap();
    let script = directory.path().join("main.scripta");
    fs::write(
        &script,
        "require 'models.scripta' as Models;\nnew Models::Data { name: 1 };\n",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_scripta"))
        .current_dir(directory.path())
        .arg("run")
        .arg(&script)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr
            .lines()
            .find(|line| line.trim_start().starts_with("-->"))
            .unwrap()
            .contains("main.scripta:2:26"),
        "{stderr}"
    );
}
