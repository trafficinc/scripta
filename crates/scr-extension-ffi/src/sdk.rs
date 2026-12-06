//! Small Rust authoring API. Unsafe conversion and ABI trampolines stay here;
//! plugins provide ordinary Rust callbacks and an exported entry via export_extension!.
use crate::abi;
use std::{
    any::Any,
    ffi::c_void,
    marker::PhantomData,
    mem::size_of,
    panic::{AssertUnwindSafe, catch_unwind},
    ptr,
    rc::Rc,
    str,
    sync::OnceLock,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Type {
    Null = abi::NULL,
    Bool = abi::BOOL,
    Int = abi::INT,
    Float = abi::FLOAT,
    String = abi::STRING,
    Bytes = abi::BYTES,
    Resource = abi::RESOURCE,
}
#[derive(Clone, Copy, Debug)]
pub enum Error {
    Failed,
    Limit,
    Type,
}
pub type Result<T> = std::result::Result<T, Error>;
impl Error {
    fn status(self) -> u32 {
        match self {
            Self::Failed => abi::ERROR,
            Self::Limit => abi::LIMIT,
            Self::Type => abi::TYPE_ERROR,
        }
    }
}

/// An opaque borrowed resource identity. Scripts never see this integer.
#[derive(Clone, Copy, Debug)]
pub struct Handle(i64);
#[derive(Clone, Copy, Debug)]
pub enum Input<'a> {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(&'a str),
    Bytes(&'a [u8]),
    Resource(Handle),
}
impl<'a> Input<'a> {
    pub fn string(self) -> Result<&'a str> {
        if let Self::String(value) = self {
            Ok(value)
        } else {
            Err(Error::Type)
        }
    }
    pub fn bytes(self) -> Result<&'a [u8]> {
        if let Self::Bytes(value) = self {
            Ok(value)
        } else {
            Err(Error::Type)
        }
    }
    pub fn int(self) -> Result<i64> {
        if let Self::Int(value) = self {
            Ok(value)
        } else {
            Err(Error::Type)
        }
    }
    pub fn bool(self) -> Result<bool> {
        if let Self::Bool(value) = self {
            Ok(value)
        } else {
            Err(Error::Type)
        }
    }
    pub fn resource(self) -> Result<Handle> {
        if let Self::Resource(value) = self {
            Ok(value)
        } else {
            Err(Error::Type)
        }
    }
}
pub enum Output {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(String),
    Bytes(Vec<u8>),
    Resource(Handle),
}

pub struct Function<S> {
    pub name: &'static str,
    pub parameters: &'static [Type],
    pub returns: Type,
    pub callback: for<'a> fn(&mut S, &mut Context<'a>, &[Input<'a>]) -> Result<Output>,
}
pub trait Plugin: 'static {
    type State: 'static;
    const NAME: &'static str;
    const VERSION: &'static str;
    fn functions() -> &'static [Function<Self::State>];
    fn create(settings: &Settings<'_>) -> Result<Self::State>;
}

// SAFETY: every caller obtains these borrowed buffers from a conforming host.
// The host guarantees provenance/readability; these checks bound lengths and nulls.
unsafe fn range<'a, T>(data: *const T, len: usize, max: usize) -> Result<&'a [T]> {
    if len > max || len > isize::MAX as usize / size_of::<T>() || (len != 0 && data.is_null()) {
        return Err(Error::Failed);
    }
    if len == 0 {
        Ok(&[])
    } else {
        // SAFETY: the host keeps len aligned initialized records alive for this borrow.
        Ok(unsafe { std::slice::from_raw_parts(data, len) })
    }
}
unsafe fn input<'a>(value: abi::Scalar, max: usize) -> Result<Input<'a>> {
    Ok(match value.tag {
        abi::NULL => Input::Null,
        abi::BOOL if matches!(value.integer, 0 | 1) => Input::Bool(value.integer != 0),
        abi::INT => Input::Int(value.integer),
        abi::FLOAT if value.float.is_finite() => Input::Float(value.float),
        abi::STRING | abi::BYTES => {
            // SAFETY: the host borrows the scalar's selected payload until return.
            let bytes = unsafe { range(value.bytes.data, value.bytes.len, max)? };
            if value.tag == abi::STRING {
                Input::String(str::from_utf8(bytes).map_err(|_| Error::Type)?)
            } else {
                Input::Bytes(bytes)
            }
        }
        abi::RESOURCE if value.integer > 0 => Input::Resource(Handle(value.integer)),
        _ => return Err(Error::Type),
    })
}

pub struct Settings<'a> {
    entries: &'a [abi::Setting],
}
impl<'a> Settings<'a> {
    pub fn get(&self, name: &str) -> Result<Option<Input<'a>>> {
        for entry in self.entries {
            // SAFETY: create borrows host-validated setting names and scalar data.
            let key = unsafe { range(entry.name.data, entry.name.len, 64)? };
            if key == name.as_bytes() {
                if entry.value.tag == abi::RESOURCE {
                    return Err(Error::Type);
                }
                // SAFETY: entry data lives as long as this settings view.
                return unsafe { input(entry.value, 4096) }.map(Some);
            }
        }
        Ok(None)
    }
}

