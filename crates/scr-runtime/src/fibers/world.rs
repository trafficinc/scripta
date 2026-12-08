//! Serialized shared-world ownership for experimental fibers.
use crate::environment::ScopeCursor;
use crate::{InvocationError, InvocationResult, NativeError, NativeFunction, Runtime, Value};
use corosensei::{Yielder, stack::DefaultStack};
use std::{
    cell::{Cell, RefCell},
    io,
    rc::Rc,
};

const MAX_TASKS: usize = 64;
const MAX_ROOTS: usize = 16_384;
const STACK_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Ticket {
    index: usize,
    generation: u64,
}

struct Entry {
    generation: u64,
    admitted: bool,
    cursor: Option<ScopeCursor>,
}

#[derive(Clone, Copy)]
struct Running {
    ticket: Ticket,
    active_prefix: usize,
    temporary_prefix: usize,
}

struct State {
    carrier: Box<Runtime>,
    entries: Vec<Entry>,
    running: Option<Running>,
    steps: u64,
    restored: bool,
}

enum Resume {
    Value(Value),
}

struct Pending {
    ticket: Ticket,
    value: Value,
}

struct Shared {
    identity: Rc<()>,
    entry_module: Option<std::path::PathBuf>,
    state: RefCell<State>,
    ever_suspended: Cell<bool>,
    fast_root: Cell<bool>,
    admitted_count: Cell<usize>,
    active_adapter: Cell<Option<Ticket>>,
    transfers: Cell<usize>,
    pending: Cell<Option<Pending>>,
    replies: Vec<RefCell<Option<Resume>>>,
    cancellation: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
}

struct Permit {
    shared: Rc<Shared>,
    ticket: Ticket,
    fiber_active: Cell<bool>,
    owns_admission: bool,
}

impl Drop for Permit {
    fn drop(&mut self) {
        if !self.owns_admission {
            return;
        }
        let mut state = self.shared.state.borrow_mut();
        let entry = &mut state.entries[self.ticket.index];
        assert_eq!(entry.generation, self.ticket.generation);
        assert!(
            entry.cursor.is_none(),
            "a coroutine must unwind before its permit"
        );
        entry.admitted = false;
        self.shared
            .admitted_count
            .set(self.shared.admitted_count.get() - 1);
    }
}

fn limit(message: &str) -> NativeError {
    NativeError::new("FiberLimitError", message)
}

impl Shared {
    fn new(owner: &Runtime, max_tasks: usize) -> Result<(Rc<Self>, Permit), NativeError> {
        if !(1..=MAX_TASKS).contains(&max_tasks) {
            return Err(limit("task capacity must be 1..64"));
        }
        let root = Ticket {
            index: 0,
            generation: 1,
        };
        let shared = Rc::new(Self {
            identity: owner.native_identity(),
            entry_module: owner
                .execution
                .source
                .as_ref()
                .map(|s| s.path.as_path())
                .or(owner.options.context.script_path.as_deref())
                .and_then(|path| std::fs::canonicalize(path).ok()),
            state: RefCell::new(State {
                carrier: Box::new(Runtime::fiber_storage()),
                entries: (0..max_tasks)
                    .map(|index| Entry {
                        generation: if index == 0 { 1 } else { 0 },
                        admitted: index == 0,
                        cursor: None,
                    })
                    .collect(),
                running: Some(Running {
                    ticket: root,
                    active_prefix: 0,
                    temporary_prefix: 0,
                }),
                steps: owner.execution.steps,
                restored: false,
            }),
            ever_suspended: Cell::new(false),
            fast_root: Cell::new(true),
            admitted_count: Cell::new(1),
            active_adapter: Cell::new(None),
            transfers: Cell::new(0),
            pending: Cell::new(None),
            replies: (0..max_tasks).map(|_| RefCell::new(None)).collect(),
            cancellation: owner.options.interrupt_flag.clone(),
        });
        Ok((
            shared.clone(),
            Permit {
                shared,
                ticket: root,
                fiber_active: Cell::new(false),
                owns_admission: true,
            },
        ))
    }

