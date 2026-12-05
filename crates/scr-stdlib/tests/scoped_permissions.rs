use scr_runtime::{
    PermissionConfig, Runtime, RuntimeOptions, Value,
    permissions::{
        Limits, PathResource, Permission, PermissionManager, Policy, Resource, Rule, Scope,
    },
};
use std::{fs, path::Path};
fn tree(permission: Permission, path: &Path) -> Rule {
    Rule::new(permission, Scope::Tree(PathResource::new(path).unwrap())).unwrap()
}
fn env(name: &str) -> Rule {
    Rule::new(
        Permission::Env,
        Scope::Exact(Resource::environment(name).unwrap()),
    )
    .unwrap()
}
fn runtime(root: &Path, grants: Vec<Rule>, denies: Vec<Rule>) -> (Runtime, PermissionManager) {
    let mut options = RuntimeOptions::default();
    options.context.working_directory = root.to_owned();
    options.context.environment.clear();
    options
        .context
        .environment
        .insert("PUBLIC".into(), "visible".into());
    options
        .context
        .environment
        .insert("PRIVATE".into(), "secret".into());
    options.context.permissions = PermissionConfig::from_manager(
        PermissionManager::new(
            Policy::restricted(grants, denies, Limits::default()).unwrap(),
            Policy::unrestricted(),
        )
        .unwrap(),
    );
    let manager = options.context.permissions.manager().clone();
    let mut runtime = Runtime::with_options(options);
    scr_stdlib::register(&mut runtime).unwrap();
    (runtime, manager)
}
fn run(runtime: &mut Runtime, source: &str) {
    runtime.execute_source(source, &mut Vec::new()).unwrap();
}
#[test]
fn named_environment_access_and_filtered_enumeration_preserve_denied_state() {
    let dir = tempfile::tempdir().unwrap();
    let (mut rt, manager) = runtime(
        dir.path(),
        vec![Rule::all(Permission::Env)],
        vec![env("PRIVATE")],
    );
    run(
        &mut rt,
        "$all=Env::all(); $saved='old'; try { $saved=Env::get('PRIVATE'); } catch (PermissionError $e) {} try { Env::set('PRIVATE','changed'); } catch (PermissionError $e) {} try { Env::remove('PRIVATE'); } catch (PermissionError $e) {} $value=Env::get('PUBLIC');",
    );
    assert_eq!(rt.get_global("saved"), Some(&Value::String("old".into())));
    assert_eq!(
        rt.get_global("value"),
        Some(&Value::String("visible".into()))
    );
    let Some(Value::Map(entries)) = rt.get_global("all") else {
        panic!()
    };
    assert_eq!(entries.len(), 1);
    manager.revoke(env("PUBLIC")).unwrap();
    run(&mut rt, "$empty=Env::all();");
    assert_eq!(rt.get_global("empty"), Some(&Value::map(vec![])));
}
#[cfg(unix)]
#[test]
fn authorized_names_only_decode_their_values_and_native_env_helper_obeys_same_rules() {
    use std::os::unix::ffi::OsStringExt;
    let mut options = RuntimeOptions::default();
    options.context.environment.clear();
    options
        .context
        .environment
        .insert("PUBLIC".into(), "visible".into());
    options
        .context
        .environment
        .insert("PRIVATE".into(), std::ffi::OsString::from_vec(vec![0xff]));
    options.context.permissions = PermissionConfig::from_manager(
        PermissionManager::new(
            Policy::restricted([env("PUBLIC")], [], Limits::default()).unwrap(),
            Policy::unrestricted(),
        )
        .unwrap(),
    );
    let mut rt = Runtime::with_options(options);
    scr_stdlib::register(&mut rt).unwrap();
    rt.register(
        "host_env",
        scr_runtime::NativeFunction::new(
            scr_runtime::NativeSignature::new(vec![], scr_runtime::NativeType::String),
            |context, _| {
                assert!(context.env("PRIVATE").is_err());
                Ok(Value::String(
                    context.env("PUBLIC")?.unwrap().to_str().unwrap().into(),
                ))
            },
        ),
    )
    .unwrap();
    run(
        &mut rt,
        "$all=Env::all(); $native=host_env(); Env::set('PUBLIC','updated'); Env::remove('PUBLIC');",
    );
    assert_eq!(
        rt.get_global("native"),
        Some(&Value::String("visible".into()))
    );
    let Some(Value::Map(entries)) = rt.get_global("all") else {
        panic!()
    };
    assert_eq!(entries.len(), 1);
}
#[cfg(unix)]
#[test]
fn scoped_regular_files_csv_lines_modules_and_logs_use_real_authority() {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    fs::create_dir(root.join("data")).unwrap();
    fs::create_dir(root.join("out")).unwrap();
    fs::write(root.join("data/input"), "first\nsecond\n").unwrap();
    fs::write(root.join("data/table"), "a,b\n1,2\n").unwrap();
    fs::write(
        root.join("data/module.scripta"),
        "function loaded() { return 'loaded'; }",
    )
    .unwrap();
    let (mut rt, manager) = runtime(
        &root,
        vec![
            tree(Permission::Read, &root.join("data")),
            tree(Permission::Write, &root.join("out")),
        ],
        vec![],
    );
    run(
        &mut rt,
        "$text=File::read('data/input'); $bytes=File::readBytes('data/input'); $size=File::size('data/input'); $line=File::openLines('data/input'); $first=File::readLine($line); $csv=Csv::open('data/table'); $row=Csv::readRow($csv); require 'data/module.scripta'; $module=loaded(); File::write('out/text','written'); File::append('out/text','+'); File::writeBytes('out/bytes',Bytes::encodeUtf8('raw')); Log::setFile('out/log'); Log::info('record');",
    );
    assert_eq!(rt.get_global("first"), Some(&Value::String("first".into())));
    assert_eq!(
        rt.get_global("module"),
        Some(&Value::String("loaded".into()))
    );
    assert_eq!(fs::read(root.join("out/text")).unwrap(), b"written+");
    assert!(
        fs::read_to_string(root.join("out/log"))
            .unwrap()
            .contains("record")
    );
    manager.revoke(Rule::all(Permission::Read)).unwrap();
    run(
        &mut rt,
        "$denied=0; try { File::readLine($line); } catch (PermissionError $e) { $denied=$denied+1; } try { Csv::readRow($csv); } catch (PermissionError $e) { $denied=$denied+1; } File::close($line); Csv::close($csv);",
    );
    assert_eq!(rt.get_global("denied"), Some(&Value::Int(2)));
}
#[cfg(unix)]
#[test]
fn unsupported_scoped_operations_fail_before_mutation() {
    let dir = tempfile::tempdir().unwrap();
    let root = fs::canonicalize(dir.path()).unwrap();
    fs::write(root.join("source"), "original").unwrap();
    let (mut rt, _manager) = runtime(
        &root,
        vec![
            tree(Permission::Read, &root),
            tree(Permission::Write, &root),
        ],
        vec![],
    );
    rt.set_global(
        "uri",
        Value::String(format!("file://{}", root.join("source").display())),
    )
    .unwrap();
    for source in [
        "File::writeAtomic('target','bad');",
        "File::copy('source','target');",
        "File::move('source','target');",
        "File::delete('source');",
        "Dir::create('target');",
        "Dir::createAll('target/child');",
        "Dir::files('.');",
        "Temp::file('.');",
        "Temp::directory('.');",
        "File::lock('source','exclusive',0);",
        "Zip::extract(Zip::encode([]),'target');",
        "Tar::extract(Tar::encode([]),'target');",
        "Path::canonical('source');",
        "Stream::open($uri,'r');",
    ] {
        let error = rt.execute_source(source, &mut Vec::new()).unwrap_err();
        assert!(
            error.message.contains("PermissionError"),
            "{source}: {error}"
        );
        assert!(!root.join("target").exists());
        assert_eq!(fs::read(root.join("source")).unwrap(), b"original");
    }
}

#[test]
fn filtered_environment_accounts_for_exact_output_bytes_and_map_slots() {
    let required = std::mem::size_of::<Value>() * 2 + scr_runtime::MapKey::LOGICAL_BYTES + 2;
    for (limit, succeeds) in [(required, true), (required - 1, false)] {
        let mut options = RuntimeOptions {
            max_value_bytes: Some(limit),
            ..Default::default()
        };
        options.context.environment.clear();
        options.context.environment.insert("A".into(), "x".into());
        options.context.permissions = PermissionConfig::from_manager(
            PermissionManager::new(
                Policy::restricted([env("A")], [], Limits::default()).unwrap(),
                Policy::unrestricted(),
            )
            .unwrap(),
        );
        let mut rt = Runtime::with_options(options);
        scr_stdlib::register(&mut rt).unwrap();
        let result = rt.execute_source("Env::all();", &mut Vec::new());
        if succeeds {
            result.unwrap();
        } else {
            assert!(result.unwrap_err().message.contains("ResourceLimitError"));
        }
    }
}
