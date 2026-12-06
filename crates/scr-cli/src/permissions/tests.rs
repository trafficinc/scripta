use super::*;
#[cfg(not(windows))]
use scr_runtime::permissions::Decision;
use scr_runtime::permissions::{NetworkOperation, Operation};
use std::{ffi::OsString, io::Cursor};

fn options(args: &[&str]) -> Options {
    let args = args.iter().map(OsString::from).collect::<Vec<_>>();
    let (options, consumed) = Options::prefix(&args).unwrap();
    assert_eq!(consumed, args.len());
    options
}
fn apply(prepared: &Prepared) -> scr_runtime::RuntimeOptions {
    let mut runtime = scr_runtime::RuntimeOptions::default();
    prepared.apply(&mut runtime).unwrap();
    runtime
}
#[cfg(not(windows))]
fn read_decision(prepared: &Prepared, path: &Path) -> Decision {
    let runtime = apply(prepared);
    let resource = Resource::Path(PathResource::new(resolve_scope(path).unwrap().0).unwrap());
    runtime
        .context
        .permissions
        .manager()
        .authorize(Operation::resource(Permission::Read, &resource).unwrap())
}
fn policy(root: &Path, text: &str) -> PathBuf {
    let path = root.join("selected.toml");
    fs::write(&path, text).unwrap();
    path
}

#[test]
fn flags_stop_at_source_and_reject_malformed_unknown_and_empty_resources() {
    let args = [
        "--allow-read",
        "app.scripta",
        "--deny-read",
        "--policy=script-data",
    ]
    .map(OsString::from);
    let (_, consumed) = Options::prefix(&args).unwrap();
    assert_eq!(consumed, 1);
    for args in [
        vec!["-A", "--allow-read"],
        vec!["--deny-env="],
        vec!["--allow-read=a,,b"],
        vec!["--allow-secret=x"],
        vec!["--policy"],
        vec!["--policy="],
        vec!["--policy=a", "--policy=b"],
        vec!["--allow-sys=x"],
        vec!["--no-prompt=yes"],
        vec!["--allow-ffi"],
        vec!["--allow-env=API_KEY=secret"],
    ] {
        let args = args.iter().map(OsString::from).collect::<Vec<_>>();
        assert!(Options::prefix(&args).is_err(), "{args:?}");
    }
    let list = (0..=MAX_ENTRIES)
        .map(|_| "NAME")
        .collect::<Vec<_>>()
        .join(",");
    assert!(Options::prefix(&[format!("--allow-env={list}").into()]).is_err());
}

#[test]
fn strict_manifest_permissions_validate_without_probing_untrusted_resources() {
    let root = tempfile::tempdir().unwrap();
    for ending in ["\n", "\r\n"] {
        fs::write(
            root.path().join("scripta.toml"),
            [
                "[permissions]",
                "read = ['does/not/exist/']",
                "run = ['not-installed']",
                "db = ['inventory']",
                "sys = false",
                "ffi = false",
            ]
            .join(ending),
        )
        .unwrap();
        crate::packages::check_execution(root.path()).unwrap();
    }
    for body in [
        "all=true",
        "enabled='false'",
        "read=[]",
        "read=[true]",
        "sys=['bad']",
        "ffi=true",
        "enabled=false\nread=false",
        "read=true\n[permissions.deny]\nunknown=true",
    ] {
        fs::write(
            root.path().join("scripta.toml"),
            format!("[permissions]\n{body}\n"),
        )
        .unwrap();
        assert!(
            crate::packages::check_execution(root.path()).is_err(),
            "{body}"
        );
    }
    for body in [
        "[permissions]\nenabled=false",
        "[permissions]\nread=true",
        "[permissions]\nread=false",
    ] {
        fs::write(root.path().join("scripta.toml"), body).unwrap();
        let prepared = Options::default().prepare(root.path()).unwrap();
        assert_eq!(prepared.mode, LaunchMode::Legacy);
    }
}

