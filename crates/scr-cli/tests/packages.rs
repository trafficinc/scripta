use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn scripta(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_scripta"))
        .current_dir(root)
        .env_remove("SCR_PACKAGE_INDEX")
        .args(args)
        .output()
        .unwrap()
}
fn ok(root: &Path, args: &[&str]) -> String {
    let result = scripta(root, args);
    assert!(
        result.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap()
}
fn fails(root: &Path, args: &[&str], message: &str) {
    let result = scripta(root, args);
    assert!(!result.status.success(), "{args:?} unexpectedly succeeded");
    let stderr = String::from_utf8_lossy(&result.stderr);
    assert!(stderr.contains(message), "{args:?}: {stderr}");
}
fn package(root: &Path, name: &str, version: &str, code: &str) {
    fs::create_dir_all(root).unwrap();
    fs::write(
        root.join("scripta.toml"),
        format!("[package]\nname = '{name}'\nversion = '{version}'\nentry = 'main.scripta'\n"),
    )
    .unwrap();
    fs::write(root.join("main.scripta"), code).unwrap();
}
fn dependency(root: &Path, name: &str, path: &str) {
    use std::io::Write;
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(root.join("scripta.toml"))
        .unwrap();
    writeln!(file, "\n[dependencies.\"{name}\"]\npath = '{path}'").unwrap();
}
fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(root)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().into()
}
fn git_file_url(root: &Path) -> String {
    let path = git(root, &["rev-parse", "--show-toplevel"]).replace('\\', "/");
    format!(
        "file://{}{}",
        if path.starts_with('/') { "" } else { "/" },
        path
    )
}

fn commit(root: &Path, version: &str, text: &str) -> String {
    package(root, "helpers", version, &format!("<?scr echo '{text}';"));
    git(root, &["add", "."]);
    git(
        root,
        &[
            "-c",
            "user.name=Tests",
            "-c",
            "user.email=tests@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            version,
        ],
    );
    git(root, &["tag", &format!("v{version}")]);
    git(root, &["rev-parse", "HEAD"])
}

#[test]
fn local_install_loading_checksums_and_transactional_failure() {
    let temp = tempfile::tempdir().unwrap();
    let app = temp.path().join("app");
    let lib = temp.path().join("helpers");
    fs::create_dir(&app).unwrap();
    package(
        &lib,
        "helpers",
        "1.0.0",
        "<?scr function greeting() { return 'hello'; }",
    );
    ok(&app, &["init"]);
    fails(&app, &["init"], "error[E0601]");
    ok(&app, &["add", "helpers", "--path", "../helpers"]);
    fs::write(
        app.join("main.scripta"),
        "<?scr require_once 'helpers'; require_once 'helpers'; echo greeting();",
    )
    .unwrap();
    assert_eq!(ok(&app, &["run", "main.scripta"]), "hello");
    let lock = fs::read(app.join("scripta.lock")).unwrap();
    ok(&app, &["install", "--locked", "--offline"]);
    assert_eq!(fs::read(app.join("scripta.lock")).unwrap(), lock);
    // Snapshot packages remain executable even when the original source changes.
    fs::write(
        lib.join("main.scripta"),
        "<?scr function greeting() { return 'updated'; }",
    )
    .unwrap();
    assert_eq!(ok(&app, &["main.scripta"]), "hello");
    fails(
        &app,
        &["install", "--locked"],
        "locked package content changed",
    );
    assert_eq!(fs::read(app.join("scripta.lock")).unwrap(), lock);
    assert_eq!(ok(&app, &["main.scripta"]), "hello");
    ok(&app, &["update", "--offline"]);
    assert_eq!(ok(&app, &["main.scripta"]), "updated");
    fs::write(
        app.join(".scripta/packages/helpers/main.scripta"),
        "<?scr echo 'tampered';",
    )
    .unwrap();
    fails(&app, &["main.scripta"], "checksum mismatch");
    ok(&app, &["install", "--locked"]);
    assert_eq!(ok(&app, &["main.scripta"]), "updated");
    let manifest = fs::read(app.join("scripta.toml")).unwrap();
    fails(
        &app,
        &["add", "wrongname", "--path", "../helpers"],
        "package declares name",
    );
    assert_eq!(fs::read(app.join("scripta.toml")).unwrap(), manifest);
    assert_eq!(ok(&app, &["main.scripta"]), "updated");
}

#[test]
fn private_transitive_dependencies_and_relative_local_loading() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let app = root.join("app");
    fs::create_dir(&app).unwrap();
    package(
        &root.join("a"),
        "a",
        "1.0.0",
        "<?scr require_once 'util'; require 'extra.scripta';",
    );
    fs::write(root.join("a/extra.scripta"), "<?scr echo '!';").unwrap();
    package(&root.join("b"), "b", "1.0.0", "<?scr require_once 'util';");
    package(&root.join("u1"), "util", "1.0.0", "<?scr echo 'one';");
    package(&root.join("u2"), "util", "2.0.0", "<?scr echo 'two';");
    dependency(&root.join("a"), "util", "../u1");
    dependency(&root.join("b"), "util", "../u2");
    ok(&app, &["init"]);
    ok(&app, &["add", "a", "--path", "../a"]);
    ok(&app, &["add", "b", "--path", "../b"]);
    fs::write(
        app.join("main.scripta"),
        "<?scr require_once 'a'; require_once 'b';",
    )
    .unwrap();
    assert_eq!(ok(root, &["run", "app/main.scripta"]), "one!two");
    fs::write(app.join("private.scripta"), "<?scr require 'util';").unwrap();
    fails(&app, &["private.scripta"], "cannot resolve required file");
    // A local file takes precedence over a same-named package.
    fs::write(app.join("a"), "<?scr echo 'local';").unwrap();
    assert_eq!(ok(&app, &["main.scripta"]), "localtwo");
    fs::remove_file(app.join("a")).unwrap();
    // The root lock, rather than package-provided lockfiles, owns the transitive graph.
    fs::write(
        app.join(".scripta/packages/a/.scripta/packages/util/main.scripta"),
        "<?scr echo 'changed';",
    )
    .unwrap();
    fails(&app, &["main.scripta"], "checksum mismatch");
}

#[test]
fn git_semver_pins_updates_reinstall_and_revision_sources() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    let app = temp.path().join("app");
    fs::create_dir(&repo).unwrap();
    fs::create_dir(&app).unwrap();
    git(&repo, &["init", "-q"]);
    commit(&repo, "1.0.0", "one");
    let selected = commit(&repo, "1.2.0", "one.two");
    commit(&repo, "2.0.0", "two");
    ok(&app, &["init"]);
    ok(
        &app,
        &["add", "helpers", "--git", "../repo", "--version", "^1.0"],
    );
    fs::write(app.join("main.scripta"), "<?scr require 'helpers';").unwrap();
    assert_eq!(ok(&app, &["main.scripta"]), "one.two");
    let lock = fs::read_to_string(app.join("scripta.lock")).unwrap();
    assert!(lock.contains(&selected));
    commit(&repo, "1.3.0", "one.three");
    // Existing installation is sufficient even if the upstream repository disappears.
    fs::rename(&repo, temp.path().join("hidden")).unwrap();
    ok(&app, &["install", "--locked", "--offline"]);
    assert_eq!(ok(&app, &["main.scripta"]), "one.two");
    fs::remove_dir_all(app.join(".scripta/packages")).unwrap();
    fails(
        &app,
        &["install", "--locked", "--offline"],
        "offline installation cannot fetch",
    );
    fs::rename(temp.path().join("hidden"), &repo).unwrap();
    ok(&app, &["install", "--locked"]);
    assert_eq!(fs::read_to_string(app.join("scripta.lock")).unwrap(), lock);
    assert_eq!(ok(&app, &["main.scripta"]), "one.two");
    ok(&app, &["update"]);
    assert_eq!(ok(&app, &["main.scripta"]), "one.three");
    ok(
        &app,
        &["add", "helpers", "--git", "../repo", "--rev", "v2.0.0"],
    );
    assert_eq!(ok(&app, &["main.scripta"]), "two");
}

