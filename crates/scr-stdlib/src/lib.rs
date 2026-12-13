//! Standard library foundation, registered through the public native interface.
#![forbid(unsafe_code)]
use scr_runtime::{
    NativeError, NativeFunction, NativeResult, NativeSignature, NativeType, Runtime,
    RuntimeContext, Value,
};
use std::time::{Duration, Instant};
mod bytes;
mod cli;
mod clock;
mod collections;
mod config;
mod csv;
mod data_text;
mod date;
mod date_format;
mod date_operations;
mod encoding;
mod environment;
pub mod filesystem;
mod hash;
mod html;
pub mod http;
pub mod ini;
mod json;
pub mod log;
pub mod mail;
mod math;
mod output;
pub mod password;
mod paths;
pub mod process;
pub mod random;
pub mod streams;
mod strings;
mod system;
mod url;
pub mod web;
pub use filesystem::FilesystemPolicy;

#[derive(Debug, Clone, Default)]
pub struct StdlibOptions {
    pub filesystem: FilesystemPolicy,
    pub process: process::ProcessConfig,
    pub log: log::LogConfig,
    pub http: http::HttpConfig,
    pub password: password::PasswordConfig,
    pub random: random::RandomConfig,
    pub streams: streams::StreamConfig,
    pub mail: mail::MailConfig,
}

/// Reusable host settings with filesystem roots resolved at construction.
/// Each registration creates fresh runtime-owned resources. Actual I/O still
/// checks paths, permissions and cancellation; changing host settings requires
/// constructing a new registration.
#[derive(Clone)]
pub struct StdlibRegistration {
    options: StdlibOptions,
    filesystem: filesystem::PreparedFilesystemPolicy,
}
impl StdlibRegistration {
    pub fn new(mut options: StdlibOptions) -> NativeResult<Self> {
        let filesystem =
            filesystem::PreparedFilesystemPolicy::new(std::mem::take(&mut options.filesystem))?;
        Ok(Self {
            options,
            filesystem,
        })
    }
    pub fn register_with_temporary_allocator(
        &self,
        runtime: &mut Runtime,
        allocator: Option<filesystem::TemporaryAllocator>,
    ) -> NativeResult<()> {
        register_options(
            runtime,
            self.options.clone(),
            allocator,
            Some(self.filesystem.clone()),
        )
    }
}

pub fn register(runtime: &mut Runtime) -> NativeResult<()> {
    register_with_options(runtime, StdlibOptions::default())
}

pub fn register_with_filesystem_policy(
    runtime: &mut Runtime,
    policy: FilesystemPolicy,
) -> NativeResult<()> {
    register_with_options(
        runtime,
        StdlibOptions {
            filesystem: policy,
            ..Default::default()
        },
    )
}

pub fn register_with_options(runtime: &mut Runtime, options: StdlibOptions) -> NativeResult<()> {
    register_with_temporary_allocator(runtime, options, None)
}

/// Register the standard library with an optional trusted host-owned temporary
/// allocator. Ordinary options remain transferable independently of the hook.
pub fn register_with_temporary_allocator(
    runtime: &mut Runtime,
    options: StdlibOptions,
    temporary_allocator: Option<filesystem::TemporaryAllocator>,
) -> NativeResult<()> {
    register_options(runtime, options, temporary_allocator, None)
}