struct OwnedResource {
    value: Box<dyn Any>,
}
/// Borrowed synchronous host access. Cannot be cloned, sent or retained in plugin state.
pub struct Context<'a> {
    call: &'a abi::Call,
    _thread: PhantomData<Rc<()>>,
}
impl Context<'_> {
    pub fn checkpoint(&self) -> Result<()> {
        // SAFETY: the unchanged context is borrowed synchronously, never retained.
        status(unsafe { (self.call.checkpoint)(self.call.context) })
    }
    pub fn require_payload(&self, bytes: usize) -> Result<()> {
        self.checkpoint()?;
        if bytes > self.call.max_payload_bytes {
            Err(Error::Limit)
        } else {
            Ok(())
        }
    }
    /// extra_bytes accounts for retained heap buffers not included in size_of::<T>().
    /// Check budgets before constructing large values; this is not a heap allocator cap.
    pub fn resource<T: 'static>(&mut self, value: T, extra_bytes: usize) -> Result<Handle> {
        self.checkpoint()?;
        let payload = size_of::<OwnedResource>()
            .checked_add(size_of::<T>())
            .and_then(|n| n.checked_add(extra_bytes))
            .ok_or(Error::Limit)?;
        if payload > self.call.max_resource_bytes {
            return Err(Error::Limit);
        }
        let mut resource = Box::new(OwnedResource {
            value: Box::new(value),
        });
        let mut id = 0;
        // SAFETY: host borrows the pointer now; ownership transfers only on OK.
        let result = unsafe {
            (self.call.resource_create)(
                self.call.context,
                (&mut *resource as *mut OwnedResource).cast(),
                Some(destroy_resource),
                payload,
                &mut id,
            )
        };
        status(result)?;
        let _ = Box::into_raw(resource);
        Ok(Handle(id))
    }
    /// Native references cannot escape this callback or overlap a host close.
    ///
    /// ```compile_fail
    /// use scr_extension_ffi::sdk::{Context, Handle, Result};
    /// fn escape<'a>(ctx: &'a mut Context<'_>, handle: Handle) -> Result<&'a mut u64> {
    ///     ctx.with_resource::<u64, _>(handle, |value| value)
    /// }
    /// ```
    ///
    /// ```compile_fail
    /// use scr_extension_ffi::sdk::{Context, Handle};
    /// fn close_while_borrowed(ctx: &mut Context<'_>, handle: Handle) {
    ///     let _ = ctx.with_resource::<u64, _>(handle, |value| {
    ///         let _ = ctx.close(handle);
    ///         *value = 0;
    ///     });
    /// }
    /// ```
    pub fn with_resource<T: 'static, R>(
        &mut self,
        handle: Handle,
        callback: impl FnOnce(&mut T) -> R,
    ) -> Result<R> {
        self.checkpoint()?;
        let mut resource = ptr::null_mut();
        // SAFETY: host validates runtime/extension identity and closed state. Safe
        // SDK-created resources always point to this image's OwnedResource layout.
        status(unsafe { (self.call.resource_get)(self.call.context, handle.0, &mut resource) })?;
        // SAFETY: this Context is uniquely borrowed. callback cannot close the
        // handle or reenter the host while it holds the mutable resource borrow.
        let resource = unsafe { &mut *resource.cast::<OwnedResource>() };
        let value = resource.value.downcast_mut::<T>().ok_or(Error::Type)?;
        Ok(callback(value))
    }
    pub fn close(&mut self, handle: Handle) -> Result<()> {
        self.checkpoint()?;
        // SAFETY: host checks identity and accepts already-closed handles.
        status(unsafe { (self.call.resource_close)(self.call.context, handle.0) })
    }
}
fn status(value: u32) -> Result<()> {
    if value == abi::OK {
        Ok(())
    } else {
        Err(Error::Failed)
    }
}
unsafe extern "C" fn destroy_resource(value: *mut c_void) -> u32 {
    // SAFETY: the host returns this unique transferred allocation exactly once.
    match catch_unwind(AssertUnwindSafe(|| {
        drop(unsafe { Box::from_raw(value.cast::<OwnedResource>()) })
    })) {
        Ok(()) => abi::OK,
        Err(_) => abi::ERROR,
    }
}

