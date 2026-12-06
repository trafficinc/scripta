//! Optional, bounded PHP-style cURL easy and multi APIs.
#![forbid(unsafe_code)]

mod batch;
mod options;
pub use batch::BatchConfig;
mod transfer;

use options::Request;
pub use options::{CurlOptions, OPTION_NAMES};
use scr_runtime::{
    MapKey, NativeError, NativeFunction, NativeObject, NativeResult, NativeSignature, NativeType,
    Runtime, RuntimeContext, Value,
};
use std::{
    cell::{Cell, RefCell},
    rc::{Rc, Weak},
    time::Duration,
};
use transfer::{Driver, Response};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const CAPABILITIES: &[&str] = &[
    "easy",
    "multi",
    "http",
    "https",
    "http.batch",
    "http.downloadBatch",
];
pub const HTTP_FUNCTIONS: &[&str] = &["Http::batch", "Http::downloadBatch"];
pub const FUNCTIONS: &[&str] = &[
    "curl_init",
    "curl_setopt",
    "curl_setopt_array",
    "curl_exec",
    "curl_errno",
    "curl_error",
    "curl_getinfo",
    "curl_close",
    "curl_multi_init",
    "curl_multi_add_handle",
    "curl_multi_exec",
    "curl_multi_select",
    "curl_multi_info_read",
    "curl_multi_getcontent",
    "curl_multi_remove_handle",
    "curl_multi_close",
];
pub const INFO_NAMES: &[(&str, &str)] = &[
    ("CURLINFO_HTTP_CODE", "http_code"),
    ("CURLINFO_RESPONSE_CODE", "http_code"),
    ("CURLINFO_TOTAL_TIME", "total_time"),
    ("CURLINFO_EFFECTIVE_URL", "url"),
    ("CURLINFO_REDIRECT_COUNT", "redirect_count"),
    ("CURLINFO_SIZE_DOWNLOAD", "size_download"),
];

fn error(message: &str) -> NativeError {
    NativeError::new("CurlError", message)
}
fn limit(message: &str) -> NativeError {
    NativeError::new("CurlLimitError", message)
}
fn state_error(message: &str) -> NativeError {
    NativeError::new("CurlStateError", message)
}
fn payload(context: &RuntimeContext<'_>, bytes: usize) -> NativeResult<()> {
    if context
        .max_value_bytes
        .is_some_and(|max| bytes.saturating_add(std::mem::size_of::<Value>()) > max)
    {
        return Err(limit("cURL value byte limit exceeded"));
    }
    Ok(())
}

struct Host {
    owner: Rc<()>,
    options: CurlOptions,
    buffered: Rc<Cell<usize>>,
    handles: RefCell<Vec<Weak<Easy>>>,
    multis: RefCell<Vec<Weak<Multi>>>,
}
impl Host {
    fn available_handles(&self) -> usize {
        let mut handles = self.handles.borrow_mut();
        handles.retain(|h| h.upgrade().is_some_and(|h| !h.closed.get()));
        self.options.max_handles.saturating_sub(handles.len())
    }
    fn create_easy(
        &self,
        context: &RuntimeContext<'_>,
        request: Request,
    ) -> NativeResult<Rc<Easy>> {
        if self.available_handles() == 0 {
            return Err(limit("cURL easy handle limit exceeded"));
        }
        payload(context, request.bytes())?;
        let handle = Rc::new(Easy {
            owner: self.owner.clone(),
            request: RefCell::new(request),
            response: Rc::new(RefCell::new(Response::new(self.buffered.clone()))),
            member: RefCell::new(Weak::new()),
            closed: Cell::new(false),
        });
        self.handles.borrow_mut().push(Rc::downgrade(&handle));
        Ok(handle)
    }
}
struct Easy {
    owner: Rc<()>,
    request: RefCell<Request>,
    response: Rc<RefCell<Response>>,
    member: RefCell<Weak<Multi>>,
    closed: Cell<bool>,
}
struct Multi {
    owner: Rc<()>,
    driver: RefCell<Option<Driver>>,
}

