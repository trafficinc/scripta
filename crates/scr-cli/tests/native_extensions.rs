#[path = "support/native_extension.rs"]
mod fixture;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn command(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_scripta"));
    command
        .current_dir(root)
        .env_remove("SCR_CONFIG")
        .env("HOME", root)
        .env("APPDATA", root)
        .env("XDG_CONFIG_HOME", root);
    command.arg("--config=machine.ini");
    command
}
fn success(output: Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}
#[test]
fn installed_rust_extension_runs_with_typed_settings_and_package_requirements() {
    for newline in ["\n", "\r\n"] {
        let root = tempfile::tempdir().unwrap();
        fixture::install(root.path(), newline);
        fs::write(root.path().join("scripta.toml"),"[package]\nname='app'\nversion='1.0.0'\nentry='app.scripta'\n[extensions]\ngreeting={version='^0.1',capabilities=['hello','counter']}\n").unwrap();
        let source = "echo Greeting::hello('世界') . ':' . str(Greeting::next());";
        fs::write(root.path().join("app.scripta"), source).unwrap();
        assert_eq!(
            success(
                command(root.path())
                    .args(["run", "app.scripta"])
                    .output()
                    .unwrap()
            ),
            "Welcome, 世界!:1"
        );
        success(
            command(root.path())
                .args(["install", "--offline"])
                .output()
                .unwrap(),
        );
        success(
            command(root.path())
                .args(["check", "app.scripta"])
                .output()
                .unwrap(),
        );
        let version = success(
            command(root.path())
                .args(["version", "--verbose"])
                .output()
                .unwrap(),
        );
        assert!(version.contains("extension greeting: version=0.1.0 capabilities=hello,counter"));
        let config = success(command(root.path()).arg("config").output().unwrap());
        let json: serde_json::Value = serde_json::from_str(&config).unwrap();
        assert_eq!(json["schema_version"], 2);
        assert!(!config.contains("Welcome"));
        let list = success(
            command(root.path())
                .args(["extensions", "list"])
                .output()
                .unwrap(),
        );
        let json: serde_json::Value = serde_json::from_str(&list).unwrap();
        assert!(
            json.as_array()
                .unwrap()
                .iter()
                .any(|e| e["name"] == "greeting" && e["kind"] == "configured")
        );
        // The shipped runnable example also formats, checks and executes with this configuration.
        let example =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/native-greeting.scripta");
        success(
            command(root.path())
                .args(["fmt", "--check"])
                .arg(&example)
                .output()
                .unwrap(),
        );
        success(
            command(root.path())
                .arg("check")
                .arg(&example)
                .output()
                .unwrap(),
        );
        assert_eq!(
            success(
                command(root.path())
                    .arg("run")
                    .arg(&example)
                    .output()
                    .unwrap()
            ),
            "Welcome, Scripta!\nCall 1\n"
        );
    }
}