#[test]
fn local_git_sources_support_cli_paths_and_canonical_manifest_paths() {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo with spaces 世界");
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    commit(&repo, "1.0.0", "local");

    for handwritten in [false, true] {
        let app = temp.path().join(if handwritten {
            "manifest-app"
        } else {
            "cli-app"
        });
        fs::create_dir(&app).unwrap();
        if handwritten {
            // Windows canonical paths carry the \\?\ prefix that Git must not
            // mistake for a remote host. Old manifests/locks can contain it.
            let source = fs::canonicalize(&repo)
                .unwrap()
                .to_str()
                .unwrap()
                .to_owned();
            fs::write(
                app.join("scripta.toml"),
                format!(
                    "[dependencies.helpers]\ngit = {}\nrev = 'v1.0.0'\n",
                    toml::Value::String(source),
                ),
            )
            .unwrap();
            ok(&app, &["install"]);
        } else {
            ok(&app, &["init"]);
            ok(
                &app,
                &[
                    "add",
                    "helpers",
                    "--git",
                    "../repo with spaces 世界",
                    "--rev",
                    "v1.0.0",
                ],
            );
        }
        fs::write(app.join("main.scripta"), "<?scr require 'helpers';").unwrap();
        assert_eq!(ok(&app, &["main.scripta"]), "local");
        ok(&app, &["install", "--locked", "--offline"]);
        assert_eq!(ok(&app, &["main.scripta"]), "local");
    }
}

#[test]
fn missing_stale_locks_cycles_and_invalid_manifests() {
    let temp = tempfile::tempdir().unwrap();
    let app = temp.path().join("app");
    fs::create_dir(&app).unwrap();
    ok(&app, &["init"]);
    fails(&app, &["install", "--locked"], "missing or out of date");
    package(&temp.path().join("a"), "a", "1.0.0", "<?scr");
    package(&temp.path().join("b"), "b", "1.0.0", "<?scr");
    dependency(&temp.path().join("a"), "b", "../b");
    dependency(&temp.path().join("b"), "a", "../a");
    fails(
        &app,
        &["add", "a", "--path", "../a"],
        "circular package dependency",
    );
    assert!(!app.join("scripta.lock").exists());
    assert_eq!(
        fs::read(app.join(".scripta-install.lock")).unwrap(),
        b"SCRIPTA-INSTALL-LOCK-1\n"
    );
    assert_eq!(
        fs::read_to_string(app.join("scripta.toml")).unwrap().trim(),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nentry = \"main.scripta\"\n\n[dependencies]"
    );
    fails(
        &app,
        &["add", "a", "--git", "url"],
        "exactly one of version or rev",
    );
    fails(
        &app,
        &["add", "../escape", "--path", "../a"],
        "invalid dependency name",
    );
    package(&temp.path().join("b"), "b", "1.0.0", "<?scr");
    ok(&app, &["add", "b", "--path", "../b"]);
    fs::write(
        app.join("scripta.toml"),
        "[dependencies.b]\npath = '../b'\nversion = '^2'\n",
    )
    .unwrap();
    fails(&app, &["install", "--locked"], "out of date");
    fails(&app, &["install"], "does not satisfy");
    fs::write(
        app.join("scripta.toml"),
        "[dependencies.b]\npath = '../b'\ngti = 'typo'\n",
    )
    .unwrap();
    fails(&app, &["install"], "unknown field");
}

#[cfg(unix)]
#[test]
fn rejects_package_links_and_entry_traversal() {
    use std::os::unix::fs::symlink;
    let temp = tempfile::tempdir().unwrap();
    let app = temp.path().join("app");
    let lib = temp.path().join("helpers");
    fs::create_dir(&app).unwrap();
    package(&lib, "helpers", "1.0.0", "<?scr");
    ok(&app, &["init"]);
    symlink(temp.path(), lib.join("escape")).unwrap();
    fails(
        &app,
        &["add", "helpers", "--path", "../helpers"],
        "symlinks are unsupported",
    );
    fs::remove_file(lib.join("escape")).unwrap();
    fs::write(
        lib.join("scripta.toml"),
        "[package]\nname='helpers'\nversion='1.0.0'\nentry='../outside.scripta'\n",
    )
    .unwrap();
    fails(
        &app,
        &["add", "helpers", "--path", "../helpers"],
        "without '..'",
    );
}

#[test]
fn resolver_respects_read_permission_and_entry_policy() {
    use scr_runtime::{ContextOptions, NativeError, Runtime, RuntimeOptions};
    use std::{cell::Cell, rc::Rc};
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("entry.scripta");
    fs::write(&path, "<?scr echo 'must not run';").unwrap();
    let called = Rc::new(Cell::new(false));
    let mut context = ContextOptions {
        script_path: Some(temp.path().join("main.scripta")),
        ..Default::default()
    };
    context.permissions.allowed.remove("filesystem.read");
    let mut runtime = Runtime::with_options(RuntimeOptions {
        context,
        ..Default::default()
    });
    let flag = called.clone();
    runtime.set_module_resolver(move |_, _| {
        flag.set(true);
        Ok(None)
    });
    let error = runtime
        .execute_source("<?scr require 'helpers';", &mut Vec::new())
        .unwrap_err();
    assert!(error.message.contains("permission denied"));
    assert!(!called.get());

    let mut runtime = Runtime::with_options(RuntimeOptions {
        context: ContextOptions {
            script_path: Some(temp.path().join("main.scripta")),
            ..Default::default()
        },
        ..Default::default()
    });
    let expected = path.clone();
    runtime.set_module_resolver(move |_, name| {
        assert_eq!(name, "helpers");
        Ok(Some(expected.clone()))
    });
    runtime.set_module_policy(move |resolved| {
        assert_eq!(resolved, path);
        Err(NativeError::new(
            "PermissionError",
            "package entry denied by host",
        ))
    });
    let mut output = Vec::new();
    let error = runtime
        .execute_source("<?scr require 'helpers';", &mut output)
        .unwrap_err();
    assert!(error.message.contains("package entry denied by host"));
    assert!(output.is_empty());
}

#[test]
fn package_functions_keep_dependency_resolution_context() {
    let temp = tempfile::tempdir().unwrap();
    let app = temp.path().join("app");
    let lib = temp.path().join("helpers");
    let util = temp.path().join("util");
    fs::create_dir(&app).unwrap();
    package(
        &lib,
        "helpers",
        "1.0.0",
        "<?scr function later() { require 'util'; }",
    );
    package(&util, "util", "1.0.0", "<?scr echo 'from dependency';");
    dependency(&lib, "util", "../util");
    ok(&app, &["init"]);
    ok(&app, &["add", "helpers", "--path", "../helpers"]);
    fs::write(
        app.join("main.scripta"),
        "<?scr require_once 'helpers'; later();",
    )
    .unwrap();
    assert_eq!(ok(&app, &["main.scripta"]), "from dependency");
}

