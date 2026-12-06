//! Configurable Rust extension authored entirely through the SDK.
use scr_extension_ffi::sdk::{
    Context, Error, Function, Input, Output, Plugin, Result, Settings, Type,
};
struct State {
    prefix: String,
    calls: i64,
}
struct Greeting;
impl Plugin for Greeting {
    type State = State;
    const NAME: &'static str = "greeting";
    const VERSION: &'static str = "0.1.0";
    fn create(settings: &Settings<'_>) -> Result<State> {
        let prefix = settings
            .get("prefix")?
            .map(Input::string)
            .transpose()?
            .unwrap_or("Hello");
        if prefix.len() > 32 {
            return Err(Error::Limit);
        }
        Ok(State {
            prefix: prefix.to_owned(),
            calls: 0,
        })
    }
    fn functions() -> &'static [Function<State>] {
        &[
            Function {
                name: "Greeting::hello",
                parameters: &[Type::String],
                returns: Type::String,
                callback: hello,
            },
            Function {
                name: "Greeting::next",
                parameters: &[],
                returns: Type::Int,
                callback: next,
            },
        ]
    }
}
fn hello(state: &mut State, context: &mut Context<'_>, arguments: &[Input<'_>]) -> Result<Output> {
    let [name] = arguments else {
        return Err(Error::Type);
    };
    let name = name.string()?;
    let size = state
        .prefix
        .len()
        .checked_add(name.len())
        .and_then(|size| size.checked_add(3))
        .ok_or(Error::Limit)?;
    context.require_payload(size)?;
    Ok(Output::String(format!("{}, {}!", state.prefix, name)))
}
fn next(state: &mut State, _context: &mut Context<'_>, _arguments: &[Input<'_>]) -> Result<Output> {
    state.calls = state.calls.checked_add(1).ok_or(Error::Limit)?;
    Ok(Output::Int(state.calls))
}
scr_extension_ffi::export_extension!(Greeting);
