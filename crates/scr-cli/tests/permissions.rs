use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

fn run(root: &Path, args: &[&str], code: i32) -> Output {
    let output = Command::new(env!("CARGO_BIN_EXE_scripta"))
        .current_dir(root)
        .args(args)
        .env_remove("SCR_PACKAGE_INDEX")
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(code),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    output
}

#[test]
fn explicit_authority_and_discovered_configuration_have_distinct_effects() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("app.scripta"), "echo File::read('data');").unwrap();
    fs::write(root.join("data"), "value").unwrap();
    fs::write(root.join("scripta.toml"), "[permissions]\nread=false\n").unwrap();
    assert_eq!(run(root, &["app.scripta"], 0).stdout, b"value");
    let denied = run(
        root,
        &[
            "run",
            "--policy=scripta.toml",
            "--allow-read",
            "app.scripta",
        ],
        1,
    );
    assert!(String::from_utf8_lossy(&denied.stderr).contains("PermissionError"));
    fs::write(root.join("scripta.toml"), "[permissions]\nread=true\n").unwrap();
    assert_eq!(
        run(root, &["--policy=scripta.toml", "app.scripta"], 0).stdout,
        b"value"
    );
    fs::write(root.join("scripta.toml"), "[permissions]\nenabled=false\n").unwrap();
    assert_eq!(
        run(root, &["run", "--policy=scripta.toml", "app.scripta"], 0).stdout,
        b"value"
    );
    for flags in [
        vec!["--allow-read", "--deny-read"],
        vec!["--deny-read", "--allow-read"],
    ] {
        let mut args = vec!["run"];
        args.extend(flags);
        args.push("app.scripta");
        assert!(String::from_utf8_lossy(&run(root, &args, 1).stderr).contains("PermissionError"));
    }
}

#[test]
fn invalid_policies_abort_before_initialization_without_disclosing_source() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("app.scripta"),
        "echo 'initialized'; File::write('marker','bad');",
    )
    .unwrap();
    for policy in [
        "[permissions]\nread=[]",
        "[permissions]\nall=true",
        "[permissions]\nffi=true",
        "[permissions]\nenabled=false\nread=false",
        "[permissions]\nsys=['secret-value']",
        "[permissions]\nread='secret-value'",
        "[permissions]\nnet=['https://user:secret-value@example.com']",
    ] {
        fs::write(root.join("selected.toml"), policy).unwrap();
        for prefix in [vec!["run"], vec!["run", "-A"]] {
            let mut args = prefix;
            args.extend(["--policy=selected.toml", "app.scripta"]);
            let output = run(root, &args, 2);
            assert!(output.stdout.is_empty());
            assert!(!String::from_utf8_lossy(&output.stderr).contains("secret-value"));
            assert!(!root.join("marker").exists());
        }
    }
    for bytes in [vec![0xff], vec![b'x'; 1_048_577]] {
        fs::write(root.join("selected.toml"), bytes).unwrap();
        assert!(
            run(root, &["run", "--policy=selected.toml", "app.scripta"], 2)
                .stdout
                .is_empty()
        );
    }
    for flag in [
        "--policy=missing.toml",
        "--policy=.",
        "--allow-run=git",
        "--allow-db=inventory",
    ] {
        assert!(
            run(root, &["run", flag, "app.scripta"], 2)
                .stdout
                .is_empty()
        );
    }
    // A discovered invalid manifest also aborts, even with explicit unrestricted mode.
    fs::write(root.join("scripta.toml"), "[permissions]\nunknown=true").unwrap();
    assert!(
        run(root, &["run", "-A", "app.scripta"], 1)
            .stdout
            .is_empty()
    );
    assert!(!root.join("marker").exists());
}

