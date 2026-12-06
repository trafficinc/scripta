#[path = "web_config.rs"]
mod settings;
use std::{
    ffi::OsString,
    path::PathBuf,
    process::ExitCode,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

fn register(runtime: &mut scr_runtime::Runtime) -> scr_runtime::NativeResult<()> {
    runtime.set_module_resolver(|base, name| {
        crate::packages::resolve(base, name)
            .map_err(|e| scr_runtime::NativeError::new("PackageError", e.to_string()))
    });
    scr_stdlib::register(runtime)?;
    crate::extensions::register(runtime)?;
    Ok(())
}
pub(crate) fn worker(arguments: Vec<OsString>) -> ExitCode {
    let result = (|| -> Result<(), Box<dyn std::error::Error>> {
        if !matches!(arguments.len(), 9 | 10) {
            return Err("invalid internal worker arguments".into());
        }
        let output = arguments[1]
            .to_str()
            .ok_or("invalid output limit")?
            .parse()?;
        let mut sessions = scr_stdlib::web::session::Config::new(arguments[2].clone().into());
        sessions.ttl = Duration::from_secs(
            arguments[3]
                .to_str()
                .ok_or("invalid session ttl")?
                .parse()?,
        );
        sessions.max_sessions = arguments[4]
            .to_str()
            .ok_or("invalid session capacity")?
            .parse()?;
        sessions.max_bytes = arguments[5]
            .to_str()
            .ok_or("invalid session byte limit")?
            .parse()?;
        sessions.secure = arguments[6]
            .to_str()
            .ok_or("invalid session secure flag")?
            .parse()?;
        scr_web::run_worker_with_control(
            arguments[0].clone().into(),
            output,
            crate::entry::limits()?,
            sessions,
            arguments[7].clone().into(),
            |runtime| {
                let original = PathBuf::from(&arguments[8]);
                crate::packages::check_execution(original.parent().unwrap_or(&original)).map_err(
                    |error| scr_runtime::NativeError::new("PackageError", error.to_string()),
                )?;
                register(runtime)?;
                if let Some(root) = arguments.get(9) {
                    let root = std::fs::canonicalize(root)?;
                    runtime.add_module_policy(move |path| {
                        let path = std::fs::canonicalize(path)?;
                        if path.starts_with(&root) {
                            Ok(())
                        } else {
                            Err(scr_runtime::NativeError::new(
                                "ModuleError",
                                "watch includes must belong to the source snapshot",
                            ))
                        }
                    });
                }
                runtime.add_module_policy(|path| {
                    crate::packages::check_execution(path.parent().unwrap_or(path)).map_err(
                        |error| scr_runtime::NativeError::new("PackageError", error.to_string()),
                    )
                });
                Ok(())
            },
            |bytes, options| {
                crate::permissions::Prepared::decode(bytes)
                    .and_then(|prepared| prepared.apply(options))
                    .map_err(|error| scr_runtime::NativeError::new("PermissionError", error))
            },
            crate::permissions::control::install,
        )
    })();
    if let Err(error) = result {
        eprintln!(
            "web worker: {}",
            scr_diagnostics::redact_text(&error.to_string(), &[])
        );
        ExitCode::from(1)
    } else {
        ExitCode::SUCCESS
    }
}
struct Setup {
    config: scr_web::Config,
    mode: settings::Mode,
    audit: Option<Arc<crate::permissions::audit::Sink>>,
}
fn config(
    arguments: Vec<OsString>,
    permission_options: crate::permissions::Options,
) -> Result<Setup, Box<dyn std::error::Error>> {
    let cwd = std::env::current_dir()?;
    let prepared = permission_options.prepare(&cwd)?;
    let mut arguments = arguments.into_iter();
    let first = arguments.next().ok_or("serve requires one entry script")?;
    let path = if first == "--" {
        arguments.next().ok_or("missing entry script after --")?
    } else {
        if first.to_string_lossy().starts_with('-') {
            return Err(
                "serve expects an entry script first; use -- before a dash-prefixed path".into(),
            );
        }
        first
    };
    if path.is_empty() {
        return Err("entry script path is empty".into());
    }
    let path = std::fs::canonicalize(PathBuf::from(path))?;
    let source = crate::entry::read_source(&path, crate::entry::limits()?.max_source_bytes)?;
    let options = settings::Options::parse(arguments)?;
    let mode = options.mode;
    crate::packages::check_execution(path.parent().unwrap_or(&path))?;
    let mut config = scr_web::Config::new(path, source);
    config.execution_control = Some(Arc::new(crate::permissions::control::Factory::new(
        &prepared,
        &config.path,
        true,
    )?));
    config.worker_startup = prepared.encode()?;
    config.worker_authority = prepared.filesystem_authority();
    options.apply(&mut config)?;
    if let Err(errors) = crate::pipeline::check(&config.source) {
        if config.watch {
            for error in errors {
                eprintln!(
                    "{}",
                    error.render(&config.path.to_string_lossy(), &config.source)
                );
            }
        }
        return Err(
            "entry script failed validation; run scripta check locally for detailed diagnostics"
                .into(),
        );
    }
    Ok(Setup {
        config,
        mode,
        audit: prepared.audit.clone(),
    })
}

pub(crate) fn launch_configured(
    arguments: Vec<OsString>,
    permissions: crate::permissions::Options,
) -> ExitCode {
    let result = (|| -> Result<(), Box<dyn std::error::Error>> {
        let Setup {
            config,
            mode,
            audit,
        } = config(arguments, permissions)?;
        match mode {
            settings::Mode::Check => {
                println!("Server configuration is valid");
                return Ok(());
            }
            settings::Mode::Print => {
                print!("{}", settings::inspect(&config)?);
                return Ok(());
            }
            settings::Mode::Serve => {}
        }
        let stop = Arc::new(AtomicBool::new(false));
        let flag = stop.clone();
        ctrlc::set_handler(move || flag.store(true, Ordering::Relaxed))?;
        if let Some(audit) = &audit {
            audit.cancel_on_failure(stop.clone())?;
        }
        scr_web::serve(config, stop)?;
        crate::permissions::audit::finish(&audit)?;
        Ok(())
    })();
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!(
                "web server: {}",
                scr_diagnostics::redact_text(&error.to_string(), &[])
            );
            ExitCode::from(1)
        }
    }
}
