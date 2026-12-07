use super::*;

fn manifest() -> Manifest {
    Manifest {
        schema_version: 1,
        name: "greeting".into(),
        version: "0.1.0".into(),
        abi_version: 2,
        target: TARGET.into(),
        library: "greeting.bin".into(),
        functions: vec![Function {
            name: "Greeting::hello".into(),
            parameters: vec![Type::String],
            returns: Type::String,
        }],
        capabilities: vec!["hello".into()],
        settings: BTreeMap::new(),
    }
}
#[test]
fn setting_names_allow_ascii_case_without_relaxing_extension_ids() {
    for name in [
        "maxInputBytes".to_owned(),
        "maxOutputBytes".to_owned(),
        "MaxBytes".to_owned(),
        "max_bytes2".to_owned(),
        "a".to_owned(),
        format!("a{}", "B".repeat(63)),
    ] {
        let mut m = manifest();
        m.settings
            .insert(name.clone(), Setting::Bool { default: false });
        m.validate().unwrap();
    }
    for (name, valid) in [
        ("greeting", true),
        ("extension_2", true),
        ("Greeting", false),
        ("maxInputBytes", false),
        ("maxOutputBytes", false),
    ] {
        let mut m = manifest();
        m.name = name.into();
        assert_eq!(m.validate().is_ok(), valid, "{name}");
    }
    for name in [
        "".to_owned(),
        "1maxBytes".to_owned(),
        "_maxBytes".to_owned(),
        "max-bytes".to_owned(),
        "max.bytes".to_owned(),
        "max Bytes".to_owned(),
        "maxBýtés".to_owned(),
        format!("a{}", "B".repeat(64)),
    ] {
        let mut m = manifest();
        m.settings
            .insert(name.clone(), Setting::Bool { default: false });
        assert!(m.validate().is_err(), "{name}");
    }
}

#[test]
fn metadata_bounds_and_typed_settings_validate_defaults_and_overrides() {
    for (count, valid) in [(256, true), (257, false)] {
        let mut m = manifest();
        m.functions = (0..count)
            .map(|i| Function {
                name: format!("Greeting::f{i}"),
                parameters: vec![],
                returns: Type::Null,
            })
            .collect();
        assert_eq!(m.validate().is_ok(), valid);
    }
    for (count, valid) in [(32, true), (33, false)] {
        let mut m = manifest();
        m.functions[0].parameters = vec![Type::Int; count];
        assert_eq!(m.validate().is_ok(), valid);
    }
    let integer = Setting::Int {
        min: -1,
        max: 10,
        default: 2,
    };
    for raw in ["-1", "0", "10"] {
        assert!(integer.parse(Some(&raw.into())).is_ok());
    }
    for raw in ["-2", "11", "+1", "1.0", "", "9223372036854775808"] {
        assert!(integer.parse(Some(&raw.into())).is_err());
    }
    assert!(
        Setting::Int {
            min: 0,
            max: 1,
            default: 2
        }
        .parse(None)
        .is_err()
    );
    let boolean = Setting::Bool { default: false };
    for raw in ["true", "false"] {
        assert!(boolean.parse(Some(&raw.into())).is_ok());
    }
    for raw in ["yes", "1", "TRUE"] {
        assert!(boolean.parse(Some(&raw.into())).is_err());
    }
    let string = Setting::String {
        max_bytes: 4,
        default: "ok".into(),
    };
    assert!(string.parse(Some(&"éé".into())).is_ok());
    assert!(string.parse(Some(&"ééx".into())).is_err());
    assert!(
        Setting::String {
            max_bytes: 1,
            default: "too long".into()
        }
        .parse(Some(&"x".into()))
        .is_err()
    );
}

#[test]
fn snapshots_detect_changed_artifacts_invalid_settings_and_cancellation_without_loading() {
    let directory = tempfile::tempdir().unwrap();
    let mut m = manifest();
    m.settings.insert(
        "count".into(),
        Setting::Int {
            min: 1,
            max: 2,
            default: 1,
        },
    );
    fs::write(
        directory.path().join("greeting.bin"),
        b"fingerprint only, never dlopen",
    )
    .unwrap();
    fs::write(
        directory.path().join("extension.toml"),
        toml::to_string(&m).unwrap(),
    )
    .unwrap();
    let mut resolved = ResolvedExtension::resolve(
        directory.path(),
        Path::new("extension.toml"),
        "greeting",
        &BTreeMap::new(),
    )
    .unwrap();
    fs::remove_file(directory.path().join("extension.toml")).unwrap();
    resolved.verify(&None).unwrap();
    let flag = Some(Arc::new(AtomicBool::new(true)));
    assert_eq!(resolved.verify(&flag).unwrap_err().kind, "Interrupted");
    resolved
        .settings
        .insert("count".into(), SettingValue::String("1".into()));
    assert!(resolved.validate().is_err());
    resolved
        .settings
        .insert("count".into(), SettingValue::Int(1));
    resolved.validate().unwrap();
    assert!(validate_all(&[resolved.clone(), resolved.clone()]).is_err());
    fs::write(&resolved.library, b"changed").unwrap();
    assert!(
        resolved
            .verify(&None)
            .unwrap_err()
            .message
            .contains("changed")
    );
}