unsafe extern "C" fn invoke<P: Plugin>(
    state: *mut c_void,
    call: *const abi::Call,
    arguments: *const abi::Scalar,
    count: usize,
) -> u32 {
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<u32> {
        // SAFETY: the host borrows the call and declared argument array until return.
        let call = unsafe { &*call };
        let mut context = Context {
            call,
            _thread: PhantomData,
        };
        context.checkpoint()?;
        // SAFETY: host arguments remain readable and immutable throughout this call.
        let arguments = unsafe { range(arguments, count, 32)? }
            .iter()
            .map(|value| unsafe { input(*value, isize::MAX as usize) })
            .collect::<Result<Vec<_>>>()?;
        let function = P::functions()
            .get(call.function_index)
            .ok_or(Error::Failed)?;
        // SAFETY: create allocated P::State and calls cannot overlap or reenter it.
        let value = (function.callback)(
            unsafe { &mut *state.cast::<P::State>() },
            &mut context,
            &arguments,
        )?;
        context.checkpoint()?;
        let mut scalar = abi::Scalar {
            tag: abi::NULL,
            integer: 0,
            float: 0.0,
            bytes: abi::Slice {
                data: ptr::null(),
                len: 0,
            },
        };
        match &value {
            Output::Null => {}
            Output::Bool(v) => {
                scalar.tag = abi::BOOL;
                scalar.integer = i64::from(*v);
            }
            Output::Int(v) => {
                scalar.tag = abi::INT;
                scalar.integer = *v;
            }
            Output::Float(v) if v.is_finite() => {
                scalar.tag = abi::FLOAT;
                scalar.float = *v;
            }
            Output::String(v) => {
                context.require_payload(v.len())?;
                scalar.tag = abi::STRING;
                scalar.bytes = abi::Slice {
                    data: v.as_ptr(),
                    len: v.len(),
                };
            }
            Output::Bytes(v) => {
                context.require_payload(v.len())?;
                scalar.tag = abi::BYTES;
                scalar.bytes = abi::Slice {
                    data: v.as_ptr(),
                    len: v.len(),
                };
            }
            Output::Resource(v) => {
                scalar.tag = abi::RESOURCE;
                scalar.integer = v.0;
            }
            _ => return Err(Error::Type),
        }
        // SAFETY: value/scalar live until the host has synchronously copied them.
        Ok(unsafe { (call.result)(call.context, &scalar) })
    }));
    match result {
        Ok(Ok(status)) => status,
        Ok(Err(error)) => error.status(),
        Err(_) => abi::ERROR,
    }
}
unsafe extern "C" fn create<P: Plugin>(
    settings: *const abi::Setting,
    count: usize,
    out: *mut *mut c_void,
) -> u32 {
    let result = catch_unwind(AssertUnwindSafe(|| -> Result<()> {
        // SAFETY: the host borrows validated settings until this initializer returns.
        let settings = Settings {
            entries: unsafe { range(settings, count, 64)? },
        };
        let state = P::create(&settings)?;
        // SAFETY: transfer state ownership into the host's writable slot.
        unsafe { *out = Box::into_raw(Box::new(state)).cast() };
        Ok(())
    }));
    match result {
        Ok(Ok(())) => abi::OK,
        Ok(Err(error)) => error.status(),
        Err(_) => abi::ERROR,
    }
}
unsafe extern "C" fn create_default<P: Plugin>(out: *mut *mut c_void) -> u32 {
    // SAFETY: no settings are borrowed, and out remains the host's state slot.
    unsafe { create::<P>(ptr::null(), 0, out) }
}
unsafe extern "C" fn destroy<P: Plugin>(state: *mut c_void) {
    if !state.is_null() {
        // SAFETY: this allocation came from create and is returned exactly once.
        let _ = catch_unwind(AssertUnwindSafe(|| {
            drop(unsafe { Box::from_raw(state.cast::<P::State>()) })
        }));
    }
}

