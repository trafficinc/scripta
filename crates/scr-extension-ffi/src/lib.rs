//! Experimental trusted native extensions. No CLI discovery is performed here.
//!
//! Unsafe code is confined to this crate. See docs/native-extensions.md for the
//! trust contract, ownership rules and intentionally unsupported ABI features.
pub mod abi;
mod resources;
pub mod sdk;

use abi::{Descriptor, Scalar, Slice};
use libloading::Library;
use scr_runtime::{
    NativeError, NativeFunction, NativeResult, NativeSignature, NativeType, Runtime,
    RuntimeContext, Value,
};
use std::{
    cell::{Cell, RefCell},
    collections::{BTreeMap, BTreeSet},
    ffi::c_void,
    marker::PhantomData,
    mem::{ManuallyDrop, size_of},
    path::Path,
    ptr,
    rc::{Rc, Weak},
    slice, str,
};

const MAX_FUNCTIONS: usize = 256;
const MAX_PARAMETERS: usize = 32;
const MAX_TEXT: usize = 256;
const MAX_PAYLOAD: usize = 16 * 1024 * 1024;

fn payload_limit(context: &RuntimeContext<'_>) -> usize {
    context
        .max_value_bytes
        .map(|limit| limit.saturating_sub(size_of::<Value>()))
        .unwrap_or(MAX_PAYLOAD)
        .min(MAX_PAYLOAD)
}

fn invalid() -> NativeError {
    NativeError::new("ExtensionError", "invalid native extension contract")
}

fn native_type(tag: u32) -> NativeResult<NativeType> {
    Ok(match tag {
        abi::NULL => NativeType::Null,
        abi::BOOL => NativeType::Bool,
        abi::INT => NativeType::Int,
        abi::FLOAT => NativeType::Float,
        abi::STRING => NativeType::String,
        abi::BYTES => NativeType::Bytes,
        abi::RESOURCE => NativeType::Object("ExtensionResource"),
        _ => return Err(invalid()),
    })
}

// SAFETY: callers guarantee that non-null pointers refer to readable ranges for
// the borrow. Length/null checks reject malformed metadata, not malicious pointers.
unsafe fn borrowed<'a, T>(data: *const T, len: usize, max: usize) -> NativeResult<&'a [T]> {
    if len > max || len > isize::MAX as usize / size_of::<T>() || (len != 0 && data.is_null()) {
        return Err(invalid());
    }
    if len == 0 {
        return Ok(&[]);
    }
    // SAFETY: the extension contract supplies aligned, initialized, readable T.
    Ok(unsafe { slice::from_raw_parts(data, len) })
}

unsafe fn text(value: Slice) -> NativeResult<String> {
    // SAFETY: metadata strings remain readable while the library is loaded.
    let bytes = unsafe { borrowed(value.data, value.len, MAX_TEXT)? };
    str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| invalid())
}

struct RegisteredFunction {
    name: String,
    signature: NativeSignature,
    invoke: abi::Invoke,
}

/// A validated library descriptor. Libraries remain mapped until process exit,
/// including after validation failure, so destructors cannot invalidate callbacks.
pub struct Extension {
    name: String,
    version: String,
    functions: Vec<RegisteredFunction>,
    create: unsafe extern "C" fn(*mut *mut c_void) -> u32,
    destroy: unsafe extern "C" fn(*mut c_void),
    create_configured:
        Option<unsafe extern "C" fn(*const abi::Setting, usize, *mut *mut c_void) -> u32>,
    // Library initialization and lifecycle calls remain on the loading thread.
    _thread: PhantomData<Rc<()>>,
}