#[test]
fn manifest_library_and_extension_count_exact_plus_one_limits() {
    let directory = tempfile::tempdir().unwrap();
    let m = manifest();
    let library = directory.path().join("greeting.bin");
    fs::write(&library, b"metadata test only").unwrap();
    let original = toml::to_string(&m).unwrap();
    let text = format!(
        "{original}\n#{}",
        "x".repeat(MAX_MANIFEST_BYTES - original.len() - 2)
    );
    assert_eq!(text.len(), MAX_MANIFEST_BYTES);
    fs::write(directory.path().join("extension.toml"), &text).unwrap();
    let resolved = ResolvedExtension::resolve(
        directory.path(),
        Path::new("extension.toml"),
        "greeting",
        &BTreeMap::new(),
    )
    .unwrap();
    fs::write(directory.path().join("extension.toml"), format!("{text}x")).unwrap();
    assert!(
        ResolvedExtension::resolve(
            directory.path(),
            Path::new("extension.toml"),
            "greeting",
            &BTreeMap::new()
        )
        .is_err()
    );
    let file = fs::OpenOptions::new().write(true).open(&library).unwrap();
    file.set_len(MAX_LIBRARY_BYTES).unwrap();
    digest(&library, &None).unwrap();
    file.set_len(MAX_LIBRARY_BYTES + 1).unwrap();
    assert!(digest(&library, &None).is_err());
    for (count, valid) in [(64, true), (65, false)] {
        let extensions = (0..count)
            .map(|i| {
                let mut extension = resolved.clone();
                extension.manifest.name = format!("ext{i}");
                extension.manifest.functions[0].name = format!("Ext{i}::hello");
                extension.library = directory.path().join(format!("ext{i}.bin"));
                extension
            })
            .collect::<Vec<_>>();
        assert_eq!(validate_all(&extensions).is_ok(), valid);
    }
}

#[test]
fn aggregate_snapshot_byte_limit_includes_default_and_configured_strings() {
    let directory = tempfile::tempdir().unwrap();
    let mut extensions = (0..2)
        .map(|index| {
            let mut m = manifest();
            m.name = format!("ext{index}");
            m.functions[0].name = format!("Ext{index}::hello");
            let mut settings = BTreeMap::new();
            for key in 0..64 {
                let key = format!("value{key}");
                m.settings.insert(
                    key.clone(),
                    Setting::String {
                        max_bytes: 4096,
                        default: "x".repeat(4096),
                    },
                );
                settings.insert(key, SettingValue::String("x".repeat(4096)));
            }
            ResolvedExtension {
                manifest: m,
                library: directory.path().join(format!("library{index}")),
                sha256: "0".repeat(64),
                settings,
            }
        })
        .collect::<Vec<_>>();
    assert!(validate_all(&extensions).is_err());
    let mut excess = serde_json::to_vec(&extensions).unwrap().len() - MAX_SNAPSHOT_BYTES;
    for extension in &mut extensions {
        for value in extension.settings.values_mut() {
            let SettingValue::String(value) = value else {
                unreachable!()
            };
            let remove = excess.min(value.len());
            value.truncate(value.len() - remove);
            excess -= remove;
        }
    }
    assert_eq!(excess, 0);
    assert_eq!(
        serde_json::to_vec(&extensions).unwrap().len(),
        MAX_SNAPSHOT_BYTES
    );
    validate_all(&extensions).unwrap();
    let value = extensions
        .iter_mut()
        .flat_map(|extension| extension.settings.values_mut())
        .find_map(|value| match value {
            SettingValue::String(value) if value.len() < 4096 => Some(value),
            _ => None,
        })
        .unwrap();
    value.push('x');
    assert_eq!(
        serde_json::to_vec(&extensions).unwrap().len(),
        MAX_SNAPSHOT_BYTES + 1
    );
    assert!(validate_all(&extensions).is_err());
}