#[cfg(not(windows))]
#[test]
fn selected_and_cli_paths_have_distinct_anchors_and_denies_win_in_any_order() {
    let root = tempfile::tempdir().unwrap();
    let selected = root.path().join("policy");
    fs::create_dir(&selected).unwrap();
    fs::create_dir(selected.join("data")).unwrap();
    fs::create_dir(root.path().join("data")).unwrap();
    let path = policy(
        &selected,
        "[permissions]\nread=['./data/']\n[permissions.deny]\nread=['./data/private']\n",
    );
    let prepared = options(&["--policy", path.to_str().unwrap(), "--allow-read=./data/"])
        .prepare(root.path())
        .unwrap();
    assert!(read_decision(&prepared, &selected.join("data/file")).is_allowed());
    assert!(read_decision(&prepared, &root.path().join("data/file")).is_allowed());
    assert!(!read_decision(&prepared, &selected.join("data/private")).is_allowed());
    for flags in [
        vec!["--allow-read", "--deny-read=./secret"],
        vec!["--deny-read=./secret", "--allow-read"],
    ] {
        let prepared = options(&flags).prepare(root.path()).unwrap();
        assert!(!read_decision(&prepared, &root.path().join("secret")).is_allowed());
        assert!(read_decision(&prepared, &root.path().join("public")).is_allowed());
        assert!(
            !apply(&prepared)
                .context
                .permissions
                .allows_legacy("filesystem.read")
        );
    }
}

#[cfg(not(windows))]
#[test]
fn missing_file_scope_never_becomes_a_directory_tree_implicitly() {
    let root = tempfile::tempdir().unwrap();
    let exact = options(&["--allow-read=./future"])
        .prepare(root.path())
        .unwrap();
    assert!(read_decision(&exact, &root.path().join("future")).is_allowed());
    assert!(!read_decision(&exact, &root.path().join("future/child")).is_allowed());
    let tree = options(&["--allow-read=./future/"])
        .prepare(root.path())
        .unwrap();
    assert!(read_decision(&tree, &root.path().join("future/child")).is_allowed());
    assert!(!root.path().join("future").exists());
}

#[test]
fn explicit_mode_conflicts_and_invalid_selected_files_never_fall_back() {
    let root = tempfile::tempdir().unwrap();
    for body in [
        "[permissions]\nenabled=false\nread=false",
        "[permissions]\nunknown=true",
        "[permissions]\nffi=true",
        "[permissions]\nread=[]",
        "[permissions",
    ] {
        let path = policy(root.path(), body);
        assert!(
            options(&["-A", "--policy", path.to_str().unwrap()])
                .prepare(root.path())
                .is_err(),
            "{body}"
        );
    }
    let path = policy(root.path(), "[permissions]\nread=true\n");
    assert!(
        options(&["-A", "--policy", path.to_str().unwrap()])
            .prepare(root.path())
            .is_err()
    );
    assert!(
        options(&["-A", "--policy=missing.toml"])
            .prepare(root.path())
            .is_err()
    );
    let path = policy(root.path(), "[permissions]\nenabled=false\n");
    assert_eq!(
        options(&["--policy", path.to_str().unwrap()])
            .prepare(root.path())
            .unwrap()
            .mode,
        LaunchMode::Unrestricted
    );
    assert!(
        options(&["--policy", path.to_str().unwrap(), "--deny-read"])
            .prepare(root.path())
            .unwrap_err()
            .starts_with("permission configuration:")
    );
    assert!(
        options(&["--policy", path.to_str().unwrap(), "--no-prompt"])
            .prepare(root.path())
            .unwrap()
            .no_prompt
    );
    let path = policy(root.path(), "[package]\nname='app'\nversion='0.1.0'\n");
    assert_eq!(
        options(&["--policy", path.to_str().unwrap()])
            .prepare(root.path())
            .unwrap()
            .mode,
        LaunchMode::Restricted
    );
}