#[test]
fn package_aliases_keep_same_named_private_dependency_versions_isolated() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let app = root.join("app");
    fs::create_dir(&app).unwrap();
    for (name, util) in [("a", "u1"), ("b", "u2")] {
        package(
            &root.join(name),
            name,
            "1.0.0",
            "<?scr require 'util' as Util; function value() { return Util::value(); }",
        );
        dependency(&root.join(name), "util", &format!("../{util}"));
    }
    package(
        &root.join("u1"),
        "util",
        "1.0.0",
        "<?scr function helper() { return 'one'; } function value() { return helper(); }",
    );
    package(
        &root.join("u2"),
        "util",
        "2.0.0",
        "<?scr function helper() { return 'two'; } function value() { return helper(); }",
    );
    ok(&app, &["init"]);
    ok(&app, &["add", "a", "--path", "../a"]);
    ok(&app, &["add", "b", "--path", "../b"]);
    fs::write(app.join("main.scripta"), "<?scr function value() { return 'caller'; } require_once 'a' as A; require_once 'b' as B; require_once 'a' as Again; echo A::value() . B::value() . Again::value() . value();").unwrap();
    assert_eq!(ok(root, &["run", "app/main.scripta"]), "onetwoonecaller");
    fs::write(
        app.join("private.scripta"),
        "<?scr require_once 'a' as A; Util::value();",
    )
    .unwrap();
    fails(&app, &["private.scripta"], "undefined function Util::value");
    fs::write(
        app.join(".scripta/packages/a/.scripta/packages/util/main.scripta"),
        "<?scr function value() { return 'tampered'; }",
    )
    .unwrap();
    fails(&app, &["main.scripta"], "checksum mismatch");
}

#[test]
fn new_projects_declare_scripta_entries_and_legacy_packages_keep_scr_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    let legacy = dir.path().join("legacy");
    fs::create_dir_all(&app).unwrap();
    fs::create_dir_all(&legacy).unwrap();
    ok(&app, &["init"]);
    let manifest = fs::read_to_string(app.join("scripta.toml")).unwrap();
    assert!(manifest.contains("entry = \"main.scripta\""), "{manifest}");
    fs::write(
        legacy.join("scripta.toml"),
        "[package]\nname = 'legacy'\nversion = '1.0.0'\n",
    )
    .unwrap();
    fs::write(
        legacy.join("main.scr"),
        "<?scr function message() { return 'legacy'; }",
    )
    .unwrap();
    fs::write(legacy.join("main.scripta"), "<?scr throw 'wrong entry';").unwrap();
    ok(&app, &["add", "legacy", "--path", "../legacy"]);
    fs::write(
        app.join("main.scripta"),
        "<?scr require_once 'legacy'; echo message();",
    )
    .unwrap();
    assert_eq!(ok(&app, &["main.scripta"]), "legacy");
    ok(&app, &["install", "--locked", "--offline"]);
    assert_eq!(ok(&app, &["main.scripta"]), "legacy");
}

#[test]
fn init_creates_a_tag_free_starter_and_preserves_existing_source() {
    let directory = tempfile::tempdir().unwrap();
    ok(directory.path(), &["init"]);
    let source = fs::read_to_string(directory.path().join("main.scripta")).unwrap();
    assert_eq!(source, "echo \"Hello, Scripta!\\n\";\n");
    assert_eq!(
        ok(directory.path(), &["run", "main.scripta"]),
        "Hello, Scripta!\n"
    );
    ok(directory.path(), &["check", "main.scripta"]);
    ok(directory.path(), &["fmt", "--check", "main.scripta"]);
    fails(directory.path(), &["init"], "error[E0601]");
    assert_eq!(
        fs::read_to_string(directory.path().join("main.scripta")).unwrap(),
        source
    );

    let existing = tempfile::tempdir().unwrap();
    let source = "<?scr echo 'existing';";
    fs::write(existing.path().join("main.scripta"), source).unwrap();
    ok(existing.path(), &["init"]);
    assert_eq!(
        fs::read_to_string(existing.path().join("main.scripta")).unwrap(),
        source
    );
}

#[test]
fn tag_free_packages_and_callers_interoperate_with_tagged_dependencies_offline() {
    let directory = tempfile::tempdir().unwrap();
    let app = directory.path().join("app");
    fs::create_dir(&app).unwrap();
    let helper = directory.path().join("helpers");
    package(
        &helper,
        "helpers",
        "1.0.0",
        "require_once 'legacy.scripta'; function message() { return legacy() . ' tag free'; }",
    );
    fs::write(
        helper.join("legacy.scripta"),
        "<?scr function legacy() { return 'tagged'; }",
    )
    .unwrap();
    ok(&app, &["init"]);
    ok(&app, &["add", "helpers", "--path", "../helpers"]);
    fs::write(
        app.join("main.scripta"),
        "require 'helpers' as Helpers; echo Helpers::message();",
    )
    .unwrap();
    ok(&app, &["install", "--locked", "--offline"]);
    assert_eq!(ok(&app, &["run", "main.scripta"]), "tagged tag free");
    ok(&app, &["fmt", "main.scripta"]);
    assert!(
        !fs::read_to_string(app.join("main.scripta"))
            .unwrap()
            .contains("<?")
    );
    assert_eq!(ok(&app, &["run", "main.scripta"]), "tagged tag free");
}

#[test]
fn namespaced_packages_resolve_private_dependencies_and_reject_unsafe_names() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    fs::create_dir(&app).unwrap();
    package(
        &dir.path().join("template"),
        "scripta/template",
        "1.0.0",
        "require 'scripta/util' as Util; function render() { return Util::value(); }",
    );
    package(
        &dir.path().join("util"),
        "scripta/util",
        "1.0.0",
        "function value() { return 'namespaced'; }",
    );
    dependency(&dir.path().join("template"), "scripta/util", "../util");
    ok(&app, &["init"]);
    ok(&app, &["add", "scripta/template", "--path", "../template"]);
    fs::write(
        app.join("main.scripta"),
        "require 'scripta/template' as Template; echo Template::render();",
    )
    .unwrap();
    assert_eq!(ok(&app, &["run", "main.scripta"]), "namespaced");
    ok(&app, &["install", "--locked", "--offline"]);
    assert!(ok(&app, &["list", "--tree"]).contains("  scripta/util\t1.0.0\tpath"));
    for name in [
        "../template",
        "scripta/../template",
        "/template",
        "scripta/",
        "scripta//template",
        "Scripta/template",
        "scripta\\template",
    ] {
        fails(
            &app,
            &["add", name, "--path", "../template"],
            "invalid dependency name",
        );
    }
}

#[test]
fn local_index_search_add_and_override_work_without_network_or_runtime_index_access() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    fs::create_dir(&app).unwrap();
    package(
        &dir.path().join("template"),
        "scripta/template",
        "1.0.0",
        "function render() { return 'rendered'; }",
    );
    let index = dir.path().join("scripta-index.toml");
    fs::write(&index, "format = 1\n[packages.\"scripta/template\"]\ndescription = 'HTML templates'\nsource = { path = 'template', version = '^1.0' }\n").unwrap();
    let result = ok(
        dir.path(),
        &[
            "search",
            "HTML",
            "--index",
            "scripta-index.toml",
            "--offline",
        ],
    );
    assert!(result.contains("scripta/template\tHTML templates"));
    assert_eq!(
        ok(
            dir.path(),
            &["search", "missing", "--index", "scripta-index.toml"]
        ),
        "No matching packages\n"
    );
    ok(&app, &["init"]);
    use std::io::Write;
    writeln!(
        fs::OpenOptions::new()
            .append(true)
            .open(app.join("scripta.toml"))
            .unwrap(),
        "\n[registry]\nindex = '../scripta-index.toml'"
    )
    .unwrap();
    assert!(ok(&app, &["search", "template"]).contains("scripta/template"));
    ok(&app, &["add", "scripta/template", "--offline"]);
    let manifest = fs::read(app.join("scripta.toml")).unwrap();
    let lock = fs::read(app.join("scripta.lock")).unwrap();
    fails(
        &app,
        &["add", "scripta/template", "--version", "^2"],
        "does not satisfy",
    );
    fails(&app, &["add", "unknown"], "not found in index");
    fails(
        &app,
        &["add", "scripta/template", "--rev", "main"],
        "--rev requires a Git package",
    );
    assert_eq!(fs::read(app.join("scripta.toml")).unwrap(), manifest);
    assert_eq!(fs::read(app.join("scripta.lock")).unwrap(), lock);
    fs::remove_file(index).unwrap();
    fs::write(
        app.join("main.scripta"),
        "require 'scripta/template' as Template; echo Template::render();",
    )
    .unwrap();
    assert_eq!(ok(&app, &["run", "main.scripta"]), "rendered");
    ok(&app, &["install", "--locked", "--offline"]);
}