    fn admit(self: &Rc<Self>) -> Result<Permit, NativeError> {
        let mut state = self.state.borrow_mut();
        if state.restored {
            return Err(limit("scope has finished"));
        }
        let (index, entry) = state
            .entries
            .iter_mut()
            .enumerate()
            .skip(1)
            .find(|(_, e)| !e.admitted)
            .ok_or_else(|| limit("task capacity reached"))?;
        let generation = entry
            .generation
            .checked_add(1)
            .ok_or_else(|| limit("task generation exhausted"))?;
        entry.generation = generation;
        entry.admitted = true;
        self.admitted_count.set(self.admitted_count.get() + 1);
        Ok(Permit {
            shared: self.clone(),
            ticket: Ticket { index, generation },
            fiber_active: Cell::new(false),
            owns_admission: true,
        })
    }

    fn validate(state: &State, ticket: Ticket) -> Result<(), NativeError> {
        if state.restored
            || !state
                .entries
                .get(ticket.index)
                .is_some_and(|e| e.admitted && e.generation == ticket.generation)
        {
            return Err(limit("stale or closed task"));
        }
        Ok(())
    }

    fn root_count(state: &State) -> usize {
        1 + state
            .entries
            .iter()
            .filter_map(|e| e.cursor.as_ref())
            .map(|c| c.active.len() + c.temporary_roots.len())
            .sum::<usize>()
    }

    fn refresh_idle(state: &mut State) {
        let cursor = &mut state.carrier.environments.cursor;
        cursor.current = 0;
        cursor.active.clear();
        cursor.active.push(0);
        cursor.temporary_roots.clear();
        for entry in &state.entries {
            if let Some(saved) = &entry.cursor {
                cursor.active.extend_from_slice(&saved.active);
                cursor
                    .temporary_roots
                    .extend_from_slice(&saved.temporary_roots);
            }
        }
    }

    // All RefCell guards end inside these methods, before any Yielder call.
    fn detach(
        &self,
        runtime: &mut Runtime,
        ticket: Ticket,
        suspend: bool,
    ) -> Result<(), NativeError> {
        if !Rc::ptr_eq(&runtime.identity, &self.identity) {
            return Err(limit("cannot detach a foreign runtime world"));
        }
        let mut state = self.state.borrow_mut();
        Self::validate(&state, ticket)?;
        let running = state
            .running
            .filter(|r| r.ticket == ticket)
            .ok_or_else(|| limit("task does not own the world"))?;
        let cursor = &runtime.environments.cursor;
        let own = cursor.active.len() - running.active_prefix + cursor.temporary_roots.len()
            - running.temporary_prefix;
        if suspend
            && Self::root_count(&state)
                .checked_add(own)
                .is_none_or(|n| n > MAX_ROOTS)
        {
            return Err(limit("suspended root capacity reached"));
        }
        // Capacity changes precede ownership transfer. Roots are just scope IDs.
        let others = Self::root_count(&state);
        let mut idle = ScopeCursor::default();
        idle.active.reserve(others + if suspend { own } else { 0 });
        idle.temporary_roots
            .reserve(others + if suspend { own } else { 0 });
        let mut cursor = std::mem::take(&mut runtime.environments.cursor);
        cursor.active.drain(..running.active_prefix);
        cursor.temporary_roots.drain(..running.temporary_prefix);
        state.steps = runtime.execution.steps;
        swap_world(runtime, &mut state.carrier);
        state.entries[ticket.index].cursor = suspend.then_some(cursor);
        state.running = None;
        state.carrier.environments.cursor = idle;
        Self::refresh_idle(&mut state);
        self.transfers.set(self.transfers.get() + 1);
        self.fast_root.set(false);
        self.active_adapter.set(None);
        if suspend {
            self.ever_suspended.set(true);
        }
        Ok(())
    }

