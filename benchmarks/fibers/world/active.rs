//! An active native caller parks its world while borrowing scoped child stacks.
use super::super::super::PreparedPeer;
use super::*;
use crate::InvocationContext;

struct BorrowedPolicy<'a>(&'a mut dyn ScriptOutput);
impl Write for BorrowedPolicy<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}
impl ScriptOutput for BorrowedPolicy<'_> {
    fn check(&self) -> NativeResult<()> {
        self.0.check()
    }
    fn generated_bytes(&self) -> Option<usize> {
        self.0.generated_bytes()
    }
    fn remaining_bytes(&self) -> Option<usize> {
        self.0.remaining_bytes()
    }
}
impl Policy for BorrowedPolicy<'_> {
    fn finish(&self) -> NativeResult<()> {
        self.0.check()
    }
}

pub(in super::super) struct Active<'scope, 'host> {
    caller: &'host mut Runtime,
    root: &'host Permit,
    bridge: &'scope Bridge<'host>,
    span: crate::Span,
}

pub(in super::super) struct Child<'scope, 'host, 'peer> {
    peer: &'peer mut PreparedPeer,
    permit: Permit,
    bridge: &'scope Bridge<'host>,
    span: crate::Span,
}

pub(in super::super) fn scope<T>(
    context: &mut InvocationContext<'_>,
    root: &Permit,
    body: impl FnOnce(&mut Active<'_, '_>) -> T,
) -> Result<T, InvocationError> {
    let validate = || -> NativeResult<()> {
        Shared::validate(&root.shared.state.borrow(), root.ticket)?;
        if root.ticket.index != 0
            || !root.shared.fast_root.get()
            || root.shared.admitted_count.get() != 1
            || root.fiber_active.get()
            || root.shared.active_adapter.get().is_some()
            || !Rc::ptr_eq(&root.shared.identity, &context.runtime.native_identity())
            || !context.runtime.execution.active_modules.is_empty()
        {
            return Err(limit(
                "active parent requires its exclusive owning world outside module initialization",
            ));
        }
        context.output.check()
    };
    validate().map_err(|error| context.error(error))?;
    root.shared
        .detach(context.runtime, root.ticket, true)
        .map_err(|error| context.error(error))?;
    root.fiber_active.set(true);
    let mut output = BorrowedPolicy(context.output);
    let bridge = Bridge {
        writer: RefCell::new(&mut output),
    };
    let mut active = Active {
        caller: context.runtime,
        root,
        bridge: &bridge,
        span: context.span,
    };
    Ok(body(&mut active))
}

impl<'scope, 'host> Active<'scope, 'host> {
    pub(in super::super) fn child<'peer>(
        &self,
        peer: &'peer mut PreparedPeer,
    ) -> NativeResult<Child<'scope, 'host, 'peer>> {
        if peer.poisoned {
            return Err(limit("poisoned child runtime"));
        }
        let permit = self.root.shared.admit()?;
        // Copy diagnostic ancestry, not lexical grants. Each child has its own
        // mutable frame vector; the paused caller's vector is never borrowed.
        peer.runtime.execution.stack.clear();
        peer.runtime
            .execution
            .stack
            .extend(self.caller.execution.stack.iter().map(|frame| {
                use crate::error::{ActiveFrame, FrameName};
                let name = match &frame.name {
                    FrameName::Shared(name) => FrameName::Shared(name.clone()),
                    FrameName::User(declaration) => FrameName::User(declaration.clone()),
                    FrameName::Owned(name) => FrameName::Owned(name.clone()),
                };
                ActiveFrame {
                    name,
                    span: frame.span,
                    source: frame.source.clone(),
                }
            }));
        peer.runtime
            .execution
            .source
            .clone_from(&self.caller.execution.source);
        peer.runtime.execution.class_resolution_depth =
            self.caller.execution.class_resolution_depth;
        Ok(Child {
            peer,
            permit,
            bridge: self.bridge,
            span: self.span,
        })
    }
}

impl Child<'_, '_, '_> {
    pub(in super::super) fn run<T>(
        &mut self,
        callable: Value,
        arguments: &[Value],
        backing: &mut DefaultStack,
        body: impl FnOnce(lifecycle::Fiber<'_, '_>) -> T,
    ) -> NativeResult<T> {
        self.peer.poisoned = true;
        let result = lifecycle::scope_using(
            &self.permit,
            backing,
            |yielder, _| {
                let mut output = AdoptedOutput {
                    bridge: self.bridge,
                    shared: &self.permit.shared,
                    ticket: self.permit.ticket,
                    yielder,
                };
                run_with_output(
                    &mut self.peer.runtime,
                    &self.permit,
                    callable,
                    arguments,
                    Some(yielder),
                    &mut output,
                    Some(self.span),
                )
            },
            body,
        );
        // A normal interpreter error/exit has unwound its frames. A Rust panic
        // bypasses this point; its outer lease discards the prepared Runtime.
        self.peer.poisoned = false;
        result
    }
}

impl Drop for Active<'_, '_> {
    fn drop(&mut self) {
        self.root
            .shared
            .attach(self.caller, self.root.ticket)
            .expect("scoped children return the world before their active parent");
        self.root.shared.fast_root.set(true);
        self.root.fiber_active.set(false);
    }
}

pub(in super::super) struct PreparedFiber {
    pub peer: PreparedPeer,
    pub stack: DefaultStack,
}
impl PreparedFiber {
    pub(in super::super) fn new() -> Box<Self> {
        Box::new(Self {
            peer: PreparedPeer::new(),
            stack: stack(),
        })
    }
}
pub(in super::super) struct Lease<'a> {
    slot: &'a Cell<Option<Box<PreparedFiber>>>,
    pub prepared: Option<Box<PreparedFiber>>,
}
impl<'a> Lease<'a> {
    pub(in super::super) fn checkout(
        slot: &'a Cell<Option<Box<PreparedFiber>>>,
    ) -> NativeResult<Self> {
        let prepared = slot.take().ok_or_else(|| limit("prepared fiber is busy"))?;
        Ok(Self {
            slot,
            prepared: Some(prepared),
        })
    }
}
impl Drop for Lease<'_> {
    fn drop(&mut self) {
        self.slot.set(
            self.prepared
                .take()
                .filter(|prepared| !prepared.peer.poisoned),
        );
    }
}

#[path = "active_tests.rs"]
mod tests;