struct Storage {
    descriptor: Box<abi::Descriptor>,
    _functions: Vec<abi::Function>,
    _parameters: Vec<Vec<u32>>,
}
// SAFETY: these records own immutable metadata only; their pointers refer to owned
// heap arrays or static names, never plugin state. OnceLock publishes them once.
unsafe impl Send for Storage {}
// SAFETY: no metadata is ever mutated after publication; native state is separate.
unsafe impl Sync for Storage {}
pub struct Export<P: Plugin> {
    storage: OnceLock<Storage>,
    _plugin: PhantomData<fn() -> P>,
}
impl<P: Plugin> Default for Export<P> {
    fn default() -> Self {
        Self::new()
    }
}
impl<P: Plugin> Export<P> {
    pub const fn new() -> Self {
        Self {
            storage: OnceLock::new(),
            _plugin: PhantomData,
        }
    }
    pub fn entry(&'static self) -> *const abi::Header {
        catch_unwind(AssertUnwindSafe(|| {
            let storage = self.storage.get_or_init(|| {
                let definitions = P::functions();
                assert!(
                    definitions.len() <= 256
                        && definitions.iter().all(|f| f.parameters.len() <= 32)
                );
                let parameters = definitions
                    .iter()
                    .map(|f| f.parameters.iter().map(|ty| *ty as u32).collect::<Vec<_>>())
                    .collect::<Vec<_>>();
                let functions = definitions
                    .iter()
                    .zip(&parameters)
                    .map(|(f, p)| abi::Function {
                        name: bytes(f.name),
                        parameters: p.as_ptr(),
                        parameter_count: p.len(),
                        returns: f.returns as u32,
                        invoke: Some(invoke::<P>),
                    })
                    .collect::<Vec<_>>();
                let descriptor = Box::new(abi::Descriptor {
                    header: abi::Header {
                        abi_version: abi::ABI_VERSION,
                        descriptor_size: size_of::<abi::Descriptor>() as u32,
                    },
                    name: bytes(P::NAME),
                    version: bytes(P::VERSION),
                    functions: functions.as_ptr(),
                    function_count: functions.len(),
                    create: Some(create_default::<P>),
                    destroy: Some(destroy::<P>),
                    create_configured: Some(create::<P>),
                });
                Storage {
                    descriptor,
                    _functions: functions,
                    _parameters: parameters,
                }
            });
            ptr::from_ref(&storage.descriptor.header)
        }))
        .unwrap_or(ptr::null())
    }
}
fn bytes(value: &'static str) -> abi::Slice {
    abi::Slice {
        data: value.as_ptr(),
        len: value.len(),
    }
}

/// The expansion exports the unique ABI symbol. Extension crates must permit
/// this unsafe export attribute; callback bodies need no unsafe operations.
#[macro_export]
macro_rules! export_extension {
    ($plugin:ty) => {
        // SAFETY: this extension exports exactly the SDK's versioned ABI entry.
        #[unsafe(no_mangle)]
        pub extern "C" fn scripta_extension_v2() -> *const $crate::abi::Header {
            static EXPORT: $crate::sdk::Export<$plugin> = $crate::sdk::Export::new();
            EXPORT.entry()
        }
    };
}