#[test]
fn prefix_boundaries_stdin_and_legacy_binary_preserve_script_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let source = "foreach (Cli::args() as $arg) { echo $arg . '|'; }";
    fs::write(root.join("app.scripta"), source).unwrap();
    for args in [
        vec![
            "run",
            "-A",
            "app.scripta",
            "--deny-read",
            "--",
            "--policy=script-data",
        ],
        vec![
            "-A",
            "app.scripta",
            "--deny-read",
            "--",
            "--policy=script-data",
        ],
        vec![
            "run",
            "-A",
            "--",
            "app.scripta",
            "--deny-read",
            "--",
            "--policy=script-data",
        ],
    ] {
        assert_eq!(
            run(root, &args, 0).stdout,
            b"--deny-read|--|--policy=script-data|"
        );
    }
    let output = Command::new(env!("CARGO_BIN_EXE_scr"))
        .current_dir(root)
        .args(["run", "--no-prompt", "app.scripta", "-A"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(output.stdout, b"-A|");
    let mut child = Command::new(env!("CARGO_BIN_EXE_scripta"))
        .current_dir(root)
        .args(["run", "--deny-read", "-", "--allow-read"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(source.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"--allow-read|");
}

#[test]
fn test_workers_install_compiled_policy_before_initialization() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("tests")).unwrap();
    fs::write(
        root.join("tests/app_test.scripta"),
        "File::write('marker','initialized'); function test_ok() {}",
    )
    .unwrap();
    let output = run(root, &["test", "--deny-write", "--format", "json"], 1);
    assert!(String::from_utf8_lossy(&output.stdout).contains("PermissionError"));
    assert!(!root.join("marker").exists());
    run(root, &["test", "--allow-write", "--format", "json"], 0);
    assert_eq!(fs::read(root.join("marker")).unwrap(), b"initialized");
    fs::remove_file(root.join("marker")).unwrap();
    run(root, &["test", "--deny-write", "--list"], 0);
    assert!(!root.join("marker").exists());
    fs::write(root.join("selected.toml"), "[permissions]\nunknown=true").unwrap();
    assert!(
        run(root, &["test", "--policy=selected.toml", "--list"], 2)
            .stdout
            .is_empty()
    );
}

#[test]
fn serve_preflight_and_playground_reject_invalid_authority_without_running_source() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("app.scripta"),
        "File::write('marker','initialized');",
    )
    .unwrap();
    run(
        root,
        &["serve", "--deny-write", "app.scripta", "--check-config"],
        0,
    );
    run(
        root,
        &[
            "serve",
            "--policy=missing.toml",
            "app.scripta",
            "--check-config",
        ],
        1,
    );
    let output = run(root, &["playground", "-A"], 2);
    assert!(String::from_utf8_lossy(&output.stderr).contains("permission"));
    assert!(!root.join("marker").exists());
}

#[cfg(not(windows))]
#[test]
fn scoped_regular_file_reads_use_handle_authority() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("data"), "secret").unwrap();
    fs::write(root.join("app.scripta"), "echo File::read('data');").unwrap();
    let output = run(root, &["run", "--allow-read=./data", "app.scripta"], 0);
    assert_eq!(output.stdout, b"secret");
    assert!(output.stderr.is_empty());
}

#[test]
fn test_worker_rejects_missing_and_malformed_startup_authority() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("app.scripta"),
        "File::write('marker','bad'); function test_ok() {}",
    )
    .unwrap();
    for request in [
        r#"{"name":"test_ok","max_output_bytes":1024}"#,
        r#"{"name":"test_ok","max_output_bytes":1024,"permissions":{}}"#,
        r#"{"name":"test_ok","max_output_bytes":1024,"permissions":{"version":3,"mode":"legacy","no_prompt":true,"connections":{},"shell_opt_in":false,"file_roots":[],"rules":[]},"control":[]}"#,
        r#"{"name":"test_ok","max_output_bytes":1024,"permissions":{"version":3,"mode":"legacy","no_prompt":true,"connections":{},"shell_opt_in":false,"file_roots":[],"rules":[]},"control":[123,125]}"#,
        r#"{"name":"test_ok","max_output_bytes":1024,"permissions":{"version":2,"mode":"unrestricted","no_prompt":true,"shell_opt_in":true,"rules":[]}}"#,
    ] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_scripta"))
            .current_dir(root)
            .args(["__test-worker", ".", "app.scripta"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut input = child.stdin.take().unwrap();
        input
            .write_all(&(request.len() as u32).to_be_bytes())
            .unwrap();
        input.write_all(request.as_bytes()).unwrap();
        drop(input);
        assert_eq!(child.wait_with_output().unwrap().status.code(), Some(2));
        assert!(!root.join("marker").exists());
        assert!(!root.join("result.json").exists());
    }
}