    fn attach(&self, runtime: &mut Runtime, ticket: Ticket) -> Result<(), NativeError> {
        let mut state = self.state.borrow_mut();
        Self::validate(&state, ticket)?;
        if state.running.is_some() {
            return Err(limit("world is already running"));
        }
        let total = Self::root_count(&state);
        // The task's cursor may be absent on its first start. The placeholder
        // cursor is then the ordinary global-only initial position.
        let own_count = state.entries[ticket.index]
            .cursor
            .as_ref()
            .map_or(1, |c| c.active.len() + c.temporary_roots.len());
        if total + usize::from(state.entries[ticket.index].cursor.is_none()) > MAX_ROOTS {
            return Err(limit("suspended root capacity reached"));
        }
        let mut merged = ScopeCursor::default();
        merged.active.clear();
        merged.active.reserve(total + own_count);
        merged.temporary_roots.reserve(total + own_count);
        for (index, entry) in state.entries.iter().enumerate() {
            if index == ticket.index {
                continue;
            }
            if let Some(cursor) = &entry.cursor {
                merged.active.extend_from_slice(&cursor.active);
                merged
                    .temporary_roots
                    .extend_from_slice(&cursor.temporary_roots);
            }
        }
        let active_prefix = merged.active.len();
        let temporary_prefix = merged.temporary_roots.len();
        let own = state.entries[ticket.index]
            .cursor
            .take()
            .unwrap_or_default();
        merged.current = own.current;
        merged.active.extend(own.active);
        merged.temporary_roots.extend(own.temporary_roots);
        swap_world(runtime, &mut state.carrier);
        runtime.environments.cursor = merged;
        runtime.execution.steps = state.steps;
        state.running = Some(Running {
            ticket,
            active_prefix,
            temporary_prefix,
        });
        self.transfers.set(self.transfers.get() + 1);
        Ok(())
    }

    fn restore(&self, owner: &mut Runtime) {
        let mut state = self.state.borrow_mut();
        assert!(state.entries.iter().all(|e| e.cursor.is_none()));
        if !self.fast_root.get() {
            assert!(state.running.is_none());
            swap_world(owner, &mut state.carrier);
            owner.execution.steps = state.steps;
        }
        state.restored = true;
        // Route any later invocation through closed-ticket validation, including
        // a solitary root that previously used the transfer-free fast path.
        self.fast_root.set(false);
    }
}

struct Suspension<'a> {
    runtime: &'a mut Runtime,
    shared: &'a Shared,
    ticket: Ticket,
}

impl<'a> Suspension<'a> {
    fn prepare(runtime: &mut Runtime, shared: &Shared, ticket: Ticket) -> Result<(), NativeError> {
        if runtime.execution.active_modules.as_slice() != shared.entry_module.as_slice() {
            return Err(limit("module initialization cannot suspend"));
        }
        shared.detach(runtime, ticket, true)?;
        Ok(())
    }
}

impl Drop for Suspension<'_> {
    fn drop(&mut self) {
        if let Some(pending) = self.shared.pending.take() {
            assert_eq!(pending.ticket, self.ticket);
        }
        self.shared
            .attach(self.runtime, self.ticket)
            .expect("serialized resume must own an idle world");
        self.shared.active_adapter.set(Some(self.ticket));
    }
}

struct Task<'a> {
    runtime: &'a mut Runtime,
    permit: &'a Permit,
    completed: bool,
}

impl<'a> Task<'a> {
    fn prepare(runtime: &mut Runtime, permit: &Permit) -> Result<(), NativeError> {
        if !permit.shared.fast_root.get() {
            permit.shared.attach(runtime, permit.ticket)?;
        } else if permit.ticket.index != 0 {
            return Err(limit("root task has not yielded"));
        }
        Ok(())
    }
}