#[test]
fn inspection_checking_formatting_and_package_commands_never_open_libraries() {
    let root = tempfile::tempdir().unwrap();
    let directory = fixture::install(root.path(), "\n");
    // A non-library file can be hashed and inspected, but opening it must fail.
    fs::write(
        directory.join(format!("greeting{}", std::env::consts::DLL_SUFFIX)),
        b"not executable native code",
    )
    .unwrap();
    fs::write(
        root.path().join("app.scripta"),
        "echo Greeting::hello(\"Scripta\");\n",
    )
    .unwrap();
    for args in [
        &["config"][..],
        &["extensions", "verify"][..],
        &["check", "app.scripta"][..],
        &["fmt", "--check", "app.scripta"][..],
        &["serve", "app.scripta", "--check-config"][..],
        &["serve", "app.scripta", "--print-config"][..],
        &["version", "--verbose"][..],
        &["init"][..],
    ] {
        success(command(root.path()).args(args).output().unwrap());
    }
    let output = command(root.path())
        .args(["run", "app.scripta"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    fs::write(root.path().join("scripta.toml"),"[package]\nname='app'\nversion='1.0.0'\nentry='app.scripta'\n[extensions]\ngreeting={version='^0.1'}\n").unwrap();
    success(
        command(root.path())
            .args(["install", "--offline"])
            .output()
            .unwrap(),
    );
    fs::write(
        root.path().join("list_test.scripta"),
        "function test_greeting(){Greeting::hello('discovery');}\n",
    )
    .unwrap();
    success(
        command(root.path())
            .args(["test", "list_test.scripta", "--list"])
            .output()
            .unwrap(),
    );
    // Signature registration rejects duplicate script declarations without code loading.
    fs::write(
        root.path().join("app.scripta"),
        "function Greeting::hello($name) {}\n",
    )
    .unwrap();
    assert!(
        !command(root.path())
            .args(["check", "app.scripta"])
            .output()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn invalid_configuration_manifest_and_loaded_descriptor_fail_before_script_effects() {
    let root = tempfile::tempdir().unwrap();
    let directory = fixture::install(root.path(), "\n");
    let ini = fs::read_to_string(root.path().join("machine.ini")).unwrap();
    let manifest = fs::read_to_string(directory.join("extension.toml")).unwrap();
    fs::write(
        root.path().join("app.scripta"),
        "File::write('executed','bad');",
    )
    .unwrap();
    for bad in [
        ini.replace("schema_version=2", "schema_version=1"),
        ini.replace("prefix=Welcome", "unknown=PRIVATE_SETTING"),
        ini.replace("prefix=Welcome", &format!("prefix={}", "x".repeat(33))),
        ini.replace("greeting/extension.toml", "../extension.toml"),
        ini.replace("load.greeting=", "load.other="),
        "[scripta]\nschema_version=2\n[extension.unknown]\n".into(),
        "[scripta]\nschema_version=1\n[extensions]\n".into(),
    ] {
        for bad in [bad.clone(), bad.replace('\n', "\r\n")] {
            fs::write(root.path().join("machine.ini"), bad).unwrap();
            let output = command(root.path())
                .args(["run", "app.scripta"])
                .output()
                .unwrap();
            assert!(!output.status.success());
            assert!(output.stdout.is_empty());
            assert!(!String::from_utf8_lossy(&output.stderr).contains("PRIVATE_SETTING"));
            assert!(!root.path().join("executed").exists());
        }
    }
    fs::write(root.path().join("machine.ini"), &ini).unwrap();
    for bad in [
        manifest.replace("abi_version=2", "abi_version=99"),
        manifest.replace(env!("SCR_TARGET"), "unsupported-target"),
        manifest.replace("version=\"0.1.0\"", "version=\"0.2.0\""),
        manifest.replace("returns=\"string\"", "returns=\"int\""),
        manifest.replace("library=\"greeting", "library=\"../greeting"),
        manifest.replace("max_bytes=32", "max_bytes=0"),
        format!("{manifest}\nunknown=123\n"),
    ] {
        fs::write(directory.join("extension.toml"), bad).unwrap();
        let output = command(root.path())
            .args(["run", "app.scripta"])
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(!root.path().join("executed").exists());
    }
    fs::write(directory.join("extension.toml"), &manifest).unwrap();
    // Exact setting bound is valid; plus one was rejected above.
    fs::write(
        root.path().join("machine.ini"),
        ini.replace("prefix=Welcome", &format!("prefix={}", "x".repeat(32))),
    )
    .unwrap();
    success(command(root.path()).arg("config").output().unwrap());
}

#[test]
fn test_workers_use_parent_settings_after_ini_and_manifest_deletion() {
    let root = tempfile::tempdir().unwrap();
    fixture::install(root.path(), "\n");
    fs::write(root.path().join("snapshot_test.scripta"),"if (File::exists('machine.ini')) { File::delete('machine.ini'); File::delete('extensions/greeting/extension.toml'); }\nfunction test_first(){Assert::same(Greeting::hello('worker'),'Welcome, worker!');Assert::same(Greeting::next(),1);}\nfunction test_second(){Assert::same(Greeting::next(),1);}\n").unwrap();
    let output = success(
        command(root.path())
            .args(["test", "snapshot_test.scripta", "--format", "json"])
            .output()
            .unwrap(),
    );
    let json: serde_json::Value = serde_json::from_str(&output).unwrap();
    assert_eq!(json["summary"]["passed"], 2, "{output}");
    assert!(!root.path().join("machine.ini").exists());
}

#[test]
fn sdk_digest_resource_manifest_checks_and_executes_and_test_workers_are_isolated() {
    for newline in ["\n", "\r\n"] {
        let root = tempfile::tempdir().unwrap();
        fixture::install_digest(root.path(), newline);
        let example =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/native-digest.scripta");
        success(
            command(root.path())
                .args(["fmt", "--check"])
                .arg(&example)
                .output()
                .unwrap(),
        );
        success(
            command(root.path())
                .arg("check")
                .arg(&example)
                .output()
                .unwrap(),
        );
        assert_eq!(
            success(
                command(root.path())
                    .arg("run")
                    .arg(&example)
                    .output()
                    .unwrap()
            ),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad\nClosed: true\n"
        );
        fs::write(root.path().join("resource_test.scripta"),"function test_digest(){ $h=Digest::create();Digest::update($h,Bytes::encodeUtf8('abc'));Assert::same(Digest::finish($h),'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad');Assert::isTrue($h->closed); } function test_new_runtime(){Assert::same(Digest::active(),0);}").unwrap();
        let output = success(
            command(root.path())
                .args(["test", "resource_test.scripta", "--format", "json"])
                .output()
                .unwrap(),
        );
        let result: serde_json::Value = serde_json::from_str(&output).unwrap();
        assert_eq!(result["summary"]["passed"], 2, "{output}");
    }
}

#[test]
#[cfg(unix)]
fn manifest_and_library_symlinks_are_rejected() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let directory = fixture::install(root.path(), "\n");
    let library = directory.join(format!("greeting{}", std::env::consts::DLL_SUFFIX));
    let saved = directory.join("saved");
    fs::rename(&library, &saved).unwrap();
    symlink(&saved, &library).unwrap();
    assert!(
        !command(root.path())
            .arg("config")
            .output()
            .unwrap()
            .status
            .success()
    );
    fs::remove_file(&library).unwrap();
    fs::rename(&saved, &library).unwrap();
    let manifest = directory.join("extension.toml");
    let saved = directory.join("saved.toml");
    fs::rename(&manifest, &saved).unwrap();
    symlink(&saved, &manifest).unwrap();
    assert!(
        !command(root.path())
            .arg("config")
            .output()
            .unwrap()
            .status
            .success()
    );
}