impl Extension {
    /// Load a trusted library from an absolute path. No platform search is used
    /// for the extension itself; dependent libraries follow platform loader rules.
    ///
    /// # Safety
    /// The caller must trust the library and its dependencies, including loader
    /// initializers. All foreign code must obey abi's pointer, lifetime, threading
    /// and ownership contracts and never unwind across the boundary. Validation
    /// cannot establish these conditions for arbitrary native code.
    pub unsafe fn load(path: &Path) -> NativeResult<Self> {
        if !path.is_absolute() {
            return Err(invalid());
        }
        let metadata = std::fs::symlink_metadata(path).map_err(|_| invalid())?;
        if !metadata.is_file() {
            return Err(invalid());
        }
        // SAFETY: the caller authorizes execution of trusted loader initializers.
        #[cfg(unix)]
        let library = unsafe {
            libloading::os::unix::Library::open(
                Some(path),
                libloading::os::unix::RTLD_NOW | libloading::os::unix::RTLD_LOCAL,
            )
        }
        .map(Library::from);
        #[cfg(windows)]
        // SAFETY: the caller trusts this installation and its dependencies; path
        // was checked as absolute, as required by DLL_LOAD_DIR.
        let library = unsafe {
            // Dependencies come from the installation and trusted OS/application
            // directories, excluding working-directory and PATH DLL lookup.
            libloading::os::windows::Library::load_with_flags(
                path,
                libloading::os::windows::LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR
                    | libloading::os::windows::LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
            )
        }
        .map(Library::from);
        let library = ManuallyDrop::new(library.map_err(|_| invalid())?);
        // SAFETY: a conforming library exports precisely this entry signature.
        let entry = unsafe { library.get::<abi::Entry>(b"scripta_extension_v2\0") }
            .map_err(|_| invalid())?;
        // SAFETY: the entry returns a static, aligned header followed by the
        // descriptor layout specified by its checked version and size.
        let header = unsafe { entry() };
        if header.is_null() {
            return Err(invalid());
        }
        // SAFETY: the entry contract guarantees a readable Header, even on mismatch.
        let header_value = unsafe { *header };
        if header_value.abi_version != abi::ABI_VERSION
            || header_value.descriptor_size as usize != size_of::<Descriptor>()
        {
            return Err(invalid());
        }
        // SAFETY: the header identifies the complete descriptor layout.
        let descriptor = unsafe { *header.cast::<Descriptor>() };
        // SAFETY: descriptor ranges remain valid for the process lifetime.
        let (name, version) = unsafe { (text(descriptor.name)?, text(descriptor.version)?) };
        if name.is_empty()
            || !name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
            || version.is_empty()
        {
            return Err(invalid());
        }
        let mut functions = Vec::new();
        let mut names = BTreeSet::new();
        // SAFETY: conforming descriptors supply readable function records.
        for function in unsafe {
            borrowed(
                descriptor.functions,
                descriptor.function_count,
                MAX_FUNCTIONS,
            )?
        } {
            // SAFETY: function names and parameter tags are static metadata.
            let name = unsafe { text(function.name)? };
            if name.is_empty() || !names.insert(name.clone()) {
                return Err(invalid());
            }
            // SAFETY: parameter_count bounds the static parameter array.
            let parameters = unsafe {
                borrowed(
                    function.parameters,
                    function.parameter_count,
                    MAX_PARAMETERS,
                )?
            }
            .iter()
            .map(|tag| native_type(*tag))
            .collect::<NativeResult<Vec<_>>>()?;
            functions.push(RegisteredFunction {
                name,
                signature: NativeSignature::new(parameters, native_type(function.returns)?),
                invoke: function.invoke.ok_or_else(invalid)?,
            });
        }
        Ok(Self {
            name,
            version,
            functions,
            create: descriptor.create.ok_or_else(invalid)?,
            destroy: descriptor.destroy.ok_or_else(invalid)?,
            create_configured: descriptor.create_configured,
            _thread: PhantomData,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn version(&self) -> &str {
        &self.version
    }

    /// Explicit machine configuration authorizes execution of trusted native code.
    /// Libraries and dependencies must implement the documented native contract,
    /// just as linked native dependencies must. This is not an isolation boundary.
    pub fn load_configured(path: &Path) -> NativeResult<Self> {
        // SAFETY: this boundary treats explicitly configured native installations
        // as trusted host dependencies. Configuration is never sourced from scripts.
        unsafe { Self::load(path) }
    }

    pub fn signatures(&self) -> impl Iterator<Item = (&str, &NativeSignature)> {
        self.functions
            .iter()
            .map(|function| (function.name.as_str(), &function.signature))
    }

    /// Create one runtime-local instance and register through the public API.
    /// Discard the runtime if registration fails, as with compiled extensions.
    pub fn register(&self, runtime: &mut Runtime) -> NativeResult<()> {
        self.register_with_settings(runtime, &[])
    }

    pub fn register_with_settings(
        &self,
        runtime: &mut Runtime,
        settings: &[(String, Value)],
    ) -> NativeResult<()> {
        if settings.len() > 64 {
            return Err(invalid());
        }
        let settings = settings
            .iter()
            .map(|(name, value)| {
                Ok(abi::Setting {
                    name: Slice {
                        data: name.as_ptr(),
                        len: name.len(),
                    },
                    value: scalar(value)?,
                })
            })
            .collect::<NativeResult<Vec<_>>>()?;
        let mut state = ptr::null_mut();
        let status = if let Some(create) = self.create_configured {
            // SAFETY: all names/values remain borrowed until initialization returns.
            unsafe { create(settings.as_ptr(), settings.len(), &mut state) }
        } else if settings.is_empty() {
            // SAFETY: the validated function initializes our writable state slot.
            unsafe { (self.create)(&mut state) }
        } else {
            return Err(invalid());
        };
        let instance = Rc::new(Instance {
            state,
            destroy: self.destroy,
            identity: runtime.native_identity(),
            resources: RefCell::new(BTreeMap::new()),
            cleanup_failed: Cell::new(false),
        });
        if status != abi::OK {
            return Err(invalid());
        }
        for (function_index, function) in self.functions.iter().enumerate() {
            let instance = instance.clone();
            let invoke = function.invoke;
            runtime.register(
                &function.name,
                NativeFunction::new(function.signature.clone(), move |context, arguments| {
                    context.check_cancelled()?;
                    if !context
                        .runtime_identity
                        .as_ref()
                        .is_some_and(|id| Rc::ptr_eq(id, &instance.identity))
                    {
                        return Err(invalid());
                    }
                    let arguments: Vec<_> = arguments
                        .iter()
                        .map(|value| resources::argument(value, &instance))
                        .collect::<NativeResult<_>>()?;
                    let mut frame = Frame {
                        context,
                        result: None,
                        error: None,
                        instance: &instance,
                        pending: Vec::new(),
                    };
                    let call = abi::Call {
                        context: (&mut frame as *mut Frame<'_, '_>).cast(),
                        max_payload_bytes: payload_limit(frame.context),
                        checkpoint,
                        result,
                        function_index,
                        max_resource_bytes: payload_limit(frame.context)
                            .saturating_sub(size_of::<resources::Resource>()),
                        resource_create: resources::create,
                        resource_get: resources::get,
                        resource_close: resources::close,
                    };
                    // SAFETY: borrowed arguments/call remain alive until return. The
                    // Rc retains runtime state; callbacks cannot escape this frame.
                    let status = unsafe {
                        invoke(instance.state, &call, arguments.as_ptr(), arguments.len())
                    };
                    frame.context.check_cancelled()?;
                    if let Some(error) = frame.error {
                        return Err(error);
                    }
                    if status != abi::OK {
                        return Err(NativeError::new(
                            match status {
                                abi::LIMIT => "ResourceLimitError",
                                abi::TYPE_ERROR => "TypeError",
                                _ => "ExtensionError",
                            },
                            match status {
                                abi::LIMIT => "native extension value limit exceeded",
                                abi::TYPE_ERROR => "invalid native extension argument",
                                _ => "native extension call failed",
                            },
                        ));
                    }
                    frame.result.ok_or_else(invalid)
                }),
            )?;
        }
        let cleanup = instance.clone();
        runtime.add_execution_cleanup(move || resources::cleanup(&cleanup));
        Ok(())
    }
}

struct Instance {
    state: *mut c_void,
    destroy: unsafe extern "C" fn(*mut c_void),
    identity: Rc<()>,
    resources: RefCell<BTreeMap<i64, Weak<resources::Resource>>>,
    cleanup_failed: Cell<bool>,
}
impl Drop for Instance {
    fn drop(&mut self) {
        // External closed aliases must not pin instance state. Close any remaining
        // resources before destroying state, including partial-registration teardown.
        let _ = resources::cleanup(self);
        // SAFETY: this is the last runtime-local owner and libraries never unload.
        // Destroy accepts null and partially initialized state per the ABI.
        unsafe { (self.destroy)(self.state) };
    }
}

fn scalar(value: &Value) -> NativeResult<Scalar> {
    let mut result = Scalar {
        tag: abi::NULL,
        integer: 0,
        float: 0.0,
        bytes: Slice {
            data: ptr::null(),
            len: 0,
        },
    };
    match value {
        Value::Null => {}
        Value::Bool(value) => {
            result.tag = abi::BOOL;
            result.integer = i64::from(*value);
        }
        Value::Int(value) => {
            result.tag = abi::INT;
            result.integer = *value;
        }
        Value::Float(value) if value.is_finite() => {
            result.tag = abi::FLOAT;
            result.float = *value;
        }
        Value::String(value) => {
            result.tag = abi::STRING;
            result.bytes = Slice {
                data: value.as_ptr(),
                len: value.len(),
            };
        }
        Value::Bytes(value) => {
            result.tag = abi::BYTES;
            result.bytes = Slice {
                data: value.as_ptr(),
                len: value.len(),
            };
        }
        _ => return Err(invalid()),
    }
    Ok(result)
}

struct Frame<'a, 'b> {
    context: &'a RuntimeContext<'b>,
    result: Option<Value>,
    error: Option<NativeError>,
    instance: &'a Rc<Instance>,
    pending: Vec<Rc<resources::Resource>>,
}

unsafe extern "C" fn checkpoint(context: *mut c_void) -> u32 {
    // SAFETY: the extension returns the unchanged call context synchronously.
    let frame = unsafe { &mut *context.cast::<Frame<'_, '_>>() };
    if let Err(error) = frame.context.check_cancelled() {
        frame.error = Some(error);
        abi::ERROR
    } else if frame.error.is_some() {
        abi::ERROR
    } else {
        abi::OK
    }
}

unsafe extern "C" fn result(context: *mut c_void, value: *const Scalar) -> u32 {
    // SAFETY: the extension returns the unchanged call context synchronously.
    let frame = unsafe { &mut *context.cast::<Frame<'_, '_>>() };
    if frame.error.is_some() {
        return abi::ERROR;
    }
    let decoded = (|| {
        frame.context.check_cancelled()?;
        if value.is_null() || frame.result.is_some() {
            return Err(invalid());
        }
        // SAFETY: the extension supplies one initialized Scalar until we return.
        let value = unsafe { *value };
        Ok(match value.tag {
            abi::NULL => Value::Null,
            abi::BOOL if matches!(value.integer, 0 | 1) => Value::Bool(value.integer != 0),
            abi::INT => Value::Int(value.integer),
            abi::FLOAT if value.float.is_finite() => Value::Float(value.float),
            abi::RESOURCE => {
                Value::NativeObject(resources::lookup(frame.instance, value.integer, true)?)
            }
            abi::STRING | abi::BYTES => {
                let limit = payload_limit(frame.context);
                if value.bytes.len > limit {
                    return Err(NativeError::new(
                        "ResourceLimitError",
                        "native extension result exceeds value limit",
                    ));
                }
                // SAFETY: result data remains readable through this callback.
                let bytes = unsafe { borrowed(value.bytes.data, value.bytes.len, limit)? };
                if value.tag == abi::STRING {
                    Value::String(str::from_utf8(bytes).map_err(|_| invalid())?.to_owned())
                } else {
                    Value::Bytes(bytes.into())
                }
            }
            _ => return Err(invalid()),
        })
    })();
    match decoded {
        Ok(value) => {
            frame.result = Some(value);
            abi::OK
        }
        Err(error) => {
            frame.error = Some(error);
            abi::ERROR
        }
    }
}

#[cfg(test)]
mod sdk_tests;
#[cfg(test)]
mod tests;