#[test]
fn startup_wire_is_immutable_bounded_strict_and_cannot_reread_selected_policy() {
    let root = tempfile::tempdir().unwrap();
    let path = policy(root.path(), "[permissions]\nwrite=false\n");
    let prepared = options(&["--policy", path.to_str().unwrap()])
        .prepare(root.path())
        .unwrap();
    fs::write(path, "[permissions]\nenabled=false\n").unwrap();
    let decoded = Prepared::decode(&prepared.encode().unwrap()).unwrap();
    assert!(
        !apply(&decoded)
            .context
            .permissions
            .allows_legacy("filesystem.write")
    );
    for bytes in [b"".as_slice(),br#"{}"#,br#"{"version":1,"mode":"legacy","no_prompt":true,"shell_opt_in":false,"rules":[],"unknown":true}"#] { assert!(Prepared::decode(bytes).is_err()); }
    assert!(Prepared::decode(&vec![b' '; MAX_STARTUP_BYTES + 1]).is_err());
    assert!(read_document_handle(Cursor::new(vec![b'x'; MAX_DOCUMENT_BYTES])).is_ok());
    assert!(read_document_handle(Cursor::new(vec![b'x'; MAX_DOCUMENT_BYTES + 1])).is_err());
    assert!(read_document_handle(Cursor::new(b"\xff")).is_err());
}

#[test]
fn net_uses_existing_idna_url_normalization_without_dns_or_connections() {
    let root = tempfile::tempdir().unwrap();
    let prepared = options(&["--allow-net=münich.example:443,127.1:8080"])
        .prepare(root.path())
        .unwrap();
    let runtime = apply(&Prepared::decode(&prepared.encode().unwrap()).unwrap());
    let resource = Resource::Network {
        endpoint: Endpoint::new("xn--mnich-kva.example", Some(443)).unwrap(),
        peer: "192.0.2.1".parse().unwrap(),
        operation: NetworkOperation::Connect,
    };
    assert!(
        runtime
            .context
            .permissions
            .manager()
            .authorize(Operation::resource(Permission::Net, &resource).unwrap())
            .is_allowed()
    );
    assert!(normalize_endpoint("[::1]:443").is_ok());
    for value in [
        "https://user:secret@example.com/",
        "example.com:0",
        "[bad]",
        "example.com:443:443",
    ] {
        assert!(normalize_endpoint(value).is_err());
    }
}

#[test]
fn scoped_run_requires_launch_adapter_and_named_db_requires_trusted_registry() {
    let root = tempfile::tempdir().unwrap();
    assert!(
        options(&["--allow-run=git"])
            .prepare(root.path())
            .unwrap_err()
            .contains("launch adapter")
    );
    assert!(
        options(&["--allow-db=inventory"])
            .prepare(root.path())
            .unwrap_err()
            .contains("connection registry")
    );
    let prepared = options(&["--allow-run"]).prepare(root.path()).unwrap();
    apply(&prepared)
        .context
        .permissions
        .require("process.shell")
        .unwrap();
}

#[test]
fn explicit_policy_never_overrides_immutable_host_ceilings_or_changed_authority() {
    let root = tempfile::tempdir().unwrap();
    let prepared = options(&["-A"]).prepare(root.path()).unwrap();
    let mut runtime = scr_runtime::RuntimeOptions::default();
    runtime.context.permissions = scr_runtime::PermissionConfig::from_manager(
        PermissionManager::new(Policy::unrestricted(), Policy::default()).unwrap(),
    );
    prepared.apply(&mut runtime).unwrap();
    assert!(!runtime.context.permissions.allows_legacy("filesystem.read"));
    let mut runtime = scr_runtime::RuntimeOptions::default();
    runtime
        .context
        .permissions
        .manager()
        .revoke(Rule::all(Permission::Read))
        .unwrap();
    assert!(prepared.apply(&mut runtime).is_err());
}

#[cfg(windows)]
#[test]
fn canonical_windows_scopes_fail_closed_until_native_adapters_exist() {
    let root = tempfile::tempdir().unwrap();
    assert!(
        options(&["--allow-read=./future"])
            .prepare(root.path())
            .is_err()
    );
}

#[test]
fn rule_and_resource_limits_accept_exact_and_reject_plus_one() {
    let root = tempfile::tempdir().unwrap();
    let flags = vec![OsString::from("--allow-env=NAME"); MAX_ENTRIES];
    let (options, consumed) = Options::prefix(&flags).unwrap();
    assert_eq!(consumed, MAX_ENTRIES);
    let prepared = options.prepare(root.path()).unwrap();
    assert_eq!(prepared.rules.len(), MAX_ENTRIES);
    let mut oversized = flags;
    oversized.push(OsString::from("--allow-env=NAME"));
    assert!(Options::prefix(&oversized).is_err());
    let exact = format!("--allow-env={}", "N".repeat(MAX_RESOURCE_BYTES));
    assert!(Options::prefix(&[exact.into()]).is_ok());
    let oversized = format!("--allow-env={}", "N".repeat(MAX_RESOURCE_BYTES + 1));
    assert!(Options::prefix(&[oversized.into()]).is_err());
    let mut packet = serde_json::to_value(prepared).unwrap();
    packet["rules"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"category":"env","deny":false,"scope":{"kind":"all"}}));
    assert!(Prepared::decode(&serde_json::to_vec(&packet).unwrap()).is_err());
}

