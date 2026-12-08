//! Borrow an existing host execution's output policy without resetting budgets.
//! Entry is host-only and idle; active-script nesting remains unsupported.
use super::*;
use crate::{NativeResult, ScriptOutput, output::ExecutionOutput};
use std::io::Write;

pub(super) trait Policy: ScriptOutput {
    fn finish(&self) -> NativeResult<()>;
}

impl<W: Write> Policy for ExecutionOutput<'_, W> {
    fn finish(&self) -> NativeResult<()> {
        ExecutionOutput::finish(self)
    }
}

struct Bridge<'host> {
    writer: RefCell<&'host mut dyn Policy>,
}

pub(super) struct Scope<'scope, 'host> {
    owner: &'host mut Runtime,
    root: Permit,
    output: &'scope Bridge<'host>,
}

pub(super) struct Peer<'scope, 'host> {
    runtime: Runtime,
    permit: Permit,
    output: &'scope Bridge<'host>,
}

pub(super) fn scope<T>(
    owner: &mut Runtime,
    root: Permit,
    output: &mut dyn Policy,
    body: impl FnOnce(&mut Scope<'_, '_>) -> T,
) -> NativeResult<T> {
    Shared::validate(&root.shared.state.borrow(), root.ticket)?;
    if root.ticket.index != 0
        || root.shared.admitted_count.get() != 1
        || !root.shared.fast_root.get()
        || root.fiber_active.get()
        || !Rc::ptr_eq(&root.shared.identity, &owner.native_identity())
        || !owner.execution.stack.is_empty()
        || !owner.execution.active_modules.is_empty()
        || owner.execution.member_access.is_some()
        || owner.execution.readonly_initialization.is_some()
        || owner.environments.cursor.current != 0
        || owner.environments.cursor.active != [0]
        || !owner.environments.cursor.temporary_roots.is_empty()
    {
        return Err(limit("parent scope requires its idle owning runtime"));
    }
    output.finish()?;
    let bridge = Bridge {
        writer: RefCell::new(output),
    };
    let mut scope = Scope {
        owner,
        root,
        output: &bridge,
    };
    Ok(body(&mut scope))
}

impl<'scope, 'host> Scope<'scope, 'host> {
    pub(super) fn peer(&mut self) -> NativeResult<Peer<'scope, 'host>> {
        // Admission precedes allocating a Runtime or a coroutine stack.
        let permit = self.root.shared.admit()?;
        if self.root.shared.fast_root.get() {
            // The owner is idle while the controller holds &mut Scope. Release
            // its world so a peer can be the first fiber entered, or can run
            // after a solitary root has completed. No scheduler is involved.
            self.root
                .shared
                .detach(self.owner, self.root.ticket, false)?;
        }
        Ok(Peer {
            runtime: Runtime::new(),
            permit,
            output: self.output,
        })
    }

    pub(super) fn root<T>(
        &mut self,
        callee: Value,
        args: &[Value],
        backing: &mut DefaultStack,
        body: impl FnOnce(lifecycle::Fiber<'_, '_>) -> T,
    ) -> NativeResult<T> {
        fiber(
            self.owner,
            &self.root,
            self.output,
            callee,
            args,
            backing,
            body,
        )
    }
}

impl Peer<'_, '_> {
    pub(super) fn run<T>(
        &mut self,
        callee: Value,
        args: &[Value],
        backing: &mut DefaultStack,
        body: impl FnOnce(lifecycle::Fiber<'_, '_>) -> T,
    ) -> NativeResult<T> {
        fiber(
            &mut self.runtime,
            &self.permit,
            self.output,
            callee,
            args,
            backing,
            body,
        )
    }
}

impl Drop for Scope<'_, '_> {
    fn drop(&mut self) {
        // Peer borrows cannot escape Bridge's local lifetime. Scoped coroutines
        // unwind even when their Fiber wrapper was forgotten. Restoration runs
        // on normal return and host unwind, before output or owner is unborrowed.
        self.root.shared.restore(self.owner);
    }
}

fn fiber<T>(
    runtime: &mut Runtime,
    permit: &Permit,
    bridge: &Bridge<'_>,
    callee: Value,
    args: &[Value],
    backing: &mut DefaultStack,
    body: impl FnOnce(lifecycle::Fiber<'_, '_>) -> T,
) -> NativeResult<T> {
    lifecycle::scope_using(
        permit,
        backing,
        |yielder, _| {
            let mut output = AdoptedOutput {
                bridge,
                shared: &permit.shared,
                ticket: permit.ticket,
                yielder,
            };
            run_with_output(
                runtime,
                permit,
                callee,
                args,
                Some(yielder),
                &mut output,
                None,
            )
        },
        body,
    )
}

struct AdoptedOutput<'scope, 'host> {
    bridge: &'scope Bridge<'host>,
    shared: &'scope Shared,
    ticket: Ticket,
    yielder: &'scope Yielder<Resume, Value>,
}

impl AdoptedOutput<'_, '_> {
    fn finish(&self) -> NativeResult<()> {
        self.bridge.writer.borrow().finish()
    }
}

impl ScriptOutput for AdoptedOutput<'_, '_> {
    fn check(&self) -> NativeResult<()> {
        self.finish()
    }
    fn generated_bytes(&self) -> Option<usize> {
        self.bridge.writer.borrow().generated_bytes()
    }
    fn remaining_bytes(&self) -> Option<usize> {
        self.bridge.writer.borrow().remaining_bytes()
    }
}

impl Write for AdoptedOutput<'_, '_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.bridge.writer.borrow_mut().write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.finish().map_err(io::Error::other)?;
        if let Some(pending) = self.shared.pending.take() {
            assert_eq!(pending.ticket, self.ticket);
            // The writer borrow ended before switching. A peer can use the same
            // parent policy while this stack is parked, including after failure.
            let reply = self.yielder.suspend(pending.value);
            *self.shared.replies[self.ticket.index].borrow_mut() = Some(reply);
            Ok(())
        } else {
            self.bridge.writer.borrow_mut().flush()
        }
    }
}

#[path = "active.rs"]
pub(super) mod active;
#[path = "loan.rs"]
pub(super) mod loan;
#[path = "parent_tests.rs"]
mod tests;