impl Drop for Task<'_> {
    fn drop(&mut self) {
        self.permit.shared.active_adapter.set(None);
        if self.completed
            && self.permit.ticket.index == 0
            && self.permit.shared.admitted_count.get() == 1
        {
            // With no peer admitted, the finished root can retain its world for
            // another host invocation. A yield does not permanently tax future
            // synchronous tasks with entry/exit transfers.
            self.permit.shared.fast_root.set(true);
        } else {
            self.permit
                .shared
                .detach(self.runtime, self.permit.ticket, false)
                .expect("task returns its world before releasing admission");
        }
        if !self.completed {
            self.runtime.execution = Default::default();
        }
    }
}

fn invoke_at<O: crate::ScriptOutput>(
    runtime: &mut Runtime,
    output: &mut O,
    span: crate::Span,
    callee: Value,
    args: &[Value],
) -> InvocationResult {
    let result = crate::InvocationContext {
        runtime,
        output,
        span,
    }
    .invoke(callee, args);
    if result.is_ok() {
        output.check().map_err(|error| InvocationError {
            signal: runtime.native_error(error, span),
        })?;
    }
    runtime.collect_garbage();
    result
}

use frame::Frame;
use select::Proof;
#[path = "frame.rs"]
mod frame;
#[path = "select.rs"]
mod select;
#[path = "session.rs"]
mod session;

enum Event {
    Suspended(Value),
    Returned(InvocationResult),
}
struct PreparedFiber {
    runtime: Box<Runtime>,
    stack: DefaultStack,
}
impl PreparedFiber {
    fn new() -> crate::NativeResult<Box<Self>> {
        Ok(Box::new(Self {
            runtime: Box::new(Runtime::fiber_storage()),
            stack: DefaultStack::new(STACK_BYTES)
                .map_err(|_| limit("fiber stack allocation failed"))?,
        }))
    }
}

fn swap_world(a: &mut Runtime, b: &mut Runtime) {
    std::mem::swap(&mut a.execution_cleanups, &mut b.execution_cleanups);
    std::mem::swap(&mut a.environments, &mut b.environments);
    std::mem::swap(&mut a.constants, &mut b.constants);
    std::mem::swap(&mut a.map_indexes, &mut b.map_indexes);
    std::mem::swap(&mut a.exception_classes, &mut b.exception_classes);
    std::mem::swap(&mut a.identity, &mut b.identity);
    std::mem::swap(&mut a.options, &mut b.options);
    std::mem::swap(&mut a.error_stream, &mut b.error_stream);
    std::mem::swap(&mut a.input_stream, &mut b.input_stream);
    std::mem::swap(&mut a.module_policy, &mut b.module_policy);
    std::mem::swap(&mut a.module_resolver, &mut b.module_resolver);
}

const BINDINGS: &[&str] = &[
    "Fiber::create",
    "Fiber::start",
    "Fiber::resume",
    "Fiber::cancel",
    "Fiber::close",
    "Fiber::status",
    "Fiber::suspend",
];