#[cfg(unix)]
#[test]
fn permission_prefix_rejects_invalid_utf8_but_post_source_arguments_stay_native() {
    use std::os::unix::ffi::OsStringExt;
    let invalid = OsString::from_vec(b"--allow-env=\xff".to_vec());
    assert!(Options::prefix(std::slice::from_ref(&invalid)).is_err());
    let parsed = crate::args::parse([
        OsString::from("run"),
        OsString::from("-A"),
        OsString::from("app.scripta"),
        invalid.clone(),
    ])
    .unwrap();
    let crate::args::Command::Configured { command, .. } = parsed else {
        panic!("missing prefix");
    };
    let crate::args::Command::Run { arguments, .. } = *command else {
        panic!("missing run");
    };
    assert_eq!(arguments, vec![invalid]);
}

#[cfg(unix)]
#[test]
fn opened_policy_read_is_bound_to_descriptor_across_path_replacement() {
    let root = tempfile::tempdir().unwrap();
    let path = policy(root.path(), "[permissions]\nwrite=false\n");
    let opened = fs::File::open(&path).unwrap();
    fs::rename(&path, root.path().join("old.toml")).unwrap();
    fs::write(&path, "[permissions]\nenabled=false\n").unwrap();
    assert_eq!(
        read_document_handle(opened).unwrap(),
        "[permissions]\nwrite=false\n"
    );
}

#[cfg(unix)]
#[test]
fn compiled_directory_identity_cannot_be_substituted_before_worker_installation() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("data");
    fs::create_dir(&path).unwrap();
    let prepared = options(&["--allow-read=./data/"])
        .prepare(root.path())
        .unwrap();
    fs::rename(&path, root.path().join("retained")).unwrap();
    fs::create_dir(&path).unwrap();
    let packet = Prepared::decode(&prepared.encode().unwrap()).unwrap();
    let mut runtime = scr_runtime::RuntimeOptions::default();
    assert!(
        packet
            .apply(&mut runtime)
            .unwrap_err()
            .contains("root changed")
    );
}

#[test]
fn selected_registry_paths_and_worker_binding_are_immutable_and_debug_redacted() {
    let root = tempfile::tempdir().unwrap();
    let selected = root.path().join("trusted");
    fs::create_dir(&selected).unwrap();
    policy(
        &selected,
        "[permissions]\ndb=['inventory']\n[permissions.connections.inventory]\ndsn='sqlite:data.db'\npassword='never-display-this'\n[permissions.connections.inventory.options]\ntlsCaFile='ca.pem'\n",
    );
    let prepared = options(&["--policy=trusted/selected.toml"])
        .prepare(root.path())
        .unwrap();
    assert!(!format!("{prepared:?}").contains("never-display-this"));
    let packet = prepared.encode().unwrap();
    policy(&selected, "[permissions]\ndb=true\n");
    let worker = apply(&Prepared::decode(&packet).unwrap());
    let binding = &worker.context.database_bindings[0];
    assert_eq!(
        binding.dsn,
        format!("sqlite:{}", selected.join("data.db").display())
    );
    assert_eq!(binding.password, "never-display-this");
    let scr_runtime::DatabaseOption::Text(ca) = &binding.options["tlsCaFile"] else {
        panic!("expected path");
    };
    assert_eq!(Path::new(ca), selected.join("ca.pem"));
    assert!(!format!("{binding:?}").contains("never-display-this"));
}
