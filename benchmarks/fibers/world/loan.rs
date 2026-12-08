//! Scoped reborrow of a paused native caller. Transfer only on suspension.
use super::*;
use crate::{InvocationContext, SourceFile, objects::ScriptClass};
use std::{rc::Weak, sync::Arc};

pub(in super::super) fn run<T>(
    context: &mut InvocationContext<'_>,
    root: &Permit,
    backing: &mut DefaultStack,
    callee: Value,
    args: &[Value],
    body: impl FnOnce(lifecycle::Fiber<'_, '_>) -> T,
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
                "loan requires its exclusive active parent outside module initialization",
            ));
        }
        context.output.check()
    };
    validate().map_err(|error| context.error(error))?;
    // Count both caller and child against admission even though they share one
    // Runtime address under a scoped reborrow. Failure precedes coroutine setup.
    let _child = root.shared.admit().map_err(|error| context.error(error))?;
    let span = context.span;
    let result = {
        let restore = Restore {
            runtime: context.runtime,
            root,
        };
        let target: RefCell<&mut dyn ScriptOutput> = RefCell::new(&mut *context.output);
        let result = lifecycle::scope_using(
            root,
            backing,
            |yielder, _| {
                let mut frame = Frame::<true>::new(restore.runtime, root);
                let mut output = Output {
                    target: &target,
                    shared: &root.shared,
                    ticket: root.ticket,
                    yielder,
                };
                root.shared.active_adapter.set(Some(root.ticket));
                let result = InvocationContext {
                    runtime: frame.runtime,
                    output: &mut output,
                    span,
                }
                .invoke(callee, args);
                // Ordinary reentrant invocation defers global collection to the parent;
                // do the same here. Retain the child-completion output failure check.
                let result = if result.is_ok() {
                    output
                        .check()
                        .map_err(|error| InvocationError {
                            signal: frame.runtime.native_error(error, span),
                        })
                        .and(result)
                } else {
                    result
                };
                frame.completed = true;
                result
            },
            body,
        );
        // The coroutine scope has unwound before the parent Runtime is accessible.
        // A parked sibling may have required a final transfer back to its mailbox.
        drop(restore);
        result
    };
    result.map_err(|error| context.error(error))
}

struct Restore<'a> {
    runtime: &'a mut Runtime,
    root: &'a Permit,
}
impl Drop for Restore<'_> {
    fn drop(&mut self) {
        if self.root.shared.state.borrow().running.is_none() {
            self.root
                .shared
                .attach(self.runtime, self.root.ticket)
                .expect("all scoped siblings return the world before the caller");
        }
        assert_eq!(
            self.root.shared.state.borrow().running.unwrap().ticket,
            self.root.ticket
        );
        self.root.shared.fast_root.set(true);
        self.root.shared.active_adapter.set(None);
    }
}

// Coroutine scopes return control to a controller that may run a parked peer.
// Proven inline calls return directly to the caller that still owns this Runtime.
pub(in super::super) struct Frame<'a, const TO_CONTROLLER: bool> {
    pub(in super::super) runtime: &'a mut Runtime,
    root: &'a Permit,
    current: usize,
    active: usize,
    temporary: usize,
    frames: usize,
    member: Option<Weak<ScriptClass>>,
    readonly: Option<Weak<dyn crate::NativeObject>>,
    source: Option<Arc<SourceFile>>,
    depth: usize,
    pub(in super::super) completed: bool,
}
impl<'a, const TO_CONTROLLER: bool> Frame<'a, TO_CONTROLLER> {
    pub(in super::super) fn new(runtime: &'a mut Runtime, root: &'a Permit) -> Self {
        let running = root.shared.state.borrow().running.unwrap();
        Self {
            current: std::mem::replace(&mut runtime.environments.cursor.current, 0),
            active: runtime.environments.cursor.active.len() - running.active_prefix,
            temporary: runtime.environments.cursor.temporary_roots.len() - running.temporary_prefix,
            frames: runtime.execution.stack.len(),
            member: runtime.execution.member_access.take(),
            readonly: runtime.execution.readonly_initialization.take(),
            source: runtime.execution.source.clone(),
            depth: runtime.execution.class_resolution_depth,
            runtime,
            root,
            completed: false,
        }
    }
}
impl<const TO_CONTROLLER: bool> Drop for Frame<'_, TO_CONTROLLER> {
    fn drop(&mut self) {
        let running = self.root.shared.state.borrow().running.unwrap();
        assert_eq!(running.ticket, self.root.ticket);
        self.runtime.environments.cursor.current = self.current;
        self.runtime
            .environments
            .cursor
            .active
            .truncate(running.active_prefix + self.active);
        self.runtime
            .environments
            .cursor
            .temporary_roots
            .truncate(running.temporary_prefix + self.temporary);
        self.runtime.execution.stack.truncate(self.frames);
        self.runtime.execution.member_access = self.member.take();
        self.runtime.execution.readonly_initialization = self.readonly.take();
        self.runtime.execution.source = self.source.take();
        self.runtime.execution.class_resolution_depth = self.depth;
        self.root.shared.active_adapter.set(None);
        if !self.completed {
            // Active optimized frames own their storage on their Rust stacks;
            // Runtime fields contain only spare caches. Discard child scratch
            // after force-unwind, while retaining the caller's original frames.
            self.runtime.execution.argument_buffers.clear();
            self.runtime.execution.prepared_stack = None;
            self.runtime.execution.compact_stack = None;
            self.runtime.execution.active_modules.clear();
            self.runtime.collect_garbage();
        }
        if TO_CONTROLLER {
            let parked = self
                .root
                .shared
                .state
                .borrow()
                .entries
                .iter()
                .enumerate()
                .any(|(index, entry)| index != self.root.ticket.index && entry.cursor.is_some());
            if parked {
                // A completed root must let the controller resume its parked peers.
                // Retain only the paused caller's roots in its registry entry.
                self.root
                    .shared
                    .detach(self.runtime, self.root.ticket, true)
                    .expect("restoring parent roots cannot exceed the admitted root bound");
                return;
            }
        }
        self.root.shared.fast_root.set(true);
    }
}

struct Output<'a, 'host> {
    target: &'a RefCell<&'host mut dyn ScriptOutput>,
    shared: &'a Shared,
    ticket: Ticket,
    yielder: &'a Yielder<Resume, Value>,
}
impl ScriptOutput for Output<'_, '_> {
    fn check(&self) -> NativeResult<()> {
        self.target.borrow().check()
    }
    fn generated_bytes(&self) -> Option<usize> {
        self.target.borrow().generated_bytes()
    }
    fn remaining_bytes(&self) -> Option<usize> {
        self.target.borrow().remaining_bytes()
    }
}
impl Write for Output<'_, '_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.target.borrow_mut().write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.check().map_err(io::Error::other)?;
        if let Some(pending) = self.shared.pending.take() {
            assert_eq!(pending.ticket, self.ticket);
            let reply = self.yielder.suspend(pending.value);
            *self.shared.replies[self.ticket.index].borrow_mut() = Some(reply);
            Ok(())
        } else {
            self.target.borrow_mut().flush()
        }
    }
}

#[path = "loan_tests.rs"]
mod tests;