pub(super) fn execute(
    owner: &mut Runtime,
    program: &scr_ast::Program,
    options: super::FiberOptions,
    output: &mut impl io::Write,
) -> Result<crate::ExecutionOutcome, crate::RuntimeError> {
    if !(1..MAX_TASKS).contains(&options.max_fibers) {
        return Err(*owner.error(
            "FiberLimitError: max_fibers must be 1..63",
            crate::Span::default(),
        ));
    }
    if !owner.execution.stack.is_empty()
        || !owner.execution.active_modules.is_empty()
        || owner.environments.cursor.current != 0
        || owner.environments.cursor.active != [0]
        || !owner.environments.cursor.temporary_roots.is_empty()
        || owner.execution.member_access.is_some()
        || owner.execution.readonly_initialization.is_some()
    {
        return Err(*owner.error(
            "FiberStateError: fiber execution requires an idle runtime",
            crate::Span::default(),
        ));
    }
    if owner.environments.has_alias("Fiber")
        || owner.environments.scope(0).classes.contains_key("Fiber")
        || owner
            .environments
            .scope(0)
            .functions
            .keys()
            .any(|n| n.starts_with("Fiber::"))
        || BINDINGS.iter().any(|n| {
            owner.constants.contains_key(*n)
                || owner.environments.scope(0).constants.contains_key(*n)
        })
    {
        return Err(*owner.error(
            "RegistryError: Fiber namespace is already in use",
            crate::Span::default(),
        ));
    }
    let (shared, root) = Shared::new(owner, options.max_fibers + 1)
        .map_err(|e| *owner.error(e.to_string(), crate::Span::default()))?;
    let session = session::Session::new_shared(owner, Rc::new(root))
        .map_err(|e| *owner.error(e.to_string(), crate::Span::default()))?;
    let guard = Scope {
        owner,
        session,
        shared,
    };
    register_suspend(guard.owner, &guard.shared)
        .and_then(|()| guard.session.bind(guard.owner))
        .map_err(|e| *guard.owner.error(e.to_string(), crate::Span::default()))?;
    guard.session.execute(guard.owner, program, output)
}

// The entry driver and its cleanup are inseparable. Even a host panic unwinds
// remaining actors while the world and its native resources are still alive.
struct Scope<'a> {
    owner: &'a mut Runtime,
    session: Rc<session::Session>,
    shared: Rc<Shared>,
}
impl Drop for Scope<'_> {
    fn drop(&mut self) {
        self.session.shutdown(&mut crate::InvocationContext {
            runtime: self.owner,
            output: &mut Vec::new(),
            span: crate::Span::default(),
        });
        self.shared.restore(self.owner);
        for name in BINDINGS {
            self.owner.environments.scope_mut(0).functions.remove(*name);
        }
    }
}

fn register_suspend(owner: &mut Runtime, shared: &Rc<Shared>) -> crate::NativeResult<()> {
    let weak = Rc::downgrade(shared);
    let (name, signature) = super::signatures().into_iter().last().unwrap();
    owner.register(
        name,
        NativeFunction::reentrant(signature, move |context, args| {
            let shared = weak.upgrade().ok_or_else(|| {
                context.error(NativeError::new(
                    "FiberStateError",
                    "fiber execution has ended",
                ))
            })?;
            if !Rc::ptr_eq(&context.runtime.identity, &shared.identity) {
                return Err(context.error(NativeError::new(
                    "FiberStateError",
                    "cannot suspend a foreign runtime world",
                )));
            }
            let ticket = shared
                .state
                .borrow()
                .running
                .ok_or_else(|| {
                    context.error(NativeError::new("FiberStateError", "no active fiber"))
                })?
                .ticket;
            if shared.active_adapter.get() != Some(ticket) {
                return Err(context.error(NativeError::new(
                    "FiberStateError",
                    "suspend requires a running fiber",
                )));
            }
            Suspension::prepare(context.runtime, &shared, ticket).map_err(|e| context.error(e))?;
            let guard = Suspension {
                runtime: context.runtime,
                shared: &shared,
                ticket,
            };
            shared.pending.set(Some(Pending {
                ticket,
                value: args[0].clone(),
            }));
            let result = context.output.flush();
            drop(guard);
            result.map_err(|error| {
                let native = error
                    .get_ref()
                    .and_then(|inner| inner.downcast_ref::<NativeError>())
                    .cloned()
                    .unwrap_or_else(|| NativeError::new("OutputError", error.to_string()));
                context.error(native)
            })?;
            context.checkpoint()?;
            let Resume::Value(value) = shared.replies[ticket.index]
                .borrow_mut()
                .take()
                .expect("resuming supplies a reply");
            Ok(value)
        }),
    )
}

#[cfg(test)]
#[path = "world_tests.rs"]
mod tests;
