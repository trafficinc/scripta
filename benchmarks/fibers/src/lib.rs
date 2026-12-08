//! Gate-one experiment: a private Runtime per stack, no production fiber API.
//!
//! The output flush bridge permits a borrowed Yielder to suspend a 'static native
//! callback without unsafe code or thread-local lifetime tricks. It is deliberately
//! a benchmark adapter, not a proposed output or native ABI contract.
use corosensei::{Coroutine, CoroutineResult, Yielder, stack::DefaultStack};
use scr_ast::Program;
use scr_runtime::{
    ExecutionOutcome, NativeError, NativeFunction, NativeSignature, NativeType, Runtime,
    RuntimeError, RuntimeOptions, Value,
};
use std::{cell::RefCell, io, rc::Rc};

pub const SCRIPT_STACK_BYTES: usize = 1024 * 1024;

mod pool;
pub use pool::{PoolStats, PooledFiber, StackPool};

#[derive(Debug)]
pub enum Resume {
    Value(Value),
    Throw { kind: String, message: String },
}

#[derive(Debug)]
pub struct Completion {
    pub outcome: Result<ExecutionOutcome, RuntimeError>,
    pub answer: Option<Value>,
    pub output: Vec<u8>,
}

#[derive(Default)]
struct Bridge {
    pending: Option<Value>,
    reply: Option<Resume>,
}

enum Mode<'a> {
    Direct,
    Fiber(&'a Yielder<Resume, Value>),
}

struct Output<'a> {
    mode: Mode<'a>,
    bridge: Rc<RefCell<Bridge>>,
    bytes: Vec<u8>,
}

impl io::Write for Output<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let pending = self.bridge.borrow_mut().pending.take();
        if let Some(value) = pending {
            // No RefCell borrow spans suspension. Each fiber owns its Runtime,
            // so the suspended mutable Runtime borrow is never reused by a peer.
            let reply = match self.mode {
                Mode::Direct => Resume::Value(value),
                Mode::Fiber(yielder) => yielder.suspend(value),
            };
            self.bridge.borrow_mut().reply = Some(reply);
        }
        Ok(())
    }
}

fn run(program: &Program, options: RuntimeOptions, mode: Mode<'_>) -> Completion {
    let mut runtime = Runtime::with_options(options);
    let bridge = Rc::new(RefCell::new(Bridge::default()));
    let callback_bridge = bridge.clone();
    runtime
        .register(
            "Probe::suspend",
            NativeFunction::new(
                NativeSignature::new(vec![NativeType::Any], NativeType::Any),
                move |context, args| {
                    callback_bridge.borrow_mut().pending = Some(args[0].clone());
                    context.output.flush()?;
                    context.check_cancelled()?;
                    match callback_bridge.borrow_mut().reply.take() {
                        Some(Resume::Value(value)) => Ok(value),
                        Some(Resume::Throw { kind, message }) => {
                            Err(NativeError::new(kind, message))
                        }
                        None => Err(NativeError::new("ProbeError", "missing resume value")),
                    }
                },
            ),
        )
        .unwrap();
    let mut output = Output {
        mode,
        bridge,
        bytes: Vec::new(),
    };
    let outcome = runtime.execute_outcome(program, &mut output);
    Completion {
        outcome,
        answer: runtime.get_global("answer").cloned(),
        output: output.bytes,
    }
}

pub fn parse(source: &str) -> Program {
    scr_parser::parse(&scr_lexer::lex(source).expect("valid probe tokens"))
        .expect("valid probe syntax")
}

pub fn direct(program: &Program, options: RuntimeOptions) -> Completion {
    run(program, options, Mode::Direct)
}

pub type ScriptFiber = Coroutine<Resume, Value, Completion>;

pub fn fiber(program: Rc<Program>, options: RuntimeOptions) -> io::Result<ScriptFiber> {
    let stack = DefaultStack::new(SCRIPT_STACK_BYTES)?;
    Ok(fiber_on_stack(stack, program, options))
}

fn fiber_on_stack(
    stack: DefaultStack,
    program: Rc<Program>,
    options: RuntimeOptions,
) -> ScriptFiber {
    Coroutine::with_stack(stack, move |yielder, _initial| {
        run(&program, options, Mode::Fiber(yielder))
    })
}

pub fn drive(fiber: &mut ScriptFiber) -> Completion {
    let mut input = Resume::Value(Value::Null);
    loop {
        match fiber.resume(input) {
            CoroutineResult::Yield(value) => input = Resume::Value(value),
            CoroutineResult::Return(completion) => return completion,
        }
    }
}

#[cfg(test)]
mod pool_tests;
#[cfg(test)]
mod tests;