#[test]
#[cfg(feature = "sqlite")]
fn trusted_named_database_registry_is_required_and_binding_cannot_be_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("app.scripta"), "$db=Sqlite::openNamed('inventory'); echo str(Sqlite::query($db,'SELECT 42 AS n')[0]['n']); Sqlite::close($db);").unwrap();
    fs::write(root.join("scripta.toml"), "[permissions]\ndb=['inventory']\n[permissions.connections.inventory]\ndsn='sqlite::memory:'\n").unwrap();
    let absent = run(root, &["app.scripta"], 1);
    assert!(String::from_utf8_lossy(&absent.stderr).contains("RegistryError"));
    assert_eq!(
        run(root, &["--policy=scripta.toml", "app.scripta"], 0).stdout,
        b"42"
    );
    fs::write(root.join("app.scripta"), "Sqlite::open(':memory:');").unwrap();
    assert!(
        String::from_utf8_lossy(&run(root, &["--policy=scripta.toml", "app.scripta"], 1).stderr)
            .contains("PermissionError")
    );
    fs::write(root.join("scripta.toml"), "[permissions]\ndb=['inventory']\n[permissions.connections.inventory]\ndsn='sqlite:db.sqlite'\n").unwrap();
    fs::write(root.join("app.scripta"), "Sqlite::openNamed('inventory');").unwrap();
    assert!(
        String::from_utf8_lossy(&run(root, &["--policy=scripta.toml", "app.scripta"], 1).stderr)
            .contains("PermissionError")
    );
    assert!(!root.join("db.sqlite").exists());
}

#[test]
fn permission_requests_never_treat_piped_script_input_as_host_approval() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("app.scripta"),
        "echo str(permission_request('env','SCRIPTA_PHASE6')); echo Cli::readLine();",
    )
    .unwrap();
    for flags in [vec!["--allow-sys"], vec!["--allow-sys", "--no-prompt"]] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_scripta"))
            .current_dir(root)
            .args(flags)
            .arg("app.scripta")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(b"y\n").unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"falsey");
        assert!(!String::from_utf8_lossy(&output.stderr).contains("Scripta permission:"));
    }
    fs::write(root.join("app.scripta"), "$saved='safe'; try {$saved=Env::get('SCRIPTA_PHASE6');} catch(PermissionError $e){echo 'denied';} echo $saved;").unwrap();
    let output = run(root, &["--allow-sys", "app.scripta"], 0);
    assert_eq!(output.stdout, b"deniedsafe");
}

#[test]
fn reference_documents_all_permission_exports() {
    let reference = include_str!("../../../docs/standard-library.md");
    for name in [
        "permission_check",
        "permission_request",
        "permission_revoke",
        "permission_list",
        "permission_mode",
    ] {
        assert!(reference.contains(&format!("{name}(")), "{name}");
    }
}

#[test]
fn audit_is_opt_in_redacted_and_separate_from_script_output() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("app.scripta"),
        "echo 'body'; Env::get('PRIVATE_NAME_SECRET');",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_scripta"))
        .current_dir(root)
        .args([
            "--audit-permissions=json",
            "--allow-env=PRIVATE_NAME_SECRET",
            "app.scripta",
        ])
        .env("PRIVATE_NAME_SECRET", "PRIVATE_VALUE_SECRET")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"body");
    let text = String::from_utf8(output.stderr).unwrap();
    assert!(!text.contains("PRIVATE_"));
    let records: Vec<serde_json::Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(!records.is_empty());
    assert!(records.iter().any(|r| r["category"] == "env"
        && r["allowed"] == true
        && r["operation"] == "environment.read"));
    assert!(
        records
            .iter()
            .all(|r| r["version"] == 1 && r["execution"] == "foreground")
    );
    fs::write(
        root.join("app.scripta"),
        "echo File::read('PRIVATE_PATH_SECRET');",
    )
    .unwrap();
    let output = run(
        root,
        &["--audit-permissions", "--deny-read", "app.scripta"],
        1,
    );
    let text = String::from_utf8_lossy(&output.stderr);
    let record = text
        .lines()
        .find(|line| line.starts_with("permission-audit"))
        .unwrap();
    assert!(record.contains("decision=deny") && record.contains("source=explicit_deny"));
    assert!(!record.contains("PRIVATE_"));
}