#[test]
fn remove_prunes_only_the_requested_graph_and_reuses_verified_snapshots() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    fs::create_dir(&app).unwrap();
    for name in ["a", "b"] {
        package(
            &dir.path().join(name),
            name,
            "1.0.0",
            "require 'util' as Util; function value() { return Util::value(); }",
        );
        dependency(&dir.path().join(name), "util", "../util");
    }
    package(
        &dir.path().join("util"),
        "util",
        "1.0.0",
        "function value() { return 'kept'; }",
    );
    ok(&app, &["init"]);
    assert_eq!(ok(&app, &["list"]), "No dependencies\n");
    for name in ["a", "b"] {
        ok(&app, &["add", name, "--path", &format!("../{name}")]);
    }
    let manifest = fs::read(app.join("scripta.toml")).unwrap();
    let lock = fs::read(app.join("scripta.lock")).unwrap();
    fails(&app, &["remove", "util"], "not a direct dependency");
    assert_eq!(fs::read(app.join("scripta.toml")).unwrap(), manifest);
    assert_eq!(fs::read(app.join("scripta.lock")).unwrap(), lock);
    fs::remove_dir_all(dir.path().join("a")).unwrap();
    fs::remove_dir_all(dir.path().join("b")).unwrap();
    fs::remove_dir_all(dir.path().join("util")).unwrap();
    ok(&app, &["remove", "a"]);
    assert!(!app.join(".scripta/packages/a").exists());
    assert!(
        app.join(".scripta/packages/b/.scripta/packages/util/main.scripta")
            .is_file()
    );
    fs::write(
        app.join("main.scripta"),
        "require 'b' as B; echo B::value();",
    )
    .unwrap();
    assert_eq!(ok(&app, &["run", "main.scripta"]), "kept");
    assert!(!ok(&app, &["list"]).contains("util"));
    assert!(ok(&app, &["list", "--tree"]).contains("  util\t1.0.0"));
    ok(&app, &["remove", "b"]);
    assert_eq!(ok(&app, &["list", "--tree"]), "No dependencies\n");
}

#[test]
fn failed_remove_preserves_metadata_and_retained_packages() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    fs::create_dir(&app).unwrap();
    ok(&app, &["init"]);
    for name in ["a", "b"] {
        package(&dir.path().join(name), name, "1.0.0", "echo 'ok';");
        ok(&app, &["add", name, "--path", &format!("../{name}")]);
    }
    let manifest = fs::read(app.join("scripta.toml")).unwrap();
    let lock = fs::read(app.join("scripta.lock")).unwrap();
    fs::write(
        app.join(".scripta/packages/b/main.scripta"),
        "echo 'tampered';",
    )
    .unwrap();
    fails(&app, &["remove", "a"], "checksum mismatch");
    assert_eq!(fs::read(app.join("scripta.toml")).unwrap(), manifest);
    assert_eq!(fs::read(app.join("scripta.lock")).unwrap(), lock);
    assert!(app.join(".scripta/packages/a/main.scripta").is_file());
    assert_eq!(
        fs::read(app.join(".scripta-install.lock")).unwrap(),
        b"SCRIPTA-INSTALL-LOCK-1\n"
    );
}

#[test]
fn outdated_reports_local_content_changes_without_writing_metadata_or_snapshots() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    fs::create_dir(&app).unwrap();
    let lib = dir.path().join("lib");
    package(&lib, "helpers", "1.0.0", "echo 'original';");
    ok(&app, &["init"]);
    ok(
        &app,
        &["add", "helpers", "--path", "../lib", "--version", "^1"],
    );
    assert_eq!(
        ok(&app, &["outdated", "--offline"]),
        "All dependencies are up to date\n"
    );
    let manifest = fs::read(app.join("scripta.toml")).unwrap();
    let lock = fs::read(app.join("scripta.lock")).unwrap();
    package(&lib, "helpers", "1.0.0", "echo 'changed';");
    assert!(ok(&app, &["outdated"]).contains("content changed"));
    package(&lib, "helpers", "2.0.0", "echo 'new';");
    assert!(
        ok(&app, &["outdated", "--offline"]).contains("helpers\t1.0.0\toutside constraint\t2.0.0")
    );
    assert_eq!(fs::read(app.join("scripta.toml")).unwrap(), manifest);
    assert_eq!(fs::read(app.join("scripta.lock")).unwrap(), lock);
    assert_eq!(
        ok(&app, &["list"]),
        "PACKAGE\tVERSION\tSOURCE\nhelpers\t1.0.0\tpath\n"
    );
    fs::write(app.join("main.scripta"), "require 'helpers';").unwrap();
    assert_eq!(ok(&app, &["run", "main.scripta"]), "original");
}

#[test]
fn outdated_checks_git_versions_and_moving_revisions_without_changing_the_lock() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    let repo = dir.path().join("repo");
    fs::create_dir(&app).unwrap();
    fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    let first = commit(&repo, "1.0.0", "one");
    let branch = git(&repo, &["branch", "--show-current"]);
    ok(&app, &["init"]);
    ok(
        &app,
        &["add", "helpers", "--git", "../repo", "--version", "^1"],
    );
    let lock = fs::read(app.join("scripta.lock")).unwrap();
    commit(&repo, "1.1.0", "minor");
    commit(&repo, "2.0.0", "major");
    assert!(ok(&app, &["outdated"]).contains("helpers\t1.0.0\t1.1.0\t2.0.0\tnew version"));
    assert_eq!(fs::read(app.join("scripta.lock")).unwrap(), lock);
    assert!(ok(&app, &["outdated", "--offline"]).contains("Git lookup skipped"));
    ok(
        &app,
        &["add", "helpers", "--git", "../repo", "--rev", &first],
    );
    assert_eq!(ok(&app, &["outdated"]), "All dependencies are up to date\n");
    ok(
        &app,
        &["add", "helpers", "--git", "../repo", "--rev", &branch],
    );
    commit(&repo, "2.1.0", "branch moved");
    assert!(ok(&app, &["outdated"]).contains("revision changed"));
    git(&repo, &["tag", "release", &first]);
    git(&repo, &["branch", "release"]);
    ok(
        &app,
        &["add", "helpers", "--git", "../repo", "--rev", "release"],
    );
    assert_eq!(ok(&app, &["outdated"]), "All dependencies are up to date\n");
    git(
        &repo,
        &[
            "-c",
            "user.name=Tests",
            "-c",
            "user.email=tests@example.invalid",
            "tag",
            "-a",
            "annotated",
            "-m",
            "annotated",
            &first,
        ],
    );
    ok(
        &app,
        &["add", "helpers", "--git", "../repo", "--rev", "annotated"],
    );
    assert_eq!(ok(&app, &["outdated"]), "All dependencies are up to date\n");
}

