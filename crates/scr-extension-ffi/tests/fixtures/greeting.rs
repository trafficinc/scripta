//! Independently compiled Rust cdylib; no dependency on scr-runtime or its layout.
#![deny(unsafe_op_in_unsafe_fn)]
#[allow(dead_code)]
#[path = "../../src/abi.rs"]
mod abi;

use abi::{Scalar, Slice};
use std::{
    ffi::c_void,
    ptr,
    sync::atomic::{AtomicUsize, Ordering},
};

static LIVE: AtomicUsize = AtomicUsize::new(0);
static STARTED: AtomicUsize = AtomicUsize::new(0);

// SAFETY: unique diagnostic exports with stable signatures, no borrowed pointers.
#[unsafe(no_mangle)]
pub extern "C" fn greeting_live_instances() -> usize {
    LIVE.load(Ordering::SeqCst)
}
// SAFETY: unique diagnostic export with a stable signature, no borrowed pointers.
#[unsafe(no_mangle)]
pub extern "C" fn greeting_started() -> usize {
    STARTED.load(Ordering::SeqCst)
}

const fn bytes(value: &'static [u8]) -> Slice {
    Slice {
        data: value.as_ptr(),
        len: value.len(),
    }
}
fn integer(value: i64) -> Scalar {
    Scalar {
        tag: abi::INT,
        integer: value,
        float: 0.0,
        bytes: bytes(b""),
    }
}

unsafe extern "C" fn create(out: *mut *mut c_void) -> u32 {
    // SAFETY: the host supplies one writable state slot; ownership transfers to it.
    unsafe { *out = Box::into_raw(Box::new(0_i64)).cast() };
    LIVE.fetch_add(1, Ordering::SeqCst);
    if cfg!(create_error) {
        abi::ERROR
    } else {
        abi::OK
    }
}
unsafe extern "C" fn destroy(state: *mut c_void) {
    if !state.is_null() {
        // SAFETY: this pointer came from create and destroy is called exactly once.
        drop(unsafe { Box::from_raw(state.cast::<i64>()) });
        LIVE.fetch_sub(1, Ordering::SeqCst);
    }
}
unsafe extern "C" fn hello(
    _state: *mut c_void,
    call: *const abi::Call,
    args: *const Scalar,
    count: usize,
) -> u32 {
    // SAFETY: invocation borrows the call and declared argument array until return.
    let call = unsafe { &*call };
    if count != 1 {
        return abi::ERROR;
    }
    // SAFETY: the declared string argument is initialized and readable.
    let name = unsafe { *args };
    if name.bytes.len == 0 || name.bytes.len.saturating_add(8) > call.max_payload_bytes {
        return abi::ERROR;
    }
    // SAFETY: the host owns this borrowed string for the entire call.
    let name = unsafe { std::slice::from_raw_parts(name.bytes.data, name.bytes.len) };
    // Contain Rust panics within the library; none may cross an extern C boundary.
    std::panic::catch_unwind(|| {
        // SAFETY: use the synchronous host context without retaining it.
        if unsafe { (call.checkpoint)(call.context) } != abi::OK {
            return abi::ERROR;
        }
        let mut output = Vec::with_capacity(name.len() + 8);
        output.extend_from_slice(b"Hello, ");
        output.extend_from_slice(name);
        output.push(b'!');
        let value = Scalar {
            tag: abi::STRING,
            integer: 0,
            float: 0.0,
            bytes: Slice {
                data: output.as_ptr(),
                len: output.len(),
            },
        };
        // SAFETY: output and value remain readable until result returns.
        unsafe { (call.result)(call.context, &value) }
    })
    .unwrap_or(abi::ERROR)
}
unsafe extern "C" fn next(
    state: *mut c_void,
    call: *const abi::Call,
    _args: *const Scalar,
    _count: usize,
) -> u32 {
    // SAFETY: state is runtime-local and calls are synchronous, without reentry.
    let counter = unsafe { &mut *state.cast::<i64>() };
    let Some(next) = counter.checked_add(1) else {
        return abi::ERROR;
    };
    *counter = next;
    // SAFETY: the host's call is valid and the scalar lives through the callback.
    unsafe { ((*call).result)((*call).context, &integer(*counter)) }
}
unsafe extern "C" fn live(
    _state: *mut c_void,
    call: *const abi::Call,
    _args: *const Scalar,
    _count: usize,
) -> u32 {
    // SAFETY: the host's call is valid and the scalar lives through the callback.
    unsafe {
        ((*call).result)(
            (*call).context,
            &integer(LIVE.load(Ordering::SeqCst) as i64),
        )
    }
}
unsafe extern "C" fn echo(
    _state: *mut c_void,
    call: *const abi::Call,
    args: *const Scalar,
    _count: usize,
) -> u32 {
    // SAFETY: the declared bytes argument remains alive while the host copies it.
    unsafe { ((*call).result)((*call).context, args) }
}
unsafe extern "C" fn spin(
    _state: *mut c_void,
    call: *const abi::Call,
    _args: *const Scalar,
    _count: usize,
) -> u32 {
    STARTED.store(1, Ordering::SeqCst);
    // SAFETY: the call table/context remain host-owned throughout this invocation.
    let call = unsafe { &*call };
    loop {
        // SAFETY: synchronous checkpoint with the original context.
        if unsafe { (call.checkpoint)(call.context) } != abi::OK {
            return abi::ERROR;
        }
        std::thread::yield_now();
    }
}
unsafe extern "C" fn bad(
    _state: *mut c_void,
    call: *const abi::Call,
    args: *const Scalar,
    _count: usize,
) -> u32 {
    // SAFETY: the declared integer argument is readable; call is host-borrowed.
    let mode = unsafe { (*args).integer };
    let call = unsafe { &*call };
    let mut value = integer(1);
    match mode {
        0 => return abi::ERROR,
        1 => return abi::OK, // Missing result.
        2 => value.tag = 999,
        3 => {
            value.tag = abi::FLOAT;
            value.float = f64::NAN;
        }
        4 => {
            value.tag = abi::STRING;
            value.bytes = bytes(&[255]);
        }
        5 => {
            value.tag = abi::BOOL;
            value.integer = 2;
        }
        6 => {
            value.tag = abi::BYTES;
            value.bytes = bytes(b"1234567890");
        }
        7 => {
            value.tag = abi::BYTES;
            value.bytes = Slice {
                data: ptr::null(),
                len: 1,
            };
        }
        _ => {}
    }
    // SAFETY: malformed tags/values are intentional; pointers still obey the ABI.
    let status = unsafe { (call.result)(call.context, &value) };
    if mode == 8 {
        // SAFETY: test a second result; the host must reject it and retain error.
        unsafe { (call.result)(call.context, &value) };
    }
    if mode == 9 {
        abi::ERROR
    } else if mode == 8 {
        abi::OK
    } else {
        status
    }
}