#[test]
fn audit_destinations_never_overwrite_and_options_never_change_authority() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("app.scripta"), "echo permission_mode();").unwrap();
    assert_eq!(
        run(root, &["--audit-permissions=json", "app.scripta"], 0).stdout,
        run(root, &["app.scripta"], 0).stdout
    );
    for flag in [
        "--audit-permissions=bad",
        "--audit-permissions-output=-",
        "--audit-permissions-output=report",
        "--audit-permissions-output",
        "--audit-permissions=json --audit-permissions=text",
    ] {
        let flags: Vec<_> = flag.split_whitespace().chain(["app.scripta"]).collect();
        run(root, &flags, 2);
    }
    fs::write(root.join("report"), "KEEP").unwrap();
    run(
        root,
        &[
            "--audit-permissions=json",
            "--audit-permissions-output=report",
            "app.scripta",
        ],
        2,
    );
    assert_eq!(fs::read(root.join("report")).unwrap(), b"KEEP");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(root.join("report"), root.join("linked-report")).unwrap();
        run(
            root,
            &[
                "--audit-permissions=json",
                "--audit-permissions-output=linked-report",
                "app.scripta",
            ],
            2,
        );
        assert_eq!(fs::read(root.join("report")).unwrap(), b"KEEP");
    }
    fs::write(
        root.join("app.scripta"),
        "echo str(permission_request('env','PRIVATE_REQUEST')); ",
    )
    .unwrap();
    let output = run(
        root,
        &[
            "--audit-permissions=json",
            "--audit-permissions-output=new-report",
            "--allow-sys",
            "--no-prompt",
            "app.scripta",
        ],
        0,
    );
    assert_eq!(output.stdout, b"false");
    assert!(output.stderr.is_empty());
    let text = fs::read_to_string(root.join("new-report")).unwrap();
    assert!(!text.contains("PRIVATE_REQUEST"));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(text.trim()).unwrap()["allowed"],
        false
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(root.join("new-report"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
}

#[test]
fn worker_audit_uses_parent_diagnostics_and_independent_execution_ids() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("audit_test.scripta"), "function test_a(){Assert::isFalse(permission_request('env','PRIVATE_WORKER_NAME'));} function test_b(){Assert::isFalse(permission_request('env','PRIVATE_WORKER_NAME'));}").unwrap();
    let output = run(
        root,
        &[
            "test",
            "--audit-permissions=json",
            "--allow-sys",
            "--no-prompt",
            "--format",
            "json",
            "audit_test.scripta",
        ],
        0,
    );
    let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["summary"]["passed"], 2);
    let text = String::from_utf8(output.stderr).unwrap();
    assert!(!text.contains("PRIVATE_WORKER_NAME"));
    let records: Vec<serde_json::Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(records.len(), 2);
    assert_ne!(records[0]["execution"], records[1]["execution"]);
    assert_eq!(records[0]["sequence"], 1);
    assert_eq!(records[1]["sequence"], 2);
}

#[test]
fn exhausted_audit_output_is_bounded_and_returns_failure_even_when_caught() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("app.scripta"), "for($i=0;$i<5000;$i+=1){try{permission_request('env','PRIVATE_NAME');}catch(AuditError $e){}} echo 'done';").unwrap();
    let output = run(
        root,
        &[
            "--audit-permissions",
            "--allow-sys",
            "--no-prompt",
            "app.scripta",
        ],
        1,
    );
    assert_eq!(output.stdout, b"done");
    assert!(output.stderr.len() <= 1024 * 1024 + 1024);
    let text = String::from_utf8(output.stderr).unwrap();
    assert!(!text.contains("PRIVATE_NAME"));
    assert!(text.contains("permission audit output failed"));
    assert_eq!(
        text.lines()
            .filter(|line| line.starts_with("permission-audit "))
            .count(),
        4096
    );
}
