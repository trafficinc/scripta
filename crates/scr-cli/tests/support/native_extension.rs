use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
};

pub fn install(root: &Path, newline: &str) -> PathBuf {
    static BUILD: OnceLock<tempfile::TempDir> = OnceLock::new();
    let build = BUILD.get_or_init(|| {
        let directory = tempfile::tempdir().unwrap();
        let library = build("greeting");
        fs::copy(
            library,
            directory
                .path()
                .join(format!("greeting{}", std::env::consts::DLL_SUFFIX)),
        )
        .unwrap();
        directory
    });
    let directory = root.join("extensions/greeting");
    fs::create_dir_all(&directory).unwrap();
    let library = format!("greeting{}", std::env::consts::DLL_SUFFIX);
    fs::copy(build.path().join(&library), directory.join(&library)).unwrap();
    let manifest = format!(
        r#"schema_version=1
name="greeting"
version="0.1.0"
abi_version=2
target="{}"
library="{library}"
capabilities=["hello", "counter"]
[[functions]]
name="Greeting::hello"
parameters=["string"]
returns="string"
[[functions]]
name="Greeting::next"
parameters=[]
returns="int"
[settings.prefix]
type="string"
max_bytes=32
default="Hello"
"#,
        env!("SCR_TARGET")
    );
    fs::write(
        directory.join("extension.toml"),
        manifest.replace('\n', newline),
    )
    .unwrap();
    fs::write(
        root.join("machine.ini"),
        ini("extensions").replace('\n', newline),
    )
    .unwrap();
    directory
}
pub fn ini(directory: &str) -> String {
    format!(
        "[scripta]\nschema_version=2\n[extensions]\ndirectory={directory}\nload.greeting=greeting/extension.toml\n[extension.greeting]\nprefix=Welcome\n"
    )
}

pub fn build(name: &str) -> PathBuf {
    let output = Command::new("cargo")
        .args([
            "build",
            "-p",
            "scr-extension-ffi",
            "--example",
            name,
            "--locked",
            "--offline",
            "--target",
            env!("SCR_TARGET"),
            "--message-format=json",
        ])
        .env("MACOSX_DEPLOYMENT_TARGET", "15.0")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .find(|event| {
            event["reason"] == "compiler-artifact"
                && event["target"]["name"] == name
                && event["target"]["kind"]
                    .as_array()
                    .is_some_and(|kinds| kinds.iter().any(|kind| kind == "example"))
        })
        .and_then(|event| {
            event["filenames"]
                .as_array()
                .unwrap()
                .iter()
                .find_map(|file| {
                    file.as_str()
                        .filter(|file| file.ends_with(std::env::consts::DLL_SUFFIX))
                        .map(PathBuf::from)
                })
        })
        .unwrap()
}

pub fn install_digest(root: &Path, newline: &str) -> PathBuf {
    static BUILD: OnceLock<PathBuf> = OnceLock::new();
    let library = BUILD.get_or_init(|| build("digest"));
    let directory = root.join("extensions/digest");
    fs::create_dir_all(&directory).unwrap();
    let filename = format!("digest{}", std::env::consts::DLL_SUFFIX);
    fs::copy(library, directory.join(&filename)).unwrap();
    let manifest = format!(
        r#"schema_version=1
name="digest"
version="0.1.0"
abi_version=2
target="{}"
library="{filename}"
capabilities=["sha256","streaming","resources"]
[[functions]]
name="Digest::create"
parameters=[]
returns="resource"
[[functions]]
name="Digest::update"
parameters=["resource","bytes"]
returns="null"
[[functions]]
name="Digest::finish"
parameters=["resource"]
returns="string"
[[functions]]
name="Digest::close"
parameters=["resource"]
returns="null"
[[functions]]
name="Digest::active"
parameters=[]
returns="int"
"#,
        env!("SCR_TARGET")
    );
    fs::write(
        directory.join("extension.toml"),
        manifest.replace('\n', newline),
    )
    .unwrap();
    fs::write(root.join("machine.ini"),"[scripta]\nschema_version=2\n[extensions]\ndirectory=extensions\nload.digest=digest/extension.toml\n".replace('\n',newline)).unwrap();
    directory
}