#[derive(Clone)]
struct EasyObject(Rc<Easy>);
#[derive(Clone)]
struct MultiObject(Rc<Multi>);
impl std::fmt::Debug for EasyObject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CurlHandle")
            .field("closed", &self.0.closed.get())
            .finish_non_exhaustive()
    }
}
impl std::fmt::Debug for MultiObject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CurlMultiHandle")
            .field("closed", &self.0.driver.borrow().is_none())
            .finish_non_exhaustive()
    }
}
impl NativeObject for EasyObject {
    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }
    fn type_name(&self) -> &str {
        "CurlHandle"
    }
    fn payload_bytes(&self) -> usize {
        self.0
            .request
            .borrow()
            .bytes()
            .saturating_add(self.0.response.borrow().bytes())
    }
    fn get_property(&self, name: &str) -> Result<Value, String> {
        match name {
            "closed" => Ok(Value::Bool(self.0.closed.get())),
            _ => Err("unknown CurlHandle property".into()),
        }
    }
}
impl NativeObject for MultiObject {
    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }
    fn type_name(&self) -> &str {
        "CurlMultiHandle"
    }
    fn payload_bytes(&self) -> usize {
        self.0.driver.borrow().as_ref().map_or(0, Driver::bytes)
    }
    fn get_property(&self, name: &str) -> Result<Value, String> {
        match name {
            "closed" => Ok(Value::Bool(self.0.driver.borrow().is_none())),
            _ => Err("unknown CurlMultiHandle property".into()),
        }
    }
}

fn easy(value: &Value, context: &RuntimeContext<'_>) -> NativeResult<Rc<Easy>> {
    let Value::NativeObject(object) = value else {
        return Err(NativeError::type_error("expected CurlHandle"));
    };
    let handle = object
        .as_any()
        .and_then(|o| o.downcast_ref::<EasyObject>())
        .ok_or_else(|| NativeError::type_error("expected CurlHandle"))?;
    if !context
        .runtime_identity
        .as_ref()
        .is_some_and(|id| Rc::ptr_eq(id, &handle.0.owner))
    {
        return Err(state_error("CurlHandle belongs to another runtime"));
    }
    Ok(handle.0.clone())
}
fn multi(value: &Value, context: &RuntimeContext<'_>) -> NativeResult<Rc<Multi>> {
    let Value::NativeObject(object) = value else {
        return Err(NativeError::type_error("expected CurlMultiHandle"));
    };
    let handle = object
        .as_any()
        .and_then(|o| o.downcast_ref::<MultiObject>())
        .ok_or_else(|| NativeError::type_error("expected CurlMultiHandle"))?;
    if !context
        .runtime_identity
        .as_ref()
        .is_some_and(|id| Rc::ptr_eq(id, &handle.0.owner))
    {
        return Err(state_error("CurlMultiHandle belongs to another runtime"));
    }
    Ok(handle.0.clone())
}
impl Easy {
    fn open(&self) -> NativeResult<()> {
        if self.closed.get() {
            return Err(state_error("CurlHandle is closed"));
        }
        Ok(())
    }
    fn detached(&self) -> NativeResult<()> {
        self.open()?;
        if self.member.borrow().upgrade().is_some() {
            return Err(state_error("CurlHandle is attached to a multi handle"));
        }
        Ok(())
    }
    fn close(&self) {
        let member = std::mem::take(&mut *self.member.borrow_mut()).upgrade();
        if let Some(member) = member {
            if let Some(driver) = member.driver.borrow_mut().as_mut() {
                driver.remove(self);
            }
        }
        self.closed.set(true);
        self.response.borrow_mut().clear();
        *self.request.borrow_mut() = Request::empty();
    }
}
impl Drop for Multi {
    fn drop(&mut self) {
        self.driver.get_mut().take();
    }
}

