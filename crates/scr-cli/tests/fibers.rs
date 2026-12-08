use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

fn launch(dir: &Path, executable: &str, arguments: &[&str], input: Option<&str>) -> Output {
    let config = dir.join("scripta.ini");
    fs::write(&config, "[scripta]\nschema_version=1\n").unwrap();
    let mut command = Command::new(executable);
    command
        .current_dir(dir)
        .arg(format!("--config={}", config.display()))
        .args(arguments);
    if let Some(input) = input {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    } else {
        command.output().unwrap()
    }
}

#[test]
fn opt_in_availability_and_script_argument_boundaries() {
    let dir = tempfile::tempdir().unwrap();
    let output = launch(
        dir.path(),
        env!("CARGO_BIN_EXE_scripta"),
        &["run", "--experimental-fibers", "missing.scripta"],
        None,
    );
    if cfg!(feature = "experimental-fibers") {
        assert_eq!(output.status.code(), Some(1));
    } else {
        assert_eq!(output.status.code(), Some(2));
        assert!(
            String::from_utf8_lossy(&output.stderr)
                .contains("built with --features experimental-fibers")
        );
    }
    fs::write(dir.path().join("args.scripta"), "echo Cli::arg(0);").unwrap();
    let output = launch(
        dir.path(),
        env!("CARGO_BIN_EXE_scripta"),
        &["run", "args.scripta", "--experimental-fibers"],
        None,
    );
    assert!(output.status.success());
    assert_eq!(output.stdout, b"--experimental-fibers");
    fs::write(dir.path().join("--experimental-fibers"), "echo 'literal';").unwrap();
    let output = launch(
        dir.path(),
        env!("CARGO_BIN_EXE_scripta"),
        &["run", "--", "--experimental-fibers"],
        None,
    );
    assert!(output.status.success());
    assert_eq!(output.stdout, b"literal");
    fs::write(
        dir.path().join("not-enabled.scripta"),
        "Fiber::suspend(null);",
    )
    .unwrap();
    let output = launch(
        dir.path(),
        env!("CARGO_BIN_EXE_scripta"),
        &["run", "not-enabled.scripta"],
        None,
    );
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("Fiber::suspend"));
}

#[cfg(feature = "experimental-fibers")]
#[test]
fn examples_format_check_and_run_with_both_command_names() {
    let dir = tempfile::tempdir().unwrap();
    for (file, expected) in [
        ("lifecycle.scripta", "suspended: 7\ncompleted: 42\n"),
        (
            "errors.scripta",
            "ArithmeticError: division by zero\nanswer: 7\nstatus: failed\n",
        ),
        (
            "cancellation.scripta",
            "status: cancelled\nclosed handle rejected\n",
        ),
    ] {
        let source = fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../examples/fibers")
                .join(file),
        )
        .unwrap();
        for newline in ["\n", "\r\n"] {
            fs::write(dir.path().join(file), source.replace('\n', newline)).unwrap();
            for exe in [env!("CARGO_BIN_EXE_scripta"), env!("CARGO_BIN_EXE_scr")] {
                let check = launch(
                    dir.path(),
                    exe,
                    &["check", "--experimental-fibers", file],
                    None,
                );
                assert!(
                    check.status.success(),
                    "{}",
                    String::from_utf8_lossy(&check.stderr)
                );
                let run = launch(
                    dir.path(),
                    exe,
                    &["run", "--experimental-fibers", file],
                    None,
                );
                assert!(
                    run.status.success(),
                    "{}",
                    String::from_utf8_lossy(&run.stderr)
                );
                assert_eq!(run.stdout, expected.as_bytes());
            }
        }
        fs::write(dir.path().join(file), &source).unwrap();
        let formatted = launch(
            dir.path(),
            env!("CARGO_BIN_EXE_scripta"),
            &["fmt", "--check", file],
            None,
        );
        assert!(
            formatted.status.success(),
            "{}",
            String::from_utf8_lossy(&formatted.stderr)
        );
    }
}

#[cfg(feature = "experimental-fibers")]
#[test]
fn stdin_include_exit_and_runtime_error_diagnostics() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("helper.scripta"),
        "function task(){Fiber::suspend(7);return 42;}",
    )
    .unwrap();
    let output = launch(
        dir.path(),
        env!("CARGO_BIN_EXE_scripta"),
        &["run", "--experimental-fibers", "-"],
        Some(
            "require 'helper.scripta';$f=Fiber::create(task);Fiber::start($f,[]);$event=Fiber::resume($f,null);echo str($event[1]).':'.str(Cli::readLine());Fiber::close($f);",
        ),
    );
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"42:null");
    for code in [0, 7] {
        let source = format!(
            "function task(){{exit {code};}}$f=Fiber::create(task);Fiber::start($f,[]);echo 'unreachable';"
        );
        let output = launch(
            dir.path(),
            env!("CARGO_BIN_EXE_scripta"),
            &["run", "--experimental-fibers", "-"],
            Some(&source),
        );
        assert_eq!(output.status.code(), Some(code));
        assert!(output.stdout.is_empty());
    }
    fs::write(dir.path().join("failure.scripta"),"function task(){Fiber::suspend(1);return 1/0;}\n$f=Fiber::create(task);Fiber::start($f,[]);Fiber::resume($f,null);").unwrap();
    let output = launch(
        dir.path(),
        env!("CARGO_BIN_EXE_scripta"),
        &["run", "--experimental-fibers", "failure.scripta"],
        None,
    );
    assert_eq!(output.status.code(), Some(1));
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("failure.scripta:1:"));
    assert!(error.contains("ArithmeticError"));
    assert!(error.contains("task"));
}

#[cfg(feature = "experimental-fibers")]
#[test]
fn checking_is_nonexecuting_and_rejects_known_bad_arguments() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("check.scripta"),
        "File::write('should-not-exist','bad');Fiber::start(7,[]);",
    )
    .unwrap();
    let result = launch(
        dir.path(),
        env!("CARGO_BIN_EXE_scripta"),
        &["check", "--experimental-fibers", "check.scripta"],
        None,
    );
    assert_eq!(result.status.code(), Some(1));
    assert!(!dir.path().join("should-not-exist").exists());
    assert!(String::from_utf8_lossy(&result.stderr).contains("Fiber"));
    let duplicate = launch(
        dir.path(),
        env!("CARGO_BIN_EXE_scripta"),
        &[
            "run",
            "--experimental-fibers",
            "--experimental-fibers",
            "check.scripta",
        ],
        None,
    );
    assert_eq!(duplicate.status.code(), Some(2));
}

#[cfg(feature = "experimental-fibers")]
#[test]
fn instruction_limits_still_bound_resumed_tasks() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("scripta.ini"),
        "[scripta]\nschema_version=1\n",
    )
    .unwrap();
    fs::write(dir.path().join("loop.scripta"),"function task(){while(true){Fiber::suspend(null);}}$f=Fiber::create(task);Fiber::start($f,[]);while(true){Fiber::resume($f,null);}").unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_scripta"))
        .current_dir(dir.path())
        .args([
            "--config=scripta.ini",
            "run",
            "--experimental-fibers",
            "loop.scripta",
        ])
        .env("SCR_MAX_STEPS", "500")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("instruction limit"));
}
