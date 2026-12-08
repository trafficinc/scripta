use std::process::Command;

#[test]
fn feature_registration_constants_discovery_and_package_requirements_agree() {
    let descriptors = scr_cli::extensions::compiled();
    assert_eq!(
        descriptors.iter().any(|entry| entry.name == "curl"),
        cfg!(feature = "curl")
    );
    let mut runtime = scr_runtime::Runtime::new();
    scr_cli::extensions::register(&mut runtime).unwrap();
    assert_eq!(
        runtime.get_constant("CURLOPT_TIMEOUT").is_some(),
        cfg!(feature = "curl")
    );
    let output = Command::new(env!("CARGO_BIN_EXE_scripta"))
        .args(["version", "--verbose"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert_eq!(
        text.lines().any(|line| line.starts_with("extension curl:")),
        cfg!(feature = "curl"),
        "{text}"
    );
    for function in ["Http::batch", "Http::downloadBatch"] {
        assert_eq!(
            runtime
                .execute_source(&format!("{function}([]);"), &mut Vec::new())
                .is_ok(),
            cfg!(feature = "curl")
        );
    }
    let directory = tempfile::tempdir().unwrap();
    std::fs::write(
        directory.path().join("scripta.toml"),
        concat!(
            "[package]\nname='curl-check'\nversion='1.0.0'\nentry='main.scripta'\n[extensions]\ncurl={version='^",
            env!("CARGO_PKG_VERSION"),
            "',capabilities=['easy','multi']}\n"
        ),
    )
    .unwrap();
    std::fs::write(
        directory.path().join("main.scripta"),
        "echo CURLOPT_TIMEOUT;",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_scripta"))
        .current_dir(directory.path())
        .args(["run", "main.scripta"])
        .output()
        .unwrap();
    if cfg!(feature = "curl") {
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(output.stdout, b"CURLOPT_TIMEOUT");
    } else {
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("--features curl"));
        assert!(
            runtime
                .execute_source("curl_init();", &mut Vec::new())
                .is_err()
        );
    }
}

#[cfg(feature = "curl")]
#[test]
fn reference_covers_exports_and_checker_validates_constant_option_types_without_io() {
    let reference = include_str!("../../../docs/standard-library.md");
    let guide = include_str!("../../../docs/curl.md");
    for name in scr_ext_curl::FUNCTIONS
        .iter()
        .chain(scr_ext_curl::HTTP_FUNCTIONS)
    {
        assert!(reference.contains(&format!("{name}(")), "missing {name}");
        assert!(guide.contains(&format!("{name}(")), "missing {name}");
    }
    for name in scr_ext_curl::OPTION_NAMES {
        assert!(guide.contains(name), "missing {name}");
    }
    for (name, _) in scr_ext_curl::INFO_NAMES {
        assert!(guide.contains(name), "missing {name}");
    }
    scr_cli::pipeline::check("$ch=curl_init();curl_setopt($ch,CURLOPT_TIMEOUT,10);").unwrap();
    assert!(scr_cli::pipeline::check("curl_setopt(1,CURLOPT_TIMEOUT,10);").is_err());
    // setopt validates option-specific dynamic values at runtime.
    assert!(scr_cli::pipeline::check("curl_setopt(curl_init(),true,10);").is_err());
    scr_cli::pipeline::check("$results=Http::batch(['http://127.0.0.1'],['concurrency'=>2]);")
        .unwrap();
    assert!(scr_cli::pipeline::check("Http::downloadBatch('bad');").is_err());
}

#[cfg(feature = "curl")]
#[test]
fn public_examples_format_check_and_execute_with_local_inputs() {
    use std::{
        io::{Read, Write},
        net::TcpListener,
        thread,
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let worker = thread::spawn(move || {
        for _ in 0..9 {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                .unwrap();
            let mut buffer = [0; 4096];
            let mut request = Vec::new();
            while !request.windows(4).any(|bytes| bytes == b"\r\n\r\n") {
                let count = stream.read(&mut buffer).unwrap();
                assert!(count > 0, "fixture request ended before its headers");
                request.extend_from_slice(&buffer[..count]);
                assert!(request.len() <= 16 * 1024, "fixture request header limit");
            }
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .unwrap();
        }
    });
    for (file, count) in [
        ("curl.scripta", 1),
        ("curl-multi.scripta", 3),
        ("http-batch.scripta", 3),
        ("http-download-batch.scripta", 2),
    ] {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../examples")
            .join(file);
        let source = std::fs::read_to_string(&path).unwrap();
        assert_eq!(scr_cli::formatter::format(&source).unwrap(), source);
        for args in [vec!["fmt", "--check"], vec!["check"]] {
            let output = Command::new(env!("CARGO_BIN_EXE_scripta"))
                .args(args)
                .arg(&path)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
        let directory = tempfile::tempdir().unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_scripta"));
        command.arg("run").arg(&path);
        if file == "http-download-batch.scripta" {
            command.arg(directory.path());
        }
        let output = command
            .args(std::iter::repeat_n(&url, count))
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let expected: &[u8] = match file {
            "http-batch.scripta" => b"200\n",
            "http-download-batch.scripta" => b"saved 2 bytes\n",
            _ => b"ok",
        };
        assert_eq!(output.stdout, expected.repeat(count));
        if file == "http-download-batch.scripta" {
            assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), count);
            for index in 0..count {
                assert_eq!(
                    std::fs::read(directory.path().join(format!("{index}.bin"))).unwrap(),
                    b"ok"
                );
            }
        }
    }
    worker.join().unwrap();
}