/// Register without performing I/O or creating native cURL handles.
pub fn register(runtime: &mut Runtime) -> NativeResult<()> {
    register_with_options(runtime, CurlOptions::default())
}
/// Register host ceilings once; scripts cannot raise these limits.
pub fn register_with_options(runtime: &mut Runtime, options: CurlOptions) -> NativeResult<()> {
    register_with_batch_config(runtime, options, BatchConfig::default())
}
/// Hosts should pass the same HTTP ceilings and filesystem policy as their stdlib.
pub fn register_with_batch_config(
    runtime: &mut Runtime,
    options: CurlOptions,
    config: BatchConfig,
) -> NativeResult<()> {
    options.validate()?;
    let config = config.prepare()?;
    for name in OPTION_NAMES {
        runtime.register_constant(*name, Value::String((*name).into()))?;
    }
    for (name, field) in INFO_NAMES {
        runtime.register_constant(*name, Value::String((*field).into()))?;
    }
    for (name, code) in [
        ("CURLM_OK", 0),
        ("CURLE_OK", 0),
        ("CURLE_COULDNT_CONNECT", 7),
        ("CURLE_HTTP_RETURNED_ERROR", 22),
        ("CURLE_OPERATION_TIMEDOUT", 28),
        ("CURLE_ABORTED_BY_CALLBACK", 42),
    ] {
        runtime.register_constant(name, Value::Int(code))?;
    }
    runtime.register_constant("CURLMSG_DONE", Value::String("done".into()))?;
    let host = Rc::new(Host {
        owner: runtime.native_identity(),
        options,
        buffered: Rc::new(Cell::new(0)),
        handles: RefCell::new(vec![]),
        multis: RefCell::new(vec![]),
    });
    let cleanup = host.clone();
    runtime.add_execution_cleanup(move || {
        for multi in cleanup
            .multis
            .borrow_mut()
            .drain(..)
            .filter_map(|h| h.upgrade())
        {
            multi.driver.borrow_mut().take();
        }
        for handle in cleanup
            .handles
            .borrow_mut()
            .drain(..)
            .filter_map(|h| h.upgrade())
        {
            handle.close();
        }
        Ok(())
    });
    for name in FUNCTIONS {
        let host = host.clone();
        runtime.register(
            *name,
            NativeFunction::new(signature(name), move |context, args| {
                context.check_cancelled()?;
                dispatch(name, &host, context, args)
            }),
        )?;
    }
    batch::register(runtime, host, config)?;
    Ok(())
}

fn signature(name: &str) -> NativeSignature {
    use NativeType::*;
    let easy = Object("CurlHandle");
    let multi = Object("CurlMultiHandle");
    match name {
        "curl_init" => NativeSignature::new(vec![], easy).with_optional(vec![String]),
        "curl_multi_init" => NativeSignature::new(vec![], multi),
        "curl_setopt" => NativeSignature::new(vec![easy, String, Any], Bool),
        "curl_setopt_array" => NativeSignature::new(vec![easy, OneOf(vec![Map, List])], Bool),
        "curl_exec" | "curl_multi_getcontent" => {
            NativeSignature::new(vec![easy], OneOf(vec![Bytes, Bool]))
        }
        "curl_errno" => NativeSignature::new(vec![easy], Int),
        "curl_error" => NativeSignature::new(vec![easy], String),
        "curl_getinfo" => NativeSignature::new(vec![easy], Any).with_optional(vec![String]),
        "curl_close" => NativeSignature::new(vec![easy], Null),
        "curl_multi_close" => NativeSignature::new(vec![multi], Null),
        "curl_multi_add_handle" | "curl_multi_remove_handle" => {
            NativeSignature::new(vec![multi, easy], Int)
        }
        "curl_multi_select" => NativeSignature::new(vec![multi], Int).with_optional(vec![Float]),
        "curl_multi_info_read" => NativeSignature::new(vec![multi], OneOf(vec![Map, Bool])),
        _ => NativeSignature::new(vec![multi], Int),
    }
}