#[test]
fn git_hosted_index_lookup_installs_pinned_sources_and_honors_offline() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    let repo = dir.path().join("repo");
    let catalog = dir.path().join("catalog");
    for path in [&app, &repo, &catalog] {
        fs::create_dir(path).unwrap();
    }
    git(&repo, &["init", "-q"]);
    commit(&repo, "1.0.0", "from index");
    git(&catalog, &["init", "-q"]);
    let repo_url = git_file_url(&repo);
    fs::write(catalog.join("scripta-index.toml"), format!("format = 1\n[packages.helpers]\ndescription = 'Git library'\nsource = {{ git = '{repo_url}', version = '^1' }}\n")).unwrap();
    git(&catalog, &["add", "."]);
    git(
        &catalog,
        &[
            "-c",
            "user.name=Tests",
            "-c",
            "user.email=tests@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "index",
        ],
    );
    let catalog_url = git_file_url(&catalog);
    assert!(ok(dir.path(), &["search", "--index", &catalog_url]).contains("helpers\tGit library"));
    fails(
        dir.path(),
        &["search", "--index", &catalog_url, "--offline"],
        "offline lookup requires a local",
    );
    ok(&app, &["init"]);
    ok(&app, &["add", "helpers", "--index", &catalog_url]);
    fs::write(app.join("main.scripta"), "require 'helpers';").unwrap();
    assert_eq!(ok(&app, &["run", "main.scripta"]), "from index");
    let lock = fs::read(app.join("scripta.lock")).unwrap();
    ok(&app, &["install", "--locked", "--offline"]);
    assert_eq!(fs::read(app.join("scripta.lock")).unwrap(), lock);
    #[cfg(unix)]
    {
        let index_file = catalog.join("scripta-index.toml");
        fs::remove_file(&index_file).unwrap();
        std::os::unix::fs::symlink(dir.path().join("private-index.toml"), &index_file).unwrap();
        git(&catalog, &["add", "."]);
        git(
            &catalog,
            &[
                "-c",
                "user.name=Tests",
                "-c",
                "user.email=tests@example.invalid",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-qm",
                "reject symlink",
            ],
        );
        fails(
            &app,
            &["search", "--index", &catalog_url],
            "must not be a symlink",
        );
        assert_eq!(fs::read(app.join("scripta.lock")).unwrap(), lock);
    }
}

#[test]
fn index_limits_invalid_sources_and_command_options_fail_before_project_mutation() {
    let dir = tempfile::tempdir().unwrap();
    ok(dir.path(), &["init"]);
    let manifest = fs::read(dir.path().join("scripta.toml")).unwrap();
    fails(
        dir.path(),
        &["add", "helpers"],
        "no package index configured",
    );
    fails(dir.path(), &["search"], "no package index configured");
    for args in [
        vec!["list", "--bad"],
        vec!["outdated", "--bad"],
        vec!["search", "--index"],
        vec!["remove"],
        vec!["remove", "missing"],
        vec!["add", "helpers", "--offline", "--offline"],
    ] {
        let output = scripta(dir.path(), &args);
        assert!(!output.status.success(), "{args:?}");
    }
    let index = dir.path().join("index.toml");
    for (contents, error) in [
        ("format = 2\n[packages]\n", "unsupported package index"),
        (
            "format = 1\n[packages.\"../escape\"]\nsource = {path='lib'}",
            "invalid package index",
        ),
        (
            "format = 1\n[packages.helpers]\nsource = {path='lib', git='repo'}",
            "exactly one",
        ),
        (
            "format = 1\n[packages.helpers]\nsource = {git='repo', version='*', rev='HEAD'}",
            "both version and rev",
        ),
    ] {
        fs::write(&index, contents).unwrap();
        fails(dir.path(), &["search", "--index", "index.toml"], error);
    }
    let mut exact = b"format = 1\n[packages]\n#".to_vec();
    exact.resize(4 * 1024 * 1024, b'x');
    fs::write(&index, &exact).unwrap();
    assert_eq!(
        ok(
            dir.path(),
            &["search", "--index", "index.toml", "--offline"]
        ),
        "No matching packages\n"
    );
    exact.push(b'x');
    fs::write(&index, &exact).unwrap();
    fails(
        dir.path(),
        &["search", "--index", "index.toml"],
        "exceeds 4 MiB",
    );
    assert_eq!(fs::read(dir.path().join("scripta.toml")).unwrap(), manifest);
    assert!(!dir.path().join("scripta.lock").exists());
    assert!(!dir.path().join(".scripta").exists());
}

#[test]
fn package_help_and_environment_index_work_outside_a_project() {
    let dir = tempfile::tempdir().unwrap();
    let index = dir.path().join("index.toml");
    fs::write(
        &index,
        "format = 1\n[packages.helpers]\ndescription = 'local helpers'\nsource = {path='lib'}",
    )
    .unwrap();
    for command in [
        "add", "remove", "list", "outdated", "search", "install", "update", "init",
    ] {
        assert!(ok(dir.path(), &[command, "--help"]).contains("Usage: scripta init"));
    }
    let output = Command::new(env!("CARGO_BIN_EXE_scripta"))
        .current_dir(dir.path())
        .env("SCR_PACKAGE_INDEX", &index)
        .arg("search")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("helpers\tlocal helpers")
    );
}

#[test]
fn index_entry_and_description_limits_accept_exact_and_reject_plus_one() {
    let dir = tempfile::tempdir().unwrap();
    let index = dir.path().join("index.toml");
    let mut contents = String::from("format = 1\n");
    for i in 0..10_000 {
        contents.push_str(&format!("[packages.pkg{i}]\nsource = {{path='lib'}}\n"));
    }
    fs::write(&index, &contents).unwrap();
    assert_eq!(
        ok(dir.path(), &["search", "no-match", "--index", "index.toml"]),
        "No matching packages\n"
    );
    contents.push_str("[packages.extra]\nsource = {path='lib'}\n");
    fs::write(&index, &contents).unwrap();
    fails(
        dir.path(),
        &["search", "--index", "index.toml"],
        "10000 entries",
    );
    for length in [4096, 4097] {
        fs::write(
            &index,
            format!(
                "format = 1\n[packages.helpers]\ndescription = '{}'\nsource = {{path='lib'}}",
                "x".repeat(length)
            ),
        )
        .unwrap();
        if length == 4096 {
            assert!(ok(dir.path(), &["search", "--index", "index.toml"]).contains("helpers\t"));
        } else {
            fails(
                dir.path(),
                &["search", "--index", "index.toml"],
                "description exceeds 4096 bytes",
            );
        }
    }
}

#[test]
fn unqualified_owner_and_namespaced_packages_have_disjoint_storage() {
    let dir = tempfile::tempdir().unwrap();
    let app = dir.path().join("app");
    fs::create_dir(&app).unwrap();
    let owner = dir.path().join("owner");
    let template = dir.path().join("template");
    package(
        &owner,
        "scripta",
        "1.0.0",
        "function value() { return 'owner'; }",
    );
    fs::create_dir(owner.join("template")).unwrap();
    fs::write(owner.join("template/asset.txt"), "original asset").unwrap();
    package(
        &template,
        "scripta/template",
        "1.0.0",
        "function value() { return 'template'; }",
    );
    ok(&app, &["init"]);
    ok(&app, &["add", "scripta", "--path", "../owner"]);
    ok(&app, &["add", "scripta/template", "--path", "../template"]);
    fs::write(app.join("main.scripta"), "require 'scripta' as Owner; require 'scripta/template' as Template; echo Owner::value() . Template::value();").unwrap();
    assert_eq!(ok(&app, &["run", "main.scripta"]), "ownertemplate");
    assert_eq!(
        fs::read_to_string(app.join(".scripta/packages/scripta/template/asset.txt")).unwrap(),
        "original asset"
    );
    ok(&app, &["install", "--locked", "--offline"]);
    ok(&app, &["remove", "scripta"]);
    fs::write(
        app.join("main.scripta"),
        "require 'scripta/template' as Template; echo Template::value();",
    )
    .unwrap();
    assert_eq!(ok(&app, &["run", "main.scripta"]), "template");
    ok(&app, &["remove", "scripta/template"]);
    assert_eq!(ok(&app, &["list"]), "No dependencies\n");
}

