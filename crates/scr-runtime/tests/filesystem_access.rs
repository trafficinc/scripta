#![cfg(unix)]
use scr_runtime::{
    PermissionConfig,
    permissions::{
        Limits, PathResource, Permission, PermissionManager, Policy, Resource, Rule, Scope,
    },
};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "scripta-permission-fs-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(fs::canonicalize(path).unwrap())
    }
    fn path(&self, path: &str) -> PathBuf {
        self.0.join(path)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn tree(permission: Permission, path: &Path) -> Rule {
    Rule::new(permission, Scope::Tree(PathResource::new(path).unwrap())).unwrap()
}
fn config(grants: Vec<Rule>, denies: Vec<Rule>) -> PermissionConfig {
    PermissionConfig::from_manager(
        PermissionManager::new(
            Policy::restricted(grants, denies, Limits::default()).unwrap(),
            Policy::unrestricted(),
        )
        .unwrap(),
    )
}
#[test]
fn scopes_bind_reads_writes_and_metadata_to_pinned_directories() {
    let f = Fixture::new();
    fs::create_dir(f.path("data")).unwrap();
    fs::write(f.path("data/item"), "original").unwrap();
    let permissions = config(
        vec![
            tree(Permission::Read, &f.path("data")),
            tree(Permission::Write, &f.path("data")),
        ],
        vec![],
    );
    fs::rename(f.path("data"), f.path("retained")).unwrap();
    fs::create_dir(f.path("data")).unwrap();
    fs::write(f.path("data/item"), "replacement").unwrap();
    let mut input = permissions
        .open_scoped_file(&f.path("data/item"), false, false)
        .unwrap();
    let mut text = String::new();
    input.read_to_string(&mut text).unwrap();
    assert_eq!(text, "original");
    assert_eq!(input.metadata().unwrap().len(), 8);
    let mut output = permissions
        .open_scoped_file(&f.path("data/item"), true, false)
        .unwrap();
    output.write_all(b"updated").unwrap();
    assert_eq!(fs::read(f.path("retained/item")).unwrap(), b"updated");
    assert_eq!(fs::read(f.path("data/item")).unwrap(), b"replacement");
}
#[test]
fn descendant_denies_final_links_and_escaping_aliases_never_expose_or_mutate_targets() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    fs::create_dir_all(f.path("data/private")).unwrap();
    fs::create_dir(f.path("outside")).unwrap();
    fs::write(f.path("data/private/item"), "private").unwrap();
    fs::write(f.path("outside/item"), "outside").unwrap();
    let permissions = config(
        vec![
            tree(Permission::Read, &f.path("data")),
            tree(Permission::Write, &f.path("data")),
        ],
        vec![
            tree(Permission::Read, &f.path("data/private")),
            tree(Permission::Write, &f.path("data/private")),
        ],
    );
    symlink("private", f.path("data/alias")).unwrap();
    symlink("../outside", f.path("data/escape")).unwrap();
    symlink("../outside/item", f.path("data/link")).unwrap();
    for path in [
        "data/private/item",
        "data/alias/item",
        "data/escape/item",
        "data/link",
    ] {
        assert!(
            permissions
                .open_scoped_file(&f.path(path), false, false)
                .is_err(),
            "{path}"
        );
        assert!(
            permissions
                .open_scoped_file(&f.path(path), true, false)
                .is_err(),
            "{path}"
        );
    }
    assert_eq!(fs::read(f.path("outside/item")).unwrap(), b"outside");
    assert_eq!(fs::read(f.path("data/private/item")).unwrap(), b"private");
}
#[test]
fn held_files_recheck_revocation_and_cleanup_requires_no_authority() {
    let f = Fixture::new();
    fs::write(f.path("item"), "unchanged").unwrap();
    let permissions = config(
        vec![tree(Permission::Read, &f.0), tree(Permission::Write, &f.0)],
        vec![],
    );
    let mut input = permissions
        .open_scoped_file(&f.path("item"), false, false)
        .unwrap();
    let mut output = permissions
        .open_scoped_file(&f.path("item"), true, true)
        .unwrap();
    permissions
        .manager()
        .revoke(Rule::all(Permission::Read))
        .unwrap();
    permissions
        .manager()
        .revoke(Rule::all(Permission::Write))
        .unwrap();
    let mut bytes = [0; 32];
    assert_eq!(
        input.read(&mut bytes).unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert_eq!(
        output.write(b"bad").unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert!(input.metadata().is_err());
    drop((input, output));
    assert_eq!(fs::read(f.path("item")).unwrap(), b"unchanged");
}
#[test]
fn exact_file_ceiling_and_missing_parent_or_special_targets_fail_closed() {
    let f = Fixture::new();
    fs::write(f.path("item"), "allowed").unwrap();
    fs::write(f.path("other"), "denied").unwrap();
    let exact = Rule::new(
        Permission::Read,
        Scope::Exact(Resource::Path(PathResource::new(f.path("item")).unwrap())),
    )
    .unwrap();
    let permissions = PermissionConfig::from_manager(
        PermissionManager::new(
            Policy::unrestricted(),
            Policy::restricted([exact], [], Limits::default()).unwrap(),
        )
        .unwrap(),
    );
    assert!(
        permissions
            .open_scoped_file(&f.path("item"), false, false)
            .is_ok()
    );
    assert!(
        permissions
            .open_scoped_file(&f.path("other"), false, false)
            .is_err()
    );
    let permissions = config(
        vec![tree(Permission::Write, &f.0), tree(Permission::Read, &f.0)],
        vec![],
    );
    assert!(
        permissions
            .open_scoped_file(&f.path("future/item"), true, false)
            .is_err()
    );
    assert!(!f.path("future").exists());
    assert!(permissions.open_scoped_file(&f.0, false, false).is_err());
}
#[test]
fn concurrent_ancestor_swaps_cannot_reach_outside_sentinels() {
    use std::os::unix::fs::symlink;
    let f = Fixture::new();
    fs::create_dir_all(f.path("data/slot")).unwrap();
    fs::create_dir(f.path("outside")).unwrap();
    fs::write(f.path("data/slot/item"), "owned").unwrap();
    fs::write(f.path("outside/item"), "outside").unwrap();
    let permissions = config(
        vec![
            tree(Permission::Read, &f.path("data")),
            tree(Permission::Write, &f.path("data")),
        ],
        vec![],
    );
    let mut leaked = false;
    std::thread::scope(|scope| {
        let fixture = &f;
        scope.spawn(move || {
            for _ in 0..1000 {
                fs::rename(fixture.path("data/slot"), fixture.path("data/retained")).unwrap();
                symlink("../outside", fixture.path("data/slot")).unwrap();
                std::thread::yield_now();
                fs::remove_file(fixture.path("data/slot")).unwrap();
                fs::rename(fixture.path("data/retained"), fixture.path("data/slot")).unwrap();
            }
        });
        for _ in 0..1000 {
            if let Ok(mut file) =
                permissions.open_scoped_file(&f.path("data/slot/item"), false, false)
            {
                let mut text = String::new();
                file.read_to_string(&mut text).unwrap();
                if text == "outside" {
                    leaked = true;
                }
            }
            if let Ok(mut file) =
                permissions.open_scoped_file(&f.path("data/slot/item"), true, true)
            {
                file.write_all(b"x").unwrap();
            }
        }
    });
    assert!(!leaked);
    assert_eq!(fs::read(f.path("outside/item")).unwrap(), b"outside");
}

#[test]
fn native_case_alias_denies_are_conservative_and_unicode_ambiguity_fails_closed() {
    let f = Fixture::new();
    fs::create_dir(f.path("data")).unwrap();
    fs::write(f.path("data/SECRET"), "secret").unwrap();
    fs::write(f.path("data/public"), "public").unwrap();
    let deny = Rule::new(
        Permission::Read,
        Scope::Exact(Resource::Path(
            PathResource::new(f.path("data/secret")).unwrap(),
        )),
    )
    .unwrap();
    let permissions = config(vec![tree(Permission::Read, &f.path("data"))], vec![deny]);
    assert!(
        permissions
            .open_scoped_file(&f.path("data/SECRET"), false, false)
            .is_err()
    );
    assert!(
        permissions
            .open_scoped_file(&f.path("data/public"), false, false)
            .is_ok()
    );
    fs::write(f.path("data/é"), "unicode").unwrap();
    assert!(
        permissions
            .open_scoped_file(&f.path("data/é"), false, false)
            .is_err()
    );
}

#[test]
fn invalid_file_suffixes_never_truncate_an_existing_destination() {
    let f = Fixture::new();
    fs::write(f.path("item"), "unchanged").unwrap();
    let permissions = config(vec![tree(Permission::Write, &f.0)], vec![]);
    for path in [f.path("item/"), f.path("item/.")] {
        assert!(permissions.open_scoped_file(&path, true, false).is_err());
        assert_eq!(fs::read(f.path("item")).unwrap(), b"unchanged");
    }
}

#[test]
fn scoped_includes_do_not_probe_local_names_to_fall_back_to_a_package_resolver() {
    use scr_runtime::{Runtime, RuntimeOptions};
    use std::{cell::Cell, rc::Rc};
    let f = Fixture::new();
    fs::write(f.path("entry"), "function loaded() {} ").unwrap();
    let mut options = RuntimeOptions::default();
    options.context.working_directory = f.0.clone();
    options.context.script_path = Some(f.path("main.scripta"));
    options.context.permissions = config(vec![tree(Permission::Read, &f.0)], vec![]);
    let mut runtime = Runtime::with_options(options);
    let calls = Rc::new(Cell::new(0));
    let observed = calls.clone();
    runtime.set_module_resolver(move |_, _| {
        observed.set(observed.get() + 1);
        Err(scr_runtime::NativeError::new(
            "PackageError",
            "resolver must not run for scoped includes",
        ))
    });
    runtime
        .execute_source("require 'entry';", &mut Vec::new())
        .unwrap();
    let error = runtime
        .execute_source("require 'missing';", &mut Vec::new())
        .unwrap_err();
    assert!(error.message.starts_with("ModuleNotFoundError:"), "{error}");
    let error = runtime
        .execute_source("require '../outside';", &mut Vec::new())
        .unwrap_err();
    assert!(error.message.starts_with("PermissionError:"), "{error}");
    assert_eq!(calls.get(), 0);
}

#[test]
fn resolver_cannot_revoke_read_and_then_execute_new_source_with_stale_authority() {
    use scr_runtime::{Runtime, RuntimeOptions};
    let f = Fixture::new();
    fs::write(f.path("entry"), "$initialized=true;").unwrap();
    let permissions = config(vec![Rule::all(Permission::Read)], vec![]);
    let manager = permissions.manager().clone();
    let mut options = RuntimeOptions::default();
    options.context.working_directory = f.0.clone();
    options.context.permissions = permissions;
    let mut runtime = Runtime::with_options(options);
    let source = f.path("entry");
    runtime.set_module_resolver(move |_, _| {
        manager.revoke(Rule::all(Permission::Read))?;
        Ok(Some(source.clone()))
    });
    let error = runtime
        .execute_source("require 'package';", &mut Vec::new())
        .unwrap_err();
    assert!(error.message.starts_with("PermissionError:"), "{error}");
    assert!(runtime.get_global("initialized").is_none());
}