fn dispatch(
    name: &str,
    host: &Rc<Host>,
    context: &mut RuntimeContext<'_>,
    args: &[Value],
) -> NativeResult {
    match name {
        "curl_init" => {
            if host.available_handles() == 0 {
                return Err(limit("cURL easy handle limit exceeded"));
            }
            let mut request = Request::new(&host.options);
            if let Some(Value::String(url)) = args.first() {
                request.set("CURLOPT_URL", &Value::String(url.clone()), &host.options)?;
            }
            let handle = host.create_easy(context, request)?;
            Ok(Value::NativeObject(Rc::new(EasyObject(handle))))
        }
        "curl_multi_init" => {
            let mut multis = host.multis.borrow_mut();
            multis.retain(|m| m.upgrade().is_some_and(|m| m.driver.borrow().is_some()));
            if multis.len() >= host.options.max_multi_handles {
                return Err(limit("cURL multi handle limit exceeded"));
            }
            let handle = Rc::new(Multi {
                owner: host.owner.clone(),
                driver: RefCell::new(Some(Driver::new(&host.options)?)),
            });
            multis.push(Rc::downgrade(&handle));
            Ok(Value::NativeObject(Rc::new(MultiObject(handle))))
        }
        "curl_setopt" | "curl_setopt_array" => {
            let handle = easy(&args[0], context)?;
            handle.detached()?;
            let mut request = handle.request.borrow().clone();
            if name == "curl_setopt" {
                let Value::String(option) = &args[1] else {
                    unreachable!()
                };
                request.set(option, &args[2], &host.options)?;
            } else {
                match &args[1] {
                    Value::List(values) if values.is_empty() => {}
                    Value::Map(values) => {
                        for (key, value) in values {
                            let MapKey::String(key) = key else {
                                return Err(NativeError::type_error(
                                    "cURL options require string keys",
                                ));
                            };
                            request.set(key, value, &host.options)?;
                        }
                    }
                    _ => {
                        return Err(NativeError::type_error(
                            "cURL options require a map or empty list",
                        ));
                    }
                }
            }
            payload(
                context,
                request
                    .bytes()
                    .saturating_add(handle.response.borrow().bytes()),
            )?;
            *handle.request.borrow_mut() = request;
            Ok(Value::Bool(true))
        }
        "curl_close" => {
            easy(&args[0], context)?.close();
            Ok(Value::Null)
        }
        "curl_exec" => {
            context.permissions.require_host_switch("http.request")?;
            let handle = easy(&args[0], context)?;
            handle.detached()?;
            let mut driver = Driver::new(&host.options)?;
            driver.add(handle.clone(), context, &host.options)?;
            while driver.perform(context, &host.options)? > 0 {
                driver.wait(context, Duration::from_millis(50))?;
            }
            let result = handle.response.borrow();
            result.check_authority()?;
            if result.code != 0 {
                return Ok(Value::Bool(false));
            }
            if !handle.request.borrow().return_transfer {
                return Ok(Value::Bool(true));
            }
            payload(context, result.body.len())?;
            Ok(Value::Bytes(Rc::from(result.body.as_slice())))
        }
        "curl_errno" | "curl_error" | "curl_getinfo" | "curl_multi_getcontent" => {
            let handle = easy(&args[0], context)?;
            handle.open()?;
            let result = handle.response.borrow();
            result.check_authority()?;
            match name {
                "curl_errno" => Ok(Value::Int(i64::from(result.code))),
                "curl_error" => Ok(Value::String(result.message.clone())),
                "curl_getinfo" => result.info(args.get(1), context),
                _ => {
                    if !result.done {
                        return Err(state_error("cURL transfer has not completed"));
                    }
                    if result.code != 0 || !handle.request.borrow().return_transfer {
                        return Ok(Value::Bool(false));
                    }
                    payload(context, result.body.len())?;
                    Ok(Value::Bytes(Rc::from(result.body.as_slice())))
                }
            }
        }
        _ => {
            let multi = multi(&args[0], context)?;
            if name == "curl_multi_close" {
                multi.driver.borrow_mut().take();
                return Ok(Value::Null);
            }
            let mut driver = multi.driver.borrow_mut();
            let driver = driver
                .as_mut()
                .ok_or_else(|| state_error("CurlMultiHandle is closed"))?;
            match name {
                "curl_multi_add_handle" => {
                    context.permissions.require_host_switch("http.request")?;
                    let handle = easy(&args[1], context)?;
                    handle.detached()?;
                    payload(
                        context,
                        driver
                            .bytes()
                            .saturating_add(std::mem::size_of::<Value>())
                            .saturating_add(handle.request.borrow().bytes().saturating_mul(2)),
                    )?;
                    driver.add(handle.clone(), context, &host.options)?;
                    *handle.member.borrow_mut() = Rc::downgrade(&multi);
                    Ok(Value::Int(0))
                }
                "curl_multi_remove_handle" => {
                    let handle = easy(&args[1], context)?;
                    handle.open()?;
                    if !handle
                        .member
                        .borrow()
                        .upgrade()
                        .is_some_and(|m| Rc::ptr_eq(&m, &multi))
                    {
                        return Err(state_error(
                            "CurlHandle is not attached to this multi handle",
                        ));
                    }
                    driver.remove(&handle);
                    *handle.member.borrow_mut() = Weak::new();
                    Ok(Value::Int(0))
                }
                "curl_multi_exec" => {
                    context.permissions.require_host_switch("http.request")?;
                    let running = driver.perform(context, &host.options)?;
                    payload(context, driver.bytes())?;
                    Ok(Value::Int(running as i64))
                }
                "curl_multi_select" => {
                    let seconds = match args.get(1) {
                        Some(Value::Float(n)) => *n,
                        _ => 1.0,
                    };
                    if !seconds.is_finite() || !(0.0..=60.0).contains(&seconds) {
                        return Err(NativeError::type_error(
                            "cURL wait must be finite and between 0 and 60 seconds",
                        ));
                    }
                    driver
                        .wait(context, Duration::from_secs_f64(seconds))
                        .map(|n| Value::Int(i64::from(n)))
                }
                "curl_multi_info_read" => driver.message(context),
                _ => Err(error("unknown cURL operation")),
            }
        }
    }
}