#[cfg(unix)]
mod git_lifetime {
    use super::*;
    use std::{
        io::{Read, Write},
        os::unix::fs::PermissionsExt,
        path::PathBuf,
        process::{Child, ChildStdin, Stdio},
        sync::mpsc::{self, Receiver},
        thread,
        time::{Duration, Instant},
    };
    const LIMIT: usize = 4 * 1024 * 1024;
    struct Fixture {
        directory: tempfile::TempDir,
        app: PathBuf,
        control: PathBuf,
        tmp: PathBuf,
        bin: PathBuf,
    }
    impl Fixture {
        fn new() -> Self {
            let directory = tempfile::tempdir().unwrap();
            let app = directory.path().join("app");
            let control = directory.path().join("control");
            let tmp = directory.path().join("temporary");
            let bin = directory.path().join("bin");
            for path in [&app, &control, &tmp, &bin] {
                fs::create_dir(path).unwrap();
            }
            fs::write(app.join("scripta.toml"), "# preserve\r\n[dependencies.helper]\r\ngit='https://example.invalid/repo'\r\nrev='main'\r\n").unwrap();
            fs::write(
                bin.join("git"),
                r#"#!/bin/sh
ctl=$SCRIPTA_GIT_CONTROL
hooks=
for arg do
 case "$arg" in core.hooksPath=*) hooks=${arg#core.hooksPath=} ;; esac
done
[ "$GIT_TERMINAL_PROMPT" = 0 ] || exit 91
[ -d "$hooks" ] || exit 92
printf '%s\n' "$(dirname "$hooks")" > "$ctl/root"
printf '%s\n' "$$" > "$ctl/git.pid"
case "$SCRIPTA_GIT_MODE" in
 block)
  /bin/sh -c 'n=0; while [ "$n" -lt 6000 ] && [ -d "$SCRIPTA_GIT_CONTROL" ] && [ ! -e "$SCRIPTA_GIT_CONTROL/stop" ]; do printf x >> "$SCRIPTA_GIT_CONTROL/descendant-pulse"; n=$((n+1)); sleep 0.01; done' &
  printf '%s\n' "$!" > "$ctl/descendant.pid"
  printf ready > "$ctl/ready"
  n=0; while [ "$n" -lt 6000 ] && [ -d "$ctl" ] && [ ! -e "$ctl/stop" ]; do printf x >> "$ctl/pulse"; n=$((n+1)); sleep 0.01; done
  ;;
 exact) dd if=/dev/zero bs=1048576 count=4 2>/dev/null ;;
 stderr-exact) { dd if=/dev/zero bs=1048576 count=4 2>/dev/null; } >&2 ;;
 stdout-over) dd if=/dev/zero bs=1048576 count=4 2>/dev/null; printf x ;;
 stderr-over) { dd if=/dev/zero bs=1048576 count=4 2>/dev/null; printf x; } >&2 ;;
 invalid-utf8) printf '\377' ;;
 credential)
  printf 'secret-in-url' >&2
  dd if=/dev/zero bs=1024 count=32 2>/dev/null | tr '\000' x >&2
  printf 'https://user:secret-in-url@example.invalid/repo' >&2
  exit 1
  ;;
 ok) printf ok ;;
 *) exit 93 ;;
