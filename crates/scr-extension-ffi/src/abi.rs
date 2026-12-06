//! Experimental ABI. This file is also compiled into the independent test library.
use std::ffi::c_void;

pub const ABI_VERSION: u32 = 2;
pub const OK: u32 = 0;
pub const ERROR: u32 = 1;
pub const LIMIT: u32 = 2;
pub const TYPE_ERROR: u32 = 3;
pub const NULL: u32 = 0;
pub const BOOL: u32 = 1;
pub const INT: u32 = 2;
pub const FLOAT: u32 = 3;
pub const STRING: u32 = 4;
pub const BYTES: u32 = 5;
pub const RESOURCE: u32 = 6;

pub type DestroyResource = unsafe extern "C" fn(*mut c_void) -> u32;

/// A borrowed byte range; null is permitted only when len is zero.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Slice {
    pub data: *const u8,
    pub len: usize,
}

/// Only the field selected by tag is meaningful. Booleans use integer 0 or 1.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Scalar {
    pub tag: u32,
    pub integer: i64,
    pub float: f64,
    pub bytes: Slice,
}

/// Immutable initialization settings borrowed only until create_configured returns.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Setting {
    pub name: Slice,
    pub value: Scalar,
}

/// Borrowed for one synchronous invocation. Extensions must not retain this table,
/// its context, arguments or result pointers, or call the host from another thread.
#[repr(C)]
pub struct Call {
    pub context: *mut c_void,
    pub max_payload_bytes: usize,
    pub checkpoint: unsafe extern "C" fn(*mut c_void) -> u32,
    pub result: unsafe extern "C" fn(*mut c_void, *const Scalar) -> u32,
    pub function_index: usize,
    pub max_resource_bytes: usize,
    /// On success ownership transfers to the host; on failure it remains with the extension.
    pub resource_create: unsafe extern "C" fn(
        *mut c_void,
        *mut c_void,
        Option<DestroyResource>,
        usize,
        *mut i64,
    ) -> u32,
    pub resource_get: unsafe extern "C" fn(*mut c_void, i64, *mut *mut c_void) -> u32,
    pub resource_close: unsafe extern "C" fn(*mut c_void, i64) -> u32,
}

pub type Invoke = unsafe extern "C" fn(*mut c_void, *const Call, *const Scalar, usize) -> u32;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Function {
    pub name: Slice,
    pub parameters: *const u32,
    pub parameter_count: usize,
    pub returns: u32,
    pub invoke: Option<Invoke>,
}

/// The header must be readable even for an incompatible ABI. The remainder may
/// only be read after abi_version and descriptor_size have been checked.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Header {
    pub abi_version: u32,
    pub descriptor_size: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Descriptor {
    pub header: Header,
    pub name: Slice,
    pub version: Slice,
    pub functions: *const Function,
    pub function_count: usize,
    /// On failure, a non-null state is still passed to destroy exactly once.
    pub create: Option<unsafe extern "C" fn(*mut *mut c_void) -> u32>,
    pub destroy: Option<unsafe extern "C" fn(*mut c_void)>,
    /// Appending this slot changes descriptor_size, rejecting older prototypes.
    pub create_configured:
        Option<unsafe extern "C" fn(*const Setting, usize, *mut *mut c_void) -> u32>,
}

pub type Entry = unsafe extern "C" fn() -> *const Header;