fn register_options(
    runtime: &mut Runtime,
    options: StdlibOptions,
    temporary_allocator: Option<filesystem::TemporaryAllocator>,
    filesystem: Option<filesystem::PreparedFilesystemPolicy>,
) -> NativeResult<()> {
    runtime.register_native("float", NativeFunction::float_conversion())?;
    runtime.register_native("str", NativeFunction::string_conversion())?;
    for (name, convert, returns) in [
        (
            "int",
            int_value as fn(&[Value]) -> Result<Value, String>,
            NativeType::Int,
        ),
        ("bool", bool_value, NativeType::Bool),
    ] {
        runtime.register_native(
            name,
            NativeFunction::new(
                NativeSignature::new(vec![NativeType::Any], returns),
                move |_, args| convert(args).map_err(NativeError::type_error),
            ),
        )?;
    }
    runtime.register_native(
        "type",
        NativeFunction::new(
            NativeSignature::new(vec![NativeType::Any], NativeType::String),
            |_, args| {
                let [value] = args else {
                    return Err(NativeError::type_error(
                        "type() expects exactly one argument",
                    ));
                };
                Ok(Value::String(value.type_name().into()))
            },
        ),
    )?;
    runtime.register_native(
        "len",
        NativeFunction::new(
            NativeSignature::new(
                vec![NativeType::OneOf(vec![
                    NativeType::String,
                    NativeType::Bytes,
                    NativeType::List,
                    NativeType::Map,
                ])],
                NativeType::Int,
            ),
            |_, args| len_value(args),
        ),
    )?;
    runtime.register_native(
        "sleep",
        NativeFunction::new(
            NativeSignature::new(vec![NativeType::Int], NativeType::Null),
            sleep_value,
        ),
    )?;
    let filesystem = match filesystem {
        Some(filesystem) => filesystem,
        None => filesystem::PreparedFilesystemPolicy::new(options.filesystem)?,
    };
    let module_policy = filesystem.clone().into_policy();
    runtime.set_module_policy(move |path| module_policy.check_path(path, false));
    output::register(runtime)?;
    bytes::register(runtime)?;
    random::register(runtime, options.random)?;
    encoding::register(runtime)?;
    hash::register(runtime)?;
    data_text::register(runtime)?;
    csv::register(runtime, filesystem.clone())?;
    json::register(runtime)?;
    config::register(runtime)?;
    strings::register(runtime)?;
    html::register(runtime)?;
    password::register(runtime, options.password)?;
    url::register(runtime)?;
    math::register(runtime)?;
    collections::register(runtime)?;
    streams::register(
        runtime,
        options.streams,
        filesystem.clone(),
        options.http.clone(),
    )?;
    http::register(runtime, options.http, filesystem.clone())?;
    filesystem::register_with_temporary_allocator(
        runtime,
        filesystem.clone(),
        temporary_allocator,
    )?;
    system::register(runtime, filesystem.clone())?;
    date::register(runtime)?;
    date_operations::register(runtime)?;
    clock::register(runtime)?;
    log::register(runtime, options.log, filesystem.clone())?;
    paths::register(runtime)?;
    mail::register_prepared(runtime, options.mail, filesystem, options.process.clone())?;
    process::register(runtime, options.process)?;
    environment::register(runtime)?;
    cli::register(runtime)?;
    Ok(())
}

fn len_value(args: &[Value]) -> NativeResult {
    let length = match args {
        [Value::String(value)] => value.chars().count(),
        [Value::Bytes(value)] => value.len(),
        [Value::List(value)] => value.len(),
        [Value::Map(value)] => value.len(),
        _ => {
            return Err(NativeError::type_error(
                "len() expects one string, bytes, list, or map",
            ));
        }
    };
    i64::try_from(length)
        .map(Value::Int)
        .map_err(|_| NativeError::new("RangeError", "length exceeds i64 range"))
}

fn sleep_value(context: &mut RuntimeContext<'_>, args: &[Value]) -> NativeResult {
    let [Value::Int(milliseconds)] = args else {
        return Err(NativeError::type_error("sleep() expects one int duration"));
    };
    let milliseconds = u64::try_from(*milliseconds)
        .map_err(|_| NativeError::type_error("sleep() duration must be nonnegative"))?;
    context.permissions.require("sleep")?;
    let duration = Duration::from_millis(milliseconds);
    let start = Instant::now();
    loop {
        context.check_cancelled()?;
        let remaining = duration.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return Ok(Value::Null);
        }
        std::thread::sleep(remaining.min(Duration::from_millis(10)));
    }
}

fn argument<'a>(name: &str, args: &'a [Value]) -> Result<&'a Value, String> {
    let [value] = args else {
        return Err(format!("{name}() expects exactly one argument"));
    };
    Ok(value)
}

fn int_value(args: &[Value]) -> Result<Value, String> {
    let invalid =
        || "invalid conversion to int; expected an integral value in i64 range".to_string();
    let value = match argument("int", args)? {
        Value::Int(value) => *value,
        Value::Bool(value) => i64::from(*value),
        Value::Float(value)
            if value.is_finite()
                && value.fract() == 0.0
                && *value >= i64::MIN as f64
                && *value < -(i64::MIN as f64) =>
        {
            *value as i64
        }
        Value::String(value) => value.parse::<i64>().map_err(|_| invalid())?,
        _ => return Err(invalid()),
    };
    Ok(Value::Int(value))
}

fn bool_value(args: &[Value]) -> Result<Value, String> {
    let value = match argument("bool", args)? {
        Value::Bool(value) => *value,
        Value::Int(0) => false,
        Value::Int(1) => true,
        Value::Float(value) if *value == 0.0 => false,
        Value::Float(value) if *value == 1.0 => true,
        Value::String(value) if value == "true" => true,
        Value::String(value) if value == "false" => false,
        _ => {
            return Err(
                "invalid conversion to bool; expected bool, 0, 1, or the strings true/false".into(),
            );
        }
    };
    Ok(Value::Bool(value))
}

// A forked unit-test child can briefly inherit a locked file description,
// despite CLOEXEC. Keep the close/lock probe isolated from child setup so it
// tests the runtime's descriptor ownership, not a concurrent fork/exec window.
#[cfg(test)]
static DESCRIPTOR_LIFECYCLE_TEST: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests;
