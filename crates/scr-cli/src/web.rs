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

struct Registration {
    stdlib: scr_stdlib::StdlibRegistration,
    extensions: crate::extensions::Registration,
}

fn register(
    runtime: &mut scr_runtime::Runtime,
    mail: scr_stdlib::mail::MailConfig,
    configured: std::sync::Arc<Vec<scr_extension_host::ResolvedExtension>>,
    loaded: &scr_extension_host::LoadedExtensions,
    temporary_allocator: Option<scr_stdlib::filesystem::TemporaryAllocator>,
    filesystem: scr_stdlib::FilesystemPolicy,
    registration: &std::cell::OnceCell<Registration>,
) -> scr_runtime::NativeResult<()> {
    runtime.set_module_resolver(move |base, name| {
        crate::packages::resolve_configured(base, name, &None, &configured)
    });
    if registration.get().is_none() {
        let prepared = scr_stdlib::StdlibRegistration::new(scr_stdlib::StdlibOptions {
            mail,
            filesystem: filesystem.clone(),
            ..Default::default()
        })?;
        let extensions = crate::extensions::Registration::new(filesystem)?;
        let _ = registration.set(Registration {
            stdlib: prepared,
            extensions,
        });
    }
    let prepared = registration.get().expect("worker registration initialized");
    prepared
        .stdlib
        .register_with_temporary_allocator(runtime, temporary_allocator)?;
    prepared.extensions.register(runtime)?;
    loaded.register(runtime)?;
    Ok(())
}
pub(crate) fn worker(arguments: Vec<OsString>) -> ExitCode {
    let result = (|| -> Result<(), Box<dyn std::error::Error>> {
        let managed = arguments
            .get(10)
            .is_some_and(|argument| argument == "--upload-recovery");
        if if managed {
            !matches!(arguments.len(), 13 | 14)
        } else {
            !matches!(arguments.len(), 10 | 11)
        } {
            return Err("invalid internal worker arguments".into());
        }
        let storage = if managed {
            Some(scr_web::WorkerStorage::join(
                std::path::Path::new(&arguments[11]),
                arguments[12].to_str().ok_or("invalid upload generation")?,
                std::path::Path::new(&arguments[7]),
            )?)
        } else {
            None
        };
        let watch_index = if managed { 13 } else { 10 };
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
        let native = crate::global_config::snapshot(std::path::Path::new(&arguments[9]))?;
        if managed && !native.extensions.is_empty() {
            return Err("managed uploads cannot admit native libraries".into());
        }
        crate::extensions::validate_configured(&native.extensions)?;
        let configured = std::sync::Arc::new(native.extensions);
        let loaded = scr_extension_host::LoadedExtensions::load(&configured, &None)?;
        let registration = std::cell::OnceCell::new();
        scr_web::run_worker_with_storage(
            arguments[0].clone().into(),
            output,
            crate::entry::limits()?,
            sessions,
            arguments[7].clone().into(),
            storage,
            |runtime, temporary_allocator, filesystem| {
                let original = PathBuf::from(&arguments[8]);
                crate::packages::preflight_configured(
                    original.parent().unwrap_or(&original),
                    &None,
                    &configured,
                )?;
                register(
                    runtime,
                    native.mail.clone(),
                    configured.clone(),
                    &loaded,
                    temporary_allocator,
                    filesystem,
                    &registration,
                )?;
                if let Some(root) = arguments.get(watch_index) {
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
                let policy_configured = configured.clone();
                runtime.add_module_policy(move |path| {
                    crate::packages::preflight_configured(
                        path.parent().unwrap_or(path),
                        &None,
                        &policy_configured,
                    )
                });
                Ok(())
            },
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
fn config(
    arguments: Vec<OsString>,
    configured: &[scr_extension_host::ResolvedExtension],
) -> Result<(scr_web::Config, settings::Mode), Box<dyn std::error::Error>> {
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
    crate::packages::preflight_configured(path.parent().unwrap_or(&path), &None, configured)?;
    let mut config = scr_web::Config::new(path, source);
    options.apply(&mut config)?;
    if let Err(errors) = crate::pipeline::check_with_extensions(&config.source, configured) {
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
    Ok((config, mode))
}

pub(crate) fn launch(
    arguments: Vec<OsString>,
    native: crate::global_config::NativeSettings,
) -> ExitCode {
    let result = (|| -> Result<(), Box<dyn std::error::Error>> {
        let (mut config, mode) = config(arguments, &native.extensions)?;
        config.mail = native.mail;
        config.native_extensions = native.extensions;
        config.recover_uploads = cfg!(unix) && config.native_extensions.is_empty();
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
        scr_web::serve(config, stop)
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
