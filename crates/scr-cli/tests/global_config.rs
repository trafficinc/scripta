use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
fn command(root: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_scripta"));
    c.current_dir(root)
        .env_remove("SCR_CONFIG")
        .env("HOME", root)
        .env("APPDATA", root)
        .env("XDG_CONFIG_HOME", root);
    c
}
fn run(root: &Path, args: &[&str]) -> Output {
    command(root).args(args).output().unwrap()
}
fn valid(path: &Path) {
    fs::write(path,"[scripta]\nschema_version=1\n[extension.mail]\ntransport=disabled\ndefault_sender=PRIVATE_LOCAL_USER@example.test\nsendmail_verbose=false\n").unwrap();
}
#[test]
fn ordinary_scripts_require_no_config_and_never_discover_project_or_executable_files() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("scripta.ini"), "malformed machine settings").unwrap();
    fs::write(root.join("app.scripta"), "echo str(6*7);").unwrap();
    for args in [&["app.scripta"][..], &["run", "app.scripta"][..]] {
        let out = run(root, args);
        assert!(out.status.success(), "{:?}", out);
        assert_eq!(out.stdout, b"42");
    }
    let out = run(root, &["config"]);
    assert!(out.status.success());
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(report["file_present"], false);
    assert_eq!(report["extension.mail"]["transport"], "disabled");
}
#[test]
fn selection_is_one_file_explicit_then_environment_then_platform_default_and_inspection_is_sanitized()
 {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    valid(&root.join("a.ini"));
    valid(&root.join("b.ini"));
    let out = command(root)
        .env("SCR_CONFIG", "a.ini")
        .arg("config")
        .output()
        .unwrap();
    assert!(out.status.success());
    let a: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        fs::canonicalize(Path::new(a["selected_path"].as_str().unwrap())).unwrap(),
        fs::canonicalize(root.join("a.ini")).unwrap()
    );
    assert!(!String::from_utf8_lossy(&out.stdout).contains("PRIVATE_LOCAL_USER"));
    assert_eq!(a["extension.mail"]["default_sender_configured"], true);
    let out = command(root)
        .env("SCR_CONFIG", "a.ini")
        .args(["--config=b.ini", "config"])
        .output()
        .unwrap();
    let b: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        fs::canonicalize(Path::new(b["selected_path"].as_str().unwrap())).unwrap(),
        fs::canonicalize(root.join("b.ini")).unwrap()
    );
    #[cfg(target_os = "macos")]
    let default = root.join("Library/Application Support/Scripta/scripta.ini");
    #[cfg(windows)]
    let default = root.join("Scripta/scripta.ini");
    #[cfg(all(unix, not(target_os = "macos")))]
    let default = root.join("scripta/scripta.ini");
    fs::create_dir_all(default.parent().unwrap()).unwrap();
    valid(&default);
    let out = run(root, &["config"]);
    assert!(out.status.success());
    let report: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        Path::new(report["selected_path"].as_str().unwrap()),
        default
    );
}
#[test]
fn invalid_explicit_settings_never_fall_back_and_never_echo_input() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    valid(&root.join("fallback.ini"));
    for input in [
        "",
        "PRIVATE_CONTENT",
        "[scripta]\nschema_version=2",
        "[scripta]\nschema_version=1\nschema_version=1",
        "[scripta]\nschema_version=1\n[scripta]",
        "[scripta]\nschema_version=1\n[extension.unknown]\nkey=PRIVATE_CONTENT",
        "[scripta]\nschema_version=1\n[extension.mail]\npassword=PRIVATE_CONTENT",
        "[scripta]\nschema_version=1\n[extension.mail]\ntimeout_ms=-1",
        "[scripta]\nschema_version=1\n[extension.mail]\nmax_recipients=0",
        "[scripta]\nschema_version=1\n[extension.mail]\nsendmail_verbose=yes",
        "[scripta]\nschema_version=1\n[extension.mail]\nsendmail_executable=${PRIVATE_ENV}/sendmail",
        "[scripta]\nschema_version=1\n[extension.mail]\nsmtp_tls=optional",
        "[scripta]\nschema_version=1\n[extension.mail]\nsmtp_port=65536",
    ] {
        for input in [input.to_owned(), input.replace('\n', "\r\n")] {
            fs::write(root.join("bad.ini"), input).unwrap();
            let out = command(root)
                .env("SCR_CONFIG", "fallback.ini")
                .args(["--config=bad.ini", "config"])
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(2));
            assert!(!String::from_utf8_lossy(&out.stderr).contains("PRIVATE_"));
            assert!(out.stdout.is_empty());
        }
    }
    for args in [
        &["--config=missing.ini", "config"][..],
        &["--config=", "config"][..],
        &["--config=fallback.ini", "--config=fallback.ini", "config"][..],
        &["--config=.", "config"][..],
    ] {
        assert_eq!(run(root, args).status.code(), Some(2));
    }
    let out = command(root)
        .env("SCR_CONFIG", "missing.ini")
        .arg("config")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
}
#[test]
fn config_byte_limit_and_utf8_are_enforced_and_script_argument_boundaries_preserved() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut bytes = b"[scripta]\nschema_version=1\n#".to_vec();
    bytes.resize(65536, b'x');
    fs::write(root.join("limit.ini"), &bytes).unwrap();
    assert!(
        run(root, &["--config=limit.ini", "config"])
            .status
            .success()
    );
    bytes.push(b'x');
    fs::write(root.join("limit.ini"), bytes).unwrap();
    assert_eq!(
        run(root, &["--config=limit.ini", "config"]).status.code(),
        Some(2)
    );
    fs::write(root.join("limit.ini"), [255, 254, 0]).unwrap();
    assert_eq!(
        run(root, &["--config=limit.ini", "config"]).status.code(),
        Some(2)
    );
    fs::write(root.join("app.scripta"), "echo Cli::arg(0);").unwrap();
    let out = run(root, &["app.scripta", "--config=missing.ini"]);
    assert!(out.status.success());
    assert_eq!(out.stdout, b"--config=missing.ini");
}
#[test]
#[cfg(unix)]
fn test_workers_use_the_parent_snapshot_after_configuration_is_deleted() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let exe = root.join("fake-sendmail");
    fs::write(
        &exe,
        include_bytes!("../../../tests/fixtures/fake-sendmail.py"),
    )
    .unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o700)).unwrap();
    fs::write(root.join("scripta.ini"),"[scripta]\nschema_version=1\n[extension.mail]\ntransport=sendmail\nsendmail_executable=fake-sendmail\ndefault_sender=sender@example.test\n").unwrap();
    fs::write(root.join("snapshot_test.scripta"),"File::delete('scripta.ini');function test_mail(){ $result=Mail::send(['to'=>'to@example.test','text'=>'local fixture']);Assert::isTrue($result['accepted']);}").unwrap();
    let out = run(
        root,
        &[
            "--config=scripta.ini",
            "test",
            "snapshot_test.scripta",
            "--format",
            "json",
        ],
    );
    assert!(
        out.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!root.join("scripta.ini").exists());
    assert!(root.join("message.eml").exists());
}

#[test]
#[cfg(unix)]
fn unreadable_existing_config_is_an_error_and_valid_crlf_uses_the_same_schema() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let file = root.join("settings.ini");
    valid(&file);
    let text = fs::read_to_string(&file).unwrap();
    fs::write(&file, text.replace('\n', "\r\n")).unwrap();
    assert!(
        run(root, &["--config=settings.ini", "config"])
            .status
            .success()
    );
    fs::set_permissions(&file, fs::Permissions::from_mode(0o0)).unwrap();
    let out = run(root, &["--config=settings.ini", "config"]);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(!String::from_utf8_lossy(&out.stderr).contains("PRIVATE_LOCAL_USER"));
    let link = root.join("link.ini");
    std::os::unix::fs::symlink(file, &link).unwrap();
    assert_eq!(
        run(root, &["--config=link.ini", "config"]).status.code(),
        Some(2)
    );
}
