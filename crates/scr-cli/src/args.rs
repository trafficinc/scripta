//! Command-line parsing without filesystem access or process termination.
use std::ffi::OsString;
use std::fmt;
use std::path::PathBuf;

pub const HELP: &str = "Scripta systems scripting language

Usage: scripta version
       scripta version --verbose
       scripta help [command]
       scripta run <file|-> [arguments...]
       scripta <file> [arguments...]
       scripta check <file>
       scripta test [paths...] [--filter <substring>] [--list] [--fail-fast] [--format text|json] [--show-output]
       scripta fmt [--check] <file>
       scripta serve <file> [--host <IP>] [--port <port>] [--workers <count>]\n       scripta playground [options]
       scripta init
       scripta add <name> [--version <constraint> | --rev <ref>] [--index <source>] [--offline]
       scripta add <name> --path <dir>
       scripta add <name> --git <url> (--version <constraint> | --rev <ref>)
       scripta install [--locked] [--offline]
       scripta update [--offline]
       scripta remove <name>
       scripta list [--tree]
       scripta outdated [--offline]
       scripta search [query] [--index <source>] [--offline]

Experimental: run/check --experimental-fibers <source> (requires experimental-fibers build feature)
Global prefix: --config=<scripta.ini> (before the command; optional)
Inspect machine settings: scripta config
Inspect native extensions: scripta extensions [list|verify]
Options: --help, -h, --version
Use scripta run -- <file> for paths starting with a dash or matching command names.
Arguments after the script path belong to the script; -- ends script option queries.";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    ExperimentalFibers(Box<Command>),
    Config,
    Extensions,
    Test {
        arguments: Vec<OsString>,
    },
    #[doc(hidden)]
    TestWorker {
        arguments: Vec<OsString>,
    },
    Serve {
        arguments: Vec<OsString>,
    },
    #[doc(hidden)]
    WebWorker {
        arguments: Vec<OsString>,
    },
    Playground {
        arguments: Vec<OsString>,
    },
    Package(Vec<OsString>),
    Help,
    CommandHelp(&'static str),
    RunStdin {
        arguments: Vec<OsString>,
    },
    Version,
    VersionVerbose,
    Run {
        path: PathBuf,
        arguments: Vec<OsString>,
    },
    Check(PathBuf),
    Format {
        path: PathBuf,
        check: bool,
    },
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UsageError(pub String);
impl fmt::Display for UsageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for UsageError {}

/// Parse interpreter options only before the script path. Script arguments are
/// preserved verbatim, including native OS encoding and leading hyphens.
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Result<Command, UsageError> {
    let args: Vec<_> = args.into_iter().collect();
    let Some(first) = args.first() else {
        return Err(UsageError("expected a command or source file".into()));
    };
    if matches!(first.to_str(), Some("run" | "check"))
        && args
            .get(1)
            .is_some_and(|arg| arg == "--experimental-fibers")
    {
        if !cfg!(feature = "experimental-fibers") {
            return Err(UsageError(
                "--experimental-fibers requires a CLI built with --features experimental-fibers"
                    .into(),
            ));
        }
        if args
            .get(2)
            .is_some_and(|arg| arg == "--experimental-fibers")
        {
            return Err(UsageError(
                "--experimental-fibers may only be supplied once".into(),
            ));
        }
        let mut inner = args.clone();
        inner.remove(1);
        let command = parse(inner)?;
        if !matches!(
            command,
            Command::Run { .. }
                | Command::RunStdin { .. }
                | Command::Check(_)
                | Command::CommandHelp(_)
        ) {
            return Err(UsageError(
                "--experimental-fibers is allowed once before the source path for run or check"
                    .into(),
            ));
        }
        return Ok(Command::ExperimentalFibers(Box::new(command)));
    }
    if first == "extensions"
        && (args.len() == 1
            || (args.len() == 2 && matches!(args[1].to_str(), Some("list" | "verify"))))
    {
        return Ok(Command::Extensions);
    }
    if first == "config" && args.len() == 1 {
        return Ok(Command::Config);
    }
    if first == "__test-worker" {
        return Ok(Command::TestWorker {
            arguments: args[1..].to_vec(),
        });
    }
    if first == "__web-worker" {
        return Ok(Command::WebWorker {
            arguments: args[1..].to_vec(),
        });
    }
    if first == "playground" {
        return Ok(Command::Playground {
            arguments: args[1..].to_vec(),
        });
    }
    let topic = if first == "help" && args.len() == 2 {
        args[1].to_str()
    } else if args.len() == 2 && matches!(args[1].to_str(), Some("--help" | "-h")) {
        first.to_str()
    } else {
        None
    };
    if let Some(topic) = topic {
        let help = match topic {
            "extensions" => Some(
                "Usage: scripta extensions [list|verify]\nValidate configured manifests and library hashes without loading executable code. Outputs JSON metadata.",
            ),
            "config" => Some(
                "Usage: scripta [--config=<scripta.ini>] config\nInspect sanitized effective machine settings without sending email. See docs/configuration.md.",
            ),
            "test" => Some(crate::testing::HELP),
            "run" => Some(
                "Usage: scripta run <file|-> [arguments...]\nExecute a file, or read UTF-8 source from stdin through EOF with -.\nOpt in with run --experimental-fibers <file|-> using a --features experimental-fibers build.\nSource from stdin uses the working directory for relative includes.\nArguments after the source path belong to the script.\nUse -- before a literal dash-prefixed filename.",
            ),
            "check" => Some(
                "Usage: scripta check <file>\nCheck syntax, declarations and statically known types without executing or loading includes.\nDynamic values still require runtime checks.\nUse check --experimental-fibers <file> to include checking-only fiber signatures in a feature-enabled build.\nUse -- before a dash-prefixed filename.",
            ),
            "serve" => Some(
                "Usage: scripta serve <file> [--host <IP>] [--port <port>] [--workers <1..64>] [--worker-max-requests <0..1000000>] [--watch | --no-watch] [--watch-debounce-ms <50..5000>] [--queue <1..4096>] [--max-connections <1..4096>] [--max-body-bytes <0..67108864>] [--max-response-bytes <1..67108864>] [--timeout-ms <1..3600000>] [--connection-timeout-ms <1..3600000>] [--header-timeout-ms <1..3600000>] [--drain-timeout-ms <1..3600000>] [--log-format <text|json>] [--health-address <loopback-IP:port|off>] [--trusted-proxies <IP-or-CIDR,...>] [--allowed-hosts <host[:port],...>] [--config <file.toml>] [--check-config | --print-config] [--upload-temp-dir <private-directory>] [--upload-max-file-bytes <bytes>] [--upload-max-files <0..128>] [--upload-max-fields <0..1024>] [--upload-max-field-bytes <bytes>] [--upload-max-fields-bytes <bytes>] [--upload-max-header-bytes <bytes>] [--upload-max-disk-bytes <bytes>] [--session-dir <private-directory>] [--session-ttl-seconds <1..2592000>] [--session-max-records <1..100000>] [--session-max-bytes <1..1048576>] [--session-cookie-secure <true|false>]\nRun a fixed entry script for HTTP requests. Optional TOML config: CLI settings override file settings, then defaults. --check-config validates without listening; --print-config prints redacted effective settings without listening. Defaults: 127.0.0.1:8080, up to 4 workers, queue 32, connections 128, body 1 MiB, response 8 MiB, timeout 10 seconds.\nUse a reverse proxy for public HTTPS. Proxy headers are untrusted unless --trusted-proxies is configured; --allowed-hosts restricts resolved hosts. Empty comma lists clear these settings. Workers recover automatically; --worker-max-requests recycles after completed requests (0 disables). Restart to reload the cached entry script, or opt into local source snapshots with --watch; see docs/web-servers.md. Sessions use a private temporary store unless --session-dir is supplied; Secure session cookies default to true. Multipart uploads use private request spools; see docs/web-servers.md for upload defaults and hard limits.",
            ),
            "fmt" => Some(
                "Usage: scripta fmt [--check] <file>\nFormat a source file, or report differences without writing with --check.\nUse -- before a dash-prefixed filename.",
            ),
            "init" | "add" | "remove" | "install" | "update" | "list" | "outdated" | "search" => {
                Some(
                    "Usage: scripta init\n       scripta add <name> [--path <dir> | --git <url>] [--version <constraint> | --rev <ref>] [--index <source>] [--offline]\n       scripta remove <name>\n       scripta install [--locked] [--offline]\n       scripta update [--offline]\n       scripta list [--tree]\n       scripta outdated [--offline]\n       scripta search [query] [--index <source>] [--offline]\nNames may use owner/name. Bare add and search use [registry].index, SCR_PACKAGE_INDEX, or --index. Explicit Git sources require --version or --rev. List reports locked dependencies; outdated checks direct sources without modifying the project. Remove reuses verified installed snapshots. See docs/packages.md.",
                )
            }
            _ => None,
        };
        if let Some(help) = help {
            return Ok(Command::CommandHelp(help));
        }
    }
    if first == "serve" {
        return Ok(Command::Serve {
            arguments: args[1..].to_vec(),
        });
    }
    if first == "test" {
        return Ok(Command::Test {
            arguments: args[1..].to_vec(),
        });
    }
    if matches!(
        first.to_str(),
        Some("init" | "add" | "install" | "update" | "remove" | "list" | "outdated" | "search")
    ) {
        return Ok(Command::Package(args));
    }
    if matches!(first.to_str(), Some("version" | "--version"))
        && args.len() == 2
        && args[1] == "--verbose"
    {
        return Ok(Command::VersionVerbose);
    }
    if first == "help"
        || first == "--help"
        || first == "-h"
        || first == "version"
        || first == "--version"
    {
        if args.len() != 1 {
            return Err(UsageError("unexpected extra arguments".into()));
        }
        return Ok(if first == "version" || first == "--version" {
            Command::Version
        } else {
            Command::Help
        });
    }
    if first == "fmt" {
        let mut rest = &args[1..];
        let mut check = false;
        if rest.first().is_some_and(|a| a == "--check") {
            check = true;
            rest = &rest[1..];
        }
        let escaped = rest.first().is_some_and(|a| a == "--");
        if escaped {
            rest = &rest[1..];
        }
        if rest.len() == 2 && !escaped && rest[1] == "--check" {
            check = true;
            rest = &rest[..1];
        }
        if rest.len() != 1
            || rest[0].is_empty()
            || !escaped && rest[0].to_string_lossy().starts_with('-')
        {
            return Err(UsageError(
                "fmt expects [--check] one source file; use -- before a dash-prefixed filename"
                    .into(),
            ));
        }
        return Ok(Command::Format {
            path: rest[0].clone().into(),
            check,
        });
    }
    let checking = first == "check";
    let rest = if first == "run" || checking {
        &args[1..]
    } else {
        &args[..]
    };
    let escaped = rest.first().is_some_and(|arg| arg == "--");
    let rest = if escaped { &rest[1..] } else { rest };
    let Some(path) = rest.first() else {
        return Err(UsageError("expected a source file".into()));
    };
    if path.is_empty() {
        return Err(UsageError("source path must not be empty".into()));
    }
    if first == "run" && !escaped && path == "-" {
        return Ok(Command::RunStdin {
            arguments: rest[1..].to_vec(),
        });
    }
    if !escaped && path.to_string_lossy().starts_with('-') {
        return Err(UsageError(
            "use -- before a source path starting with '-'".into(),
        ));
    }
    if checking {
        if rest.len() != 1 {
            return Err(UsageError("check expects exactly one source file".into()));
        }
        Ok(Command::Check(path.into()))
    } else {
        Ok(Command::Run {
            path: path.into(),
            arguments: rest[1..].to_vec(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_strings(args: &[&str]) -> Result<Command, UsageError> {
        parse(args.iter().map(|arg| OsString::from(*arg)))
    }

    #[test]
    fn commands_and_aliases() {
        for arg in ["help", "--help", "-h"] {
            assert_eq!(parse_strings(&[arg]).unwrap(), Command::Help);
        }
        for arg in ["version", "--version"] {
            assert_eq!(parse_strings(&[arg]).unwrap(), Command::Version);
        }
        for args in [vec!["hello.scripta"], vec!["run", "hello.scripta"]] {
            assert_eq!(
                parse_strings(&args).unwrap(),
                Command::Run {
                    path: "hello.scripta".into(),
                    arguments: vec![]
                }
            );
        }
        assert_eq!(
            parse_strings(&["check", "hello.scripta"]).unwrap(),
            Command::Check("hello.scripta".into())
        );
    }

    #[test]
    fn rejects_invalid_arity_and_options() {
        for args in [
            vec![],
            vec!["run"],
            vec!["check"],
            vec!["check", "a", "b"],
            vec!["help", "a"],
            vec!["version", "a"],
            vec!["--unknown"],
            vec!["run", "--unknown"],
            vec!["check", "--unknown"],
            vec![""],
            vec!["run", ""],
        ] {
            assert!(parse_strings(&args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn playground_coexists_with_package_commands_help_and_stdin() {
        assert_eq!(
            parse_strings(&["playground", "--no-open"]).unwrap(),
            Command::Playground {
                arguments: vec!["--no-open".into()]
            }
        );
        assert_eq!(
            parse_strings(&["install", "--offline"]).unwrap(),
            Command::Package(vec!["install".into(), "--offline".into()])
        );
        assert!(matches!(
            parse_strings(&["run", "--help"]).unwrap(),
            Command::CommandHelp(_)
        ));
        assert_eq!(
            parse_strings(&["run", "-", "argument"]).unwrap(),
            Command::RunStdin {
                arguments: vec!["argument".into()]
            }
        );
        assert_eq!(
            parse_strings(&["run", "--", "playground"]).unwrap(),
            Command::Run {
                path: "playground".into(),
                arguments: vec![]
            }
        );
    }

    #[test]
    fn explicit_paths_and_spaces() {
        for path in ["help", "version", "-script.scripta", "my script.scripta"] {
            assert_eq!(
                parse_strings(&["run", "--", path]).unwrap(),
                Command::Run {
                    path: path.into(),
                    arguments: vec![]
                }
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn preserves_non_unicode_paths() {
        use std::os::unix::ffi::OsStringExt;
        let path = OsString::from_vec(b"script-\xff.scripta".to_vec());
        assert_eq!(
            parse([path.clone()]).unwrap(),
            Command::Run {
                path: path.into(),
                arguments: vec![]
            }
        );
    }
}

#[cfg(test)]
mod script_argument_tests {
    use super::*;
    #[test]
    fn both_invocations_expose_identical_script_arguments() {
        let arguments = ["script.scripta", "one", "--two=x", "--", "--literal"].map(OsString::from);
        let shorthand = parse(arguments.clone()).unwrap();
        assert_eq!(
            parse(std::iter::once(OsString::from("run")).chain(arguments)).unwrap(),
            shorthand
        );
        let Command::Run { arguments, .. } = shorthand else {
            panic!();
        };
        assert_eq!(
            arguments,
            ["one", "--two=x", "--", "--literal"].map(OsString::from)
        );
    }
}

#[cfg(test)]
mod fiber_options_tests {
    use super::*;
    #[test]
    fn fiber_flag_is_scoped_to_named_commands_before_the_path() {
        let args = |words: &[&str]| parse(words.iter().map(OsString::from));
        for words in [
            vec!["run", "--experimental-fibers", "x.scripta"],
            vec!["check", "--experimental-fibers", "x.scripta"],
            vec!["run", "--experimental-fibers", "-"],
        ] {
            let parsed = args(&words);
            if cfg!(feature = "experimental-fibers") {
                assert!(matches!(parsed, Ok(Command::ExperimentalFibers(_))));
            } else {
                assert!(parsed.unwrap_err().0.contains("built with"));
            }
        }
        assert!(
            matches!(args(&["run","x.scripta","--experimental-fibers"]),Ok(Command::Run{arguments,..}) if arguments==[OsString::from("--experimental-fibers")])
        );
        assert!(
            args(&[
                "run",
                "--experimental-fibers",
                "--experimental-fibers",
                "x.scripta"
            ])
            .is_err()
        );
        assert!(args(&["--experimental-fibers", "x.scripta"]).is_err());
    }
}