esac
"#,
            )
            .unwrap();
            fs::set_permissions(bin.join("git"), fs::Permissions::from_mode(0o700)).unwrap();
            Self {
                directory,
                app,
                control,
                tmp,
                bin,
            }
        }
        fn command(&self, mode: &str) -> Command {
            let mut paths = vec![self.bin.clone()];
            paths.extend(std::env::split_paths(
                &std::env::var_os("PATH").unwrap_or_default(),
            ));
            let mut command = Command::new(env!("CARGO_BIN_EXE_scripta"));
            command
                .current_dir(&self.app)
                .env("PATH", std::env::join_paths(paths).unwrap())
                .env("TMPDIR", &self.tmp)
                .env("SCRIPTA_GIT_CONTROL", &self.control)
                .env("SCRIPTA_GIT_MODE", mode)
                .env_remove("SCR_PACKAGE_INDEX");
            command
        }
        fn wait(&self, name: &str) {
            let start = Instant::now();
            while !self.control.join(name).exists() {
                assert!(
                    start.elapsed() < Duration::from_secs(10),
                    "missing Git checkpoint {name}"
                );
                thread::sleep(Duration::from_millis(5));
            }
        }
        fn empty(&self) {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let mut complete = true;
                for entry in fs::read_dir(&self.tmp).unwrap() {
                    let entry = entry.unwrap();
                    assert!(
                        entry
                            .file_name()
                            .to_str()
                            .unwrap()
                            .starts_with(".scripta-git-recovery-"),
                        "unregistered Git temporary storage remained"
                    );
                    let registry = match
                    scr_stdlib::filesystem::temporary_recovery::Registry::open_for_current_user(
                        &entry.path(),
                    ) { Ok(registry) => registry, Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => { complete = false; continue; }, Err(error) => panic!("invalid recovery domain: {error}") };
                    match registry.generations() {
                        Ok(names) => complete &= names.is_empty(),
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            complete = false
                        }
                        Err(error) => panic!("invalid recovery ownership: {error}"),
                    }
                    complete &= fs::read_dir(entry.path()).unwrap().count() == 1;
                }
                if complete {
                    return;
                }
                assert!(
                    Instant::now() < deadline,
                    "owned Git storage or incomplete retirement remained"
                );
                thread::sleep(Duration::from_millis(5));
            }
        }
    }
    struct Process(Child);
    impl Drop for Process {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    type Reply = (serde_json::Value, Vec<u8>);
    fn read_frame(input: &mut impl Read) -> Option<Vec<u8>> {
        let mut header = [0; 4];
        if input.read_exact(&mut header).is_err() {
            return None;
        }
        let len = u32::from_be_bytes(header) as usize;
        assert!(len <= LIMIT);
        let mut bytes = vec![0; len];
        input.read_exact(&mut bytes).unwrap();
        Some(bytes)
    }
    fn write_frame(output: &mut impl Write, bytes: &[u8]) {
        output
            .write_all(&(bytes.len() as u32).to_be_bytes())
            .unwrap();
        output.write_all(bytes).unwrap();
        output.flush().unwrap();
    }
    struct Protocol {
        child: Process,
        input: Option<ChildStdin>,
        receive: Receiver<Reply>,
        root: PathBuf,
        storage: Option<scr_stdlib::filesystem::temporary_recovery::WorkerLease>,
    }
    impl Protocol {
        fn start(fixture: &Fixture, mode: &str) -> Self {
            let mut child = fixture
                .command(mode)
                .arg("__package-git-supervisor")
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let input = child.stdin.take();
            let mut stdout = child.stdout.take().unwrap();
            let (send, receive) = mpsc::sync_channel(1);
            thread::spawn(move || {
                while let Some(metadata) = read_frame(&mut stdout) {
                    let Some(bytes) = read_frame(&mut stdout) else {
                        break;
                    };
                    if send
                        .send((serde_json::from_slice(&metadata).unwrap(), bytes))
                        .is_err()
                    {
                        break;
                    }
                }
            });
            let mut client = Self {
                child: Process(child),
                input,
                receive,
                root: PathBuf::new(),
                storage: None,
            };
            let (ready, bytes) = client.reply();
            assert!(bytes.is_empty());
            client.root = ready["Ready"]["root"].as_str().unwrap().into();
            assert!(client.root.is_dir());
            let generation = client.root.parent().unwrap();
            let registry =
                scr_stdlib::filesystem::temporary_recovery::Registry::open_for_current_user(
                    generation.parent().unwrap(),
                )
                .unwrap();
            client.storage = Some(
                registry
                    .join_worker(generation.file_name().unwrap().to_str().unwrap())
                    .unwrap()
                    .unwrap(),
            );
            client
        }
        fn request(&mut self, args: &[&str]) {
            write_frame(
                self.input.as_mut().unwrap(),
                &serde_json::to_vec(&serde_json::json!({"version":1,"root":null,"args":args}))
                    .unwrap(),
            );
        }
        fn reply(&self) -> Reply {
            self.receive.recv_timeout(Duration::from_secs(10)).unwrap()
        }
        fn finish(&mut self) -> Reply {
            self.storage.take();
            self.input.take();
            let reply = self.reply();
            let start = Instant::now();
            loop {
                if self.child.0.try_wait().unwrap().is_some() {
                    break;
                }
                assert!(start.elapsed() < Duration::from_secs(10));
                thread::sleep(Duration::from_millis(5));
            }
            reply
        }
    }
    #[test]
    fn idle_supervisor_death_preserves_cli_leases_and_restart_recovers_abandoned_storage() {
        let fixture = Fixture::new();
        let mut client = Protocol::start(&fixture, "ok");
        let original = client.root.clone();
        fs::write(original.join("cli-staging"), b"keep while CLI lives\r\n").unwrap();
        client.child.0.kill().unwrap();
        client.child.0.wait().unwrap();
        let mut another = Protocol::start(&fixture, "ok");
        assert_eq!(
            fs::read(original.join("cli-staging")).unwrap(),
            b"keep while CLI lives\r\n"
        );
        assert!(another.finish().0["Stopped"]["error"].is_null());
        client.storage.take();
        drop(client);
        let deadline = Instant::now() + Duration::from_secs(10);
        while original.exists() {
            let mut restarted = Protocol::start(&fixture, "ok");
            assert!(restarted.finish().0["Stopped"]["error"].is_null());
            assert!(
                Instant::now() < deadline,
                "abandoned idle storage was not recovered"
            );
        }
        fixture.empty();
    }
    #[test]
    fn restart_replays_confirmed_cleanup_and_preserves_replaced_storage() {
        use scr_stdlib::filesystem::temporary_recovery::Registry;
        let fixture = Fixture::new();
        let registry =
            Registry::open_or_create_for_current_user(&fixture.tmp, "git-recovery").unwrap();
        let mut owner = registry.reserve().unwrap();
        let root = owner.create_managed_directory().unwrap();
        fs::create_dir(root.join("partial")).unwrap();
        fs::write(root.join("partial/data"), b"owned").unwrap();
        owner.confirm_shutdown().unwrap();
        let name = owner.generation().to_owned();
        drop(owner);
        let mut claim = registry.try_claim(&name).unwrap().unwrap();
        claim.begin_cleanup().unwrap();
        drop(claim);
        let mut client = Protocol::start(&fixture, "ok");
        assert!(!root.exists());
        assert!(client.finish().0["Stopped"]["error"].is_null());
        fixture.empty();
        let mut owner = registry.reserve().unwrap();
        let root = owner.create_managed_directory().unwrap();
        drop(owner);
        let moved = fixture.directory.path().join("moved-owned");
        fs::rename(&root, &moved).unwrap();
        fs::create_dir(&root).unwrap();
        fs::write(root.join("sentinel"), b"foreign\r\n").unwrap();
        let mut client = Protocol::start(&fixture, "ok");
        assert!(client.finish().0["Stopped"]["error"].is_null());
        assert_eq!(fs::read(root.join("sentinel")).unwrap(), b"foreign\r\n");
        assert!(moved.is_dir());
    }
    #[test]
    fn startup_recovers_a_bounded_batch_and_later_commands_finish_the_backlog() {
        use scr_stdlib::filesystem::temporary_recovery::Registry;
        let fixture = Fixture::new();
        let registry =
            Registry::open_or_create_for_current_user(&fixture.tmp, "git-recovery").unwrap();
        for _ in 0..17 {
            let mut owner = registry.reserve().unwrap();
            owner.create_managed_directory().unwrap();
        }
        let mut first = Protocol::start(&fixture, "ok");
        assert!(first.finish().0["Stopped"]["error"].is_null());
        assert_eq!(registry.generations().unwrap().len(), 1);
        let mut second = Protocol::start(&fixture, "ok");
        assert!(second.finish().0["Stopped"]["error"].is_null());
        fixture.empty();
    }
    #[test]
    fn supervisor_death_during_git_retains_unconfirmed_writer_storage() {
        let fixture = Fixture::new();
        let mut client = Protocol::start(&fixture, "block");
        client.request(&["--version"]);
        fixture.wait("ready");
        let root = client.root.clone();
        client.child.0.kill().unwrap();
        client.child.0.wait().unwrap();
        client.storage.take();
        drop(client);
        fs::write(fixture.control.join("stop"), b"stop bounded fixture").unwrap();
        let mut restarted = Protocol::start(&fixture, "ok");
        assert!(restarted.finish().0["Stopped"]["error"].is_null());
        assert!(root.is_dir(), "unconfirmed Git storage was deleted");
        let generation = root.parent().unwrap();
        let registry = scr_stdlib::filesystem::temporary_recovery::Registry::open_for_current_user(
            generation.parent().unwrap(),
        )
        .unwrap();
        let name = generation.file_name().unwrap().to_str().unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut claim = loop {
            if let Some(claim) = registry.try_claim(name).unwrap() {
                break claim;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        };
        assert!(claim.begin_managed_recovery().is_err());
        assert!(root.is_dir());
    }
    impl Drop for Protocol {
        fn drop(&mut self) {
            self.input.take();
            let start = Instant::now();
            while self.child.0.try_wait().ok().flatten().is_none()
                && start.elapsed() < Duration::from_secs(2)
            {
                thread::sleep(Duration::from_millis(5));
            }
        }
    }
    fn dead(pid: &str) -> bool {
        !Command::new("kill")
            .args(["-0", pid])
            .stderr(Stdio::null())
            .status()
            .unwrap()
            .success()
    }
    #[test]
    fn force_killed_cli_stops_git_descendants_and_reclaims_clone_and_index_storage() {
        for index in [false, true] {
            let fixture = Fixture::new();
            let original = fs::read(fixture.app.join("scripta.toml")).unwrap();
            let arguments = if index {
                vec!["search", "--index", "https://example.invalid/index"]
            } else {
                vec!["install"]
            };
            let mut command = fixture.command("block");
            command
                .args(arguments)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            let mut parent = Process(command.spawn().unwrap());
            fixture.wait("ready");
            let git = fs::read_to_string(fixture.control.join("git.pid")).unwrap();
            let descendant = fs::read_to_string(fixture.control.join("descendant.pid")).unwrap();
            let root = PathBuf::from(
                fs::read_to_string(fixture.control.join("root"))
                    .unwrap()
                    .trim(),
            );
            assert!(root.starts_with(fs::canonicalize(&fixture.tmp).unwrap()));
            assert!(root.is_dir());
            parent.0.kill().unwrap();
            parent.0.wait().unwrap();
            let start = Instant::now();
            while root.exists() || !dead(git.trim()) || !dead(descendant.trim()) {
                assert!(
                    start.elapsed() < Duration::from_secs(10),
                    "Git or its owned storage outlived a killed CLI"
                );
                thread::sleep(Duration::from_millis(10));
            }
            fixture.empty();
            assert_eq!(
                fs::read(fixture.app.join("scripta.toml")).unwrap(),
                original
            );
            assert!(!fixture.app.join("scripta.lock").exists());
            if !index {
                let result = fixture
                    .command("ok")
                    .args(["install", "--offline"])
                    .output()
                    .unwrap();
                assert!(!result.status.success());
                assert!(
                    String::from_utf8_lossy(&result.stderr)
                        .contains("offline installation cannot fetch")
                );
                assert!(!fixture.app.join(".scripta/install-transaction").exists());
                fixture.empty();
            }
        }
    }
    #[test]
    fn supervised_git_stream_limits_are_exact_and_failures_close_owned_storage() {
        for mode in [
            "exact",
            "stderr-exact",
            "stdout-over",
            "stderr-over",
            "credential",
        ] {
            let fixture = Fixture::new();
            let mut client = Protocol::start(&fixture, mode);
            client.request(&[
                "ls-remote",
                "https://user:secret-in-url@example.invalid/repo",
            ]);
            let (reply, bytes) = client.reply();
            if matches!(mode, "exact" | "stderr-exact") {
                assert!(reply["Output"]["error"].is_null());
                assert_eq!(bytes.len(), if mode == "exact" { LIMIT } else { 0 });
            } else {
                let error = reply["Output"]["error"].as_str().unwrap();
                assert!(bytes.is_empty());
                assert!(!error.contains("secret-in-url"));
                assert!(
                    error.contains(if mode == "credential" {
                        "REDACTED"
                    } else {
                        "4 MiB"
                    }),
                    "{error}"
                );
            }
            let (stopped, bytes) = client.finish();
            assert!(stopped["Stopped"]["error"].is_null());
            assert!(bytes.is_empty());
            fixture.empty();
        }
    }
    #[test]
    fn cli_git_failures_report_bounded_errors_and_leave_recoverable_project_state() {
        for mode in ["stdout-over", "stderr-over", "invalid-utf8", "credential"] {
            let fixture = Fixture::new();
            let before = fs::read(fixture.app.join("scripta.toml")).unwrap();
            let result = fixture.command(mode).arg("install").output().unwrap();
            assert!(!result.status.success());
            let error = String::from_utf8_lossy(&result.stderr);
            assert!(
                error.contains(match mode {
                    "invalid-utf8" => "not UTF-8",
                    "credential" => "REDACTED",
                    _ => "4 MiB",
                }),
                "{error}"
            );
            assert!(!error.contains("secret-in-url"));
            assert!(error.len() < 20 * 1024);
            fixture.empty();
            assert_eq!(fs::read(fixture.app.join("scripta.toml")).unwrap(), before);
            assert!(!fixture.app.join("scripta.lock").exists());
            assert!(!fixture.app.join(".scripta/install-transaction").exists());
        }
    }
    #[test]
    fn replaced_supervisor_root_is_preserved_and_cleanup_failure_is_reported() {
        let fixture = Fixture::new();
        let mut client = Protocol::start(&fixture, "ok");
        let outside = fixture.directory.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("sentinel"), b"keep").unwrap();
        let moved = fixture.directory.path().join("moved");
        fs::rename(&client.root, &moved).unwrap();
        std::os::unix::fs::symlink(&outside, &client.root).unwrap();
        let (reply, _) = client.finish();
        assert!(
            reply["Stopped"]["error"]
                .as_str()
                .unwrap()
                .contains("cleanup failed")
        );
        assert_eq!(fs::read(outside.join("sentinel")).unwrap(), b"keep");
        assert!(moved.is_dir());
        assert!(
            fs::symlink_metadata(&client.root)
                .unwrap()
                .file_type()
                .is_symlink()
        );
    }
    #[test]
    fn configured_symlink_and_default_temporary_parents_are_supported() {
        let mut fixture = Fixture::new();
        let physical = fixture.tmp.clone();
        let alias = fixture.directory.path().join("temporary-alias");
        std::os::unix::fs::symlink(&physical, &alias).unwrap();
        fixture.tmp = alias.clone();
        let mut client = Protocol::start(&fixture, "ok");
        assert!(
            client
                .root
                .starts_with(fs::canonicalize(&physical).unwrap())
        );
        client.request(&["--version"]);
        let (reply, bytes) = client.reply();
        assert!(reply["Output"]["error"].is_null());
        assert_eq!(bytes, b"ok");
        assert!(client.finish().0["Stopped"]["error"].is_null());
        fixture.empty();
        assert!(
            fs::symlink_metadata(&alias)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        for explicit_tmp in [true, false] {
            let mut command = fixture.command("credential");
            if explicit_tmp {
                command.env("TMPDIR", "/tmp");
            } else {
                command.env_remove("TMPDIR");
            }
            let output = command.arg("install").output().unwrap();
            assert!(!output.status.success());
            assert!(String::from_utf8_lossy(&output.stderr).contains("REDACTED"));
            let root = PathBuf::from(
                fs::read_to_string(fixture.control.join("root"))
                    .unwrap()
                    .trim(),
            );
            if explicit_tmp {
                assert!(root.starts_with(fs::canonicalize("/tmp").unwrap()));
            } else {
                assert!(root.is_absolute());
            }
            assert!(!root.exists());
            assert!(!fixture.app.join(".scripta/install-transaction").exists());
        }
    }
    #[test]
    fn non_utf8_temporary_parent_is_rejected_before_filesystem_access() {
        use std::os::unix::ffi::OsStringExt;
        let fixture = Fixture::new();
        let path = fixture
            .directory
            .path()
            .join(std::ffi::OsString::from_vec(b"non-utf8-\xff".to_vec()));
        let before = fs::read_dir(fixture.directory.path()).unwrap().count();
        let output = fixture
            .command("ok")
            .env("TMPDIR", &path)
            .arg("install")
            .output()
            .unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("UTF-8"));
        assert_eq!(
            fs::read_dir(fixture.directory.path()).unwrap().count(),
            before
        );
        fixture.empty();
        assert!(!path.exists());
        assert!(!fixture.app.join(".scripta/install-transaction").exists());
    }
    #[test]
    fn malformed_supervisor_requests_are_bounded_and_cleanup_the_owned_root() {
        for bytes in [
            b"{".to_vec(),
            serde_json::to_vec(&serde_json::json!({"version":1,"root":null,"args":[]})).unwrap(),
            serde_json::to_vec(&serde_json::json!({"version":2,"root":null,"args":["x"]})).unwrap(),
            serde_json::to_vec(&serde_json::json!({"version":1,"root":null,"args":vec!["x";257]}))
                .unwrap(),
            serde_json::to_vec(
                &serde_json::json!({"version":1,"root":null,"args":["x"],"unknown":true}),
            )
            .unwrap(),
        ] {
            let fixture = Fixture::new();
            let mut client = Protocol::start(&fixture, "ok");
            write_frame(client.input.as_mut().unwrap(), &bytes);
            let (reply, _) = client.finish();
            assert!(reply.get("Stopped").is_some());
            fixture.empty();
        }
        for header in [(1024u32 * 1024 + 1).to_be_bytes().to_vec(), vec![0, 0]] {
            let fixture = Fixture::new();
            let mut client = Protocol::start(&fixture, "ok");
            client.input.as_mut().unwrap().write_all(&header).unwrap();
            let (reply, _) = client.finish();
            assert!(reply.get("Stopped").is_some());
            fixture.empty();
        }
    }
}
