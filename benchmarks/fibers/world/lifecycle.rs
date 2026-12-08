//! Checked, manually driven fibers. No queue, scheduler, timers or I/O driver.
use super::*;
use corosensei::{CoroutineResult, ScopedCoroutineRef};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Status {
    New,
    Suspended,
    Completed,
    Failed,
    Exited(u8),
    Interrupted,
    Cancelled,
    Poisoned,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct LifecycleError {
    pub operation: &'static str,
    pub status: Status,
}

pub(super) enum Event {
    Suspended(Value),
    // Preserve exceptions, fatal errors, exits, diagnostics and traces intact.
    Returned(InvocationResult),
}

// A scoped reference cannot outlive the coroutine or its distinct Runtime.
// Forgetting this wrapper still leaves corosensei's outer scope responsible for
// unwinding. Owned Values are the only messages crossing suspension boundaries.
pub(super) struct Fiber<'scope, 'stack> {
    coroutine:
        ScopedCoroutineRef<'scope, Resume, Value, InvocationResult, &'stack mut DefaultStack>,
    status: Status,
}

pub(super) fn scope<T>(
    runtime: &mut Runtime,
    permit: &Permit,
    callee: Value,
    args: &[Value],
    backing: &mut DefaultStack,
    body: impl FnOnce(Fiber<'_, '_>) -> T,
) -> Result<T, NativeError> {
    scope_using(
        permit,
        backing,
        |yielder, _| run(runtime, permit, callee, args, Some(yielder)),
        body,
    )
}

pub(super) fn scope_using<'a, T>(
    permit: &Permit,
    backing: &'a mut DefaultStack,
    entry: impl FnOnce(&Yielder<Resume, Value>, Resume) -> InvocationResult + 'a,
    body: impl FnOnce(Fiber<'_, '_>) -> T,
) -> Result<T, NativeError> {
    Shared::validate(&permit.shared.state.borrow(), permit.ticket)?;
    if permit.fiber_active.replace(true) {
        return Err(limit("a fiber already owns this permit"));
    }
    struct Lease<'a>(&'a Cell<bool>);
    impl Drop for Lease<'_> {
        fn drop(&mut self) {
            self.0.set(false);
        }
    }
    // This guard belongs to the outer scope, so forgetting Fiber cannot release
    // admission while its suspended stack still exists.
    let _lease = Lease(&permit.fiber_active);
    Ok(
        ScopedCoroutine::with_stack(backing, entry).scope(|coroutine| {
            body(Fiber {
                coroutine,
                status: Status::New,
            })
        }),
    )
}

impl Fiber<'_, '_> {
    pub(super) fn status(&self) -> Status {
        self.status
    }

    fn require(&self, operation: &'static str, expected: Status) -> Result<(), LifecycleError> {
        if self.status == expected {
            Ok(())
        } else {
            Err(LifecycleError {
                operation,
                status: self.status,
            })
        }
    }

    pub(super) fn start(&mut self) -> Result<Event, LifecycleError> {
        self.require("start", Status::New)?;
        Ok(self.advance(Resume::Value(Value::Null)))
    }

    pub(super) fn resume(&mut self, value: Value) -> Result<Event, LifecycleError> {
        self.require("resume", Status::Suspended)?;
        Ok(self.advance(Resume::Value(value)))
    }

    pub(super) fn throw(&mut self, message: &'static str) -> Result<Event, LifecycleError> {
        self.require("throw", Status::Suspended)?;
        Ok(self.advance(Resume::Throw(message)))
    }

    fn advance(&mut self, reply: Resume) -> Event {
        // Exclusive &mut self prevents recursive entry while running. Mark it
        // poisoned before switching so a caught host panic cannot permit reuse.
        // Host panics propagate; they never become catchable script exceptions.
        self.status = Status::Poisoned;
        match self.coroutine.resume(reply) {
            CoroutineResult::Yield(value) => {
                self.status = Status::Suspended;
                Event::Suspended(value)
            }
            CoroutineResult::Return(result) => {
                self.status = match &result {
                    Ok(_) => Status::Completed,
                    Err(error) if error.is_interrupted() => Status::Interrupted,
                    Err(error) => error.exit_code().map_or(Status::Failed, Status::Exited),
                };
                Event::Returned(result)
            }
        }
    }

    pub(super) fn cancel(&mut self) -> Result<(), LifecycleError> {
        if !matches!(self.status, Status::New | Status::Suspended) {
            return Err(LifecycleError {
                operation: "cancel",
                status: self.status,
            });
        }
        self.status = Status::Poisoned;
        self.coroutine.force_unwind();
        self.status = Status::Cancelled;
        Ok(())
    }
}

impl Drop for Fiber<'_, '_> {
    fn drop(&mut self) {
        // Unwind before the caller may release the stack, Runtime or Permit.
        // This runs host RAII; fatal cancellation need not run script finally.
        self.coroutine.force_unwind();
    }
}

#[path = "lifecycle_tests.rs"]
mod tests;