const STRING: [u32; 1] = [abi::STRING];
const INT: [u32; 1] = [abi::INT];
const BYTES: [u32; 1] = [abi::BYTES];
const fn function(
    name: &'static [u8],
    params: &'static [u32],
    returns: u32,
    invoke: abi::Invoke,
) -> abi::Function {
    abi::Function {
        name: bytes(name),
        parameters: params.as_ptr(),
        parameter_count: params.len(),
        returns,
        invoke: Some(invoke),
    }
}

// Immutable raw-pointer metadata. static mut avoids a spurious Sync requirement;
// neither library nor host ever mutates these records or creates mutable borrows.
static mut FUNCTIONS: [abi::Function; 7] = [
    function(b"Greeting::hello", &STRING, abi::STRING, hello),
    function(b"Greeting::next", &[], abi::INT, next),
    function(b"Greeting::live", &[], abi::INT, live),
    function(b"Greeting::roundtrip", &BYTES, abi::BYTES, echo),
    function(b"Greeting::bad", &INT, abi::INT, bad),
    function(b"Greeting::blob", &INT, abi::BYTES, bad),
    function(b"Greeting::spin", &[], abi::NULL, spin),
];
static mut DESCRIPTOR: abi::Descriptor = abi::Descriptor {
    header: abi::Header {
        abi_version: if cfg!(bad_abi) { 99 } else { abi::ABI_VERSION },
        descriptor_size: if cfg!(bad_size) {
            1
        } else {
            std::mem::size_of::<abi::Descriptor>() as u32
        },
    },
    name: bytes(b"greeting"),
    version: bytes(b"0.1.0"),
    functions: ptr::addr_of!(FUNCTIONS).cast(),
    function_count: if cfg!(bad_count) { 257 } else { 7 },
    create: Some(create),
    destroy: Some(destroy),
    create_configured: None,
};

// SAFETY: this unique exported name and signature implement the documented ABI.
#[cfg_attr(not(missing_symbol), unsafe(no_mangle))]
pub extern "C" fn scripta_extension_v2() -> *const abi::Header {
    if cfg!(null_entry) {
        ptr::null()
    } else {
        ptr::addr_of!(DESCRIPTOR).cast()
    }
}
