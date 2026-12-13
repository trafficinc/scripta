//! Compiled extension composition shared by CLI, embedding and worker entry points.
use scr_runtime::{NativeResult, Runtime};
use std::rc::Rc;

/// Compiled connector API version and operations, without opening a database.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExtensionInfo<'a> {
    pub name: &'a str,
    pub version: &'a str,
    pub capabilities: &'a [&'a str],
}

fn database_drivers() -> Vec<Rc<dyn scr_db::Driver>> {
    vec![
        #[cfg(feature = "mysql")]
        scr_ext_mysql::driver(),
        #[cfg(feature = "postgres")]
        scr_ext_postgres::driver(),
    ]
}

/// Return the same driver descriptors used by registration. No network I/O occurs.
pub fn compiled() -> Vec<ExtensionInfo<'static>> {
    let mut extensions = vec![
        #[cfg(feature = "curl")]
        ExtensionInfo {
            name: "curl",
            version: scr_ext_curl::VERSION,
            capabilities: scr_ext_curl::CAPABILITIES,
        },
        #[cfg(feature = "sqlite")]
        ExtensionInfo {
            name: "sqlite",
            version: scr_ext_sqlite::VERSION,
            capabilities: scr_ext_sqlite::CAPABILITIES,
        },
    ];
    extensions.extend(database_drivers().iter().map(|driver| {
        let info = driver.info();
        ExtensionInfo {
            name: info.name,
            version: info.version,
            capabilities: info.capabilities,
        }
    }));
    extensions
}

/// Register once after the host's standard library. On failure discard the runtime.
/// The shared Db API is present even with no drivers, providing clear availability
/// errors without loading a native driver or claiming that check connects to it.
/// Hosts needing custom destination/filesystem policies should compose descriptors
/// directly through scr_db rather than registering this default composition twice.
pub fn register(runtime: &mut Runtime) -> NativeResult<()> {
    register_with_filesystem_policy(runtime, scr_stdlib::FilesystemPolicy::default())
}

pub(crate) fn register_with_filesystem_policy(
    runtime: &mut Runtime,
    filesystem: scr_stdlib::FilesystemPolicy,
) -> NativeResult<()> {
    Registration::new(filesystem)?.register(runtime)
}

pub(crate) struct Registration {
    filesystem: scr_stdlib::FilesystemPolicy,
    #[cfg(feature = "sqlite")]
    sqlite: scr_ext_sqlite::SqliteRegistration,
}
impl Registration {
    pub(crate) fn new(filesystem: scr_stdlib::FilesystemPolicy) -> NativeResult<Self> {
        Ok(Self {
            #[cfg(feature = "sqlite")]
            sqlite: scr_ext_sqlite::SqliteRegistration::new(scr_ext_sqlite::SqliteOptions {
                roots: filesystem.roots.clone(),
                denied_roots: filesystem.denied_roots.clone(),
                ..Default::default()
            })?,
            filesystem,
        })
    }
    pub(crate) fn register(&self, runtime: &mut Runtime) -> NativeResult<()> {
        #[cfg(feature = "curl")]
        scr_ext_curl::register_with_batch_config(
            runtime,
            Default::default(),
            scr_ext_curl::BatchConfig {
                filesystem: self.filesystem.clone(),
                ..Default::default()
            },
        )?;
        #[cfg(feature = "sqlite")]
        self.sqlite.register(runtime)?;
        let drivers = vec![
            #[cfg(feature = "mysql")]
            scr_ext_mysql::driver_with_options(scr_ext_mysql::MysqlOptions {
                filesystem: self.filesystem.clone(),
                ..Default::default()
            })?,
            #[cfg(feature = "postgres")]
            scr_ext_postgres::driver_with_options(scr_ext_postgres::PostgresOptions {
                filesystem: self.filesystem.clone(),
                ..Default::default()
            })?,
        ];
        let _ = &self.filesystem;
        scr_db::register(runtime, drivers)
    }
}

/// Borrow configured discovery metadata without leaking strings or loading code.
pub(crate) fn with_configured<R>(
    configured: &[scr_extension_host::ResolvedExtension],
    f: impl FnOnce(&[ExtensionInfo<'_>]) -> R,
) -> R {
    let capabilities: Vec<Vec<&str>> = configured
        .iter()
        .map(|e| e.manifest.capabilities.iter().map(String::as_str).collect())
        .collect();
    let mut catalog = compiled();
    catalog.extend(
        configured
            .iter()
            .zip(&capabilities)
            .map(|(e, caps)| ExtensionInfo {
                name: &e.manifest.name,
                version: &e.manifest.version,
                capabilities: caps,
            }),
    );
    f(&catalog)
}

pub(crate) fn validate_configured(
    configured: &[scr_extension_host::ResolvedExtension],
) -> scr_runtime::NativeResult<()> {
    if configured.is_empty() {
        return Ok(());
    }
    let compiled = compiled();
    if configured.iter().any(|extension| {
        compiled
            .iter()
            .any(|built| built.name == extension.manifest.name)
    }) {
        return Err(scr_runtime::NativeError::new(
            "ExtensionError",
            "configured extension collides with a compiled extension",
        ));
    }
    let mut runtime = scr_runtime::Runtime::new();
    scr_stdlib::register(&mut runtime)?;
    register(&mut runtime)?;
    for extension in configured {
        extension.manifest.register_signatures(&mut runtime)?;
    }
    Ok(())
}

pub(crate) fn inspect(configured: &[scr_extension_host::ResolvedExtension]) -> String {
    let compiled=compiled().into_iter().map(|e|serde_json::json!({"name":e.name,"version":e.version,"capabilities":e.capabilities,"kind":"compiled"}));
    let native=configured.iter().map(|e|serde_json::json!({"name":e.manifest.name,"version":e.manifest.version,"capabilities":e.manifest.capabilities,"kind":"configured","target":e.manifest.target,"abi_version":e.manifest.abi_version,"library_sha256":e.sha256}));
    serde_json::to_string_pretty(&compiled.chain(native).collect::<Vec<_>>()).unwrap() + "\n"
}
