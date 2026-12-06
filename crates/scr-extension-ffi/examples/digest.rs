//! Incremental SHA-256 with execution-scoped opaque resources, using the Rust SDK.
use scr_extension_ffi::sdk::{
    Context, Error, Function, Input, Output, Plugin, Result, Settings, Type,
};
use sha2::{Digest, Sha256};
use std::{cell::Cell, rc::Rc};

struct State {
    active: Rc<Cell<i64>>,
}
struct Hasher {
    hash: Sha256,
    active: Rc<Cell<i64>>,
}
impl Drop for Hasher {
    fn drop(&mut self) {
        self.active.set(self.active.get() - 1);
    }
}
struct DigestPlugin;
impl Plugin for DigestPlugin {
    type State = State;
    const NAME: &'static str = "digest";
    const VERSION: &'static str = "0.1.0";
    fn create(_settings: &Settings<'_>) -> Result<State> {
        Ok(State {
            active: Rc::new(Cell::new(0)),
        })
    }
    fn functions() -> &'static [Function<State>] {
        &[
            Function {
                name: "Digest::create",
                parameters: &[],
                returns: Type::Resource,
                callback: create,
            },
            Function {
                name: "Digest::update",
                parameters: &[Type::Resource, Type::Bytes],
                returns: Type::Null,
                callback: update,
            },
            Function {
                name: "Digest::finish",
                parameters: &[Type::Resource],
                returns: Type::String,
                callback: finish,
            },
            Function {
                name: "Digest::close",
                parameters: &[Type::Resource],
                returns: Type::Null,
                callback: close,
            },
            Function {
                name: "Digest::active",
                parameters: &[],
                returns: Type::Int,
                callback: active,
            },
        ]
    }
}
fn create(
    state: &mut State,
    context: &mut Context<'_>,
    _arguments: &[Input<'_>],
) -> Result<Output> {
    let next = state.active.get().checked_add(1).ok_or(Error::Limit)?;
    state.active.set(next);
    let resource = Hasher {
        hash: Sha256::new(),
        active: state.active.clone(),
    };
    // SDK admission charges the concrete state and drops it if host admission fails.
    Ok(Output::Resource(context.resource(resource, 0)?))
}
fn update(
    _state: &mut State,
    context: &mut Context<'_>,
    arguments: &[Input<'_>],
) -> Result<Output> {
    let [handle, data] = arguments else {
        return Err(Error::Type);
    };
    let handle = handle.resource()?;
    let mut hash = context.with_resource::<Hasher, _>(handle, |value| value.hash.clone())?;
    // Stage the fixed-size state so a checkpoint failure never commits a partial update.
    for chunk in data.bytes()?.chunks(4096) {
        context.checkpoint()?;
        hash.update(chunk);
    }
    context.checkpoint()?;
    context.with_resource::<Hasher, _>(handle, |value| value.hash = hash)?;
    Ok(Output::Null)
}
fn finish(
    _state: &mut State,
    context: &mut Context<'_>,
    arguments: &[Input<'_>],
) -> Result<Output> {
    let [handle] = arguments else {
        return Err(Error::Type);
    };
    // Validate output admission before consuming/closing a resource.
    context.require_payload(64)?;
    let handle = handle.resource()?;
    let result = context.with_resource::<Hasher, _>(handle, |value| {
        format!("{:x}", value.hash.clone().finalize())
    })?;
    context.close(handle)?;
    Ok(Output::String(result))
}
fn close(_state: &mut State, context: &mut Context<'_>, arguments: &[Input<'_>]) -> Result<Output> {
    let [handle] = arguments else {
        return Err(Error::Type);
    };
    context.close(handle.resource()?)?;
    Ok(Output::Null)
}
fn active(
    state: &mut State,
    _context: &mut Context<'_>,
    _arguments: &[Input<'_>],
) -> Result<Output> {
    Ok(Output::Int(state.active.get()))
}
scr_extension_ffi::export_extension!(DigestPlugin);
