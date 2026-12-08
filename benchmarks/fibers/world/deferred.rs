//! Compiled only by the isolated copied-runtime test package.
//! A running coroutine exclusively owns the world. A suspend guard moves it to
//! a mailbox before yielding; another Runtime address can then own it safely.
use super::swap_world;
use crate::environment::ScopeCursor;
use crate::{
    InvocationError, InvocationResult, NativeError, NativeFunction, NativeSignature, NativeType,
    Runtime, RuntimeOptions, Value,
};
use corosensei::{ScopedCoroutine, Yielder, stack::DefaultStack};
use std::{
    cell::{Cell, RefCell},
    io,
    rc::Rc,
};

const MAX_TASKS: usize = 64;
const MAX_ROOTS: usize = 16_384;
const STACK_BYTES: usize = 1024 * 1024;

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
    Throw(&'static str),
}

struct Pending {
    ticket: Ticket,
    value: Value,
}

struct Shared {
    identity: Rc<()>,
    state: RefCell<State>,
    ever_suspended: Cell<bool>,
    fast_root: Cell<bool>,
    admitted_count: Cell<usize>,
    active_adapter: Cell<Option<Ticket>>,
    transfers: Cell<usize>,
    pending: Cell<Option<Pending>>,
    replies: Vec<RefCell<Option<Resume>>>,
    bytes: RefCell<Vec<u8>>,
    output_limit: Option<usize>,
    output_failed: Cell<bool>,
    cancellation: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    enabled: bool,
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
    NativeError::new("ProbeLimitError", message)
}

impl Shared {
    fn new(
        owner: &Runtime,
        max_tasks: usize,
        enabled: bool,
    ) -> Result<(Rc<Self>, Permit), NativeError> {
        if !(1..=MAX_TASKS).contains(&max_tasks) {
            return Err(limit("task capacity must be 1..64"));
        }
        let root = Ticket {
            index: 0,
            generation: 1,
        };
        let shared = Rc::new(Self {
            identity: owner.native_identity(),
            state: RefCell::new(State {
                carrier: Box::new(Runtime::new()),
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
            bytes: RefCell::new(Vec::new()),
            output_limit: owner.options.max_output_bytes,
            output_failed: Cell::new(false),
            cancellation: owner.options.interrupt_flag.clone(),
            enabled,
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

    fn collect_idle(&self) {
        let mut state = self.state.borrow_mut();
        assert!(state.running.is_none());
        state.carrier.collect_garbage();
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
        if !runtime.execution.active_modules.is_empty() {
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

struct Output<'a> {
    shared: &'a Shared,
    ticket: Ticket,
    yielder: Option<&'a Yielder<Resume, Value>>,
}

impl Output<'_> {
    fn finish(&self) -> crate::NativeResult<()> {
        if self
            .shared
            .cancellation
            .as_ref()
            .is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Relaxed))
        {
            return Err(NativeError::new("Interrupted", "execution interrupted"));
        }
        if self.shared.output_failed.get() {
            return Err(NativeError::new("OutputError", "output has failed"));
        }
        Ok(())
    }
}

impl crate::ScriptOutput for Output<'_> {
    fn check(&self) -> crate::NativeResult<()> {
        self.finish()
    }
    fn generated_bytes(&self) -> Option<usize> {
        Some(self.shared.bytes.borrow().len())
    }
    fn remaining_bytes(&self) -> Option<usize> {
        self.shared
            .output_limit
            .map(|limit| limit.saturating_sub(self.shared.bytes.borrow().len()))
    }
}

impl io::Write for Output<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.finish().map_err(io::Error::other)?;
        let mut output = self.shared.bytes.borrow_mut();
        if output
            .len()
            .checked_add(bytes.len())
            .is_none_or(|n| self.shared.output_limit.is_some_and(|limit| n > limit))
        {
            self.shared.output_failed.set(true);
            return Err(io::Error::other("cumulative output byte limit exceeded"));
        }
        output.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.finish().map_err(io::Error::other)?;
        if let Some(pending) = self.shared.pending.take() {
            assert_eq!(pending.ticket, self.ticket);
            let reply = self
                .yielder
                .expect("enabled suspension requires a coroutine")
                .suspend(pending.value);
            *self.shared.replies[self.ticket.index].borrow_mut() = Some(reply);
        }
        Ok(())
    }
}

fn run(
    runtime: &mut Runtime,
    permit: &Permit,
    callee: Value,
    args: &[Value],
    yielder: Option<&Yielder<Resume, Value>>,
) -> InvocationResult {
    let mut output = Output {
        shared: &permit.shared,
        ticket: permit.ticket,
        yielder,
    };
    run_with_output(runtime, permit, callee, args, yielder, &mut output, None)
}

fn run_with_output<O: crate::ScriptOutput>(
    runtime: &mut Runtime,
    permit: &Permit,
    callee: Value,
    args: &[Value],
    yielder: Option<&Yielder<Resume, Value>>,
    output: &mut O,
    span: Option<crate::Span>,
) -> InvocationResult {
    Task::prepare(runtime, permit).map_err(|error| InvocationError {
        signal: runtime.native_error(error, crate::Span::default()),
    })?;
    let mut task = Task {
        runtime,
        permit,
        completed: false,
    };
    permit
        .shared
        .active_adapter
        .set(yielder.map(|_| permit.ticket));
    let result = if let Some(span) = span {
        invoke_at(task.runtime, output, span, callee, args)
    } else {
        task.runtime
            .invoke_with_output(callee, args, output, O::check)
    };
    task.completed = true;
    result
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

fn register(owner: &mut Runtime, shared: &Rc<Shared>) {
    let weak = Rc::downgrade(shared);
    owner
        .register(
            "Probe::suspend",
            NativeFunction::reentrant(
                NativeSignature::new(vec![NativeType::Any], NativeType::Any),
                move |context, args| {
                    let shared = weak
                        .upgrade()
                        .ok_or_else(|| context.error(limit("probe scope has ended")))?;
                    if !shared.enabled {
                        context.checkpoint()?;
                        return Ok(args[0].clone());
                    }
                    let ticket = shared
                        .state
                        .borrow()
                        .running
                        .ok_or_else(|| context.error(limit("no active task")))?
                        .ticket;
                    if shared.active_adapter.get() != Some(ticket) {
                        return Err(
                            context.error(limit("suspension requires an active coroutine adapter"))
                        );
                    }
                    {
                        Suspension::prepare(context.runtime, &shared, ticket)
                            .map_err(|error| context.error(error))?;
                        let guard = Suspension {
                            runtime: context.runtime,
                            shared: &shared,
                            ticket,
                        };
                        shared.pending.set(Some(Pending {
                            ticket,
                            value: args[0].clone(),
                        }));
                        let flushed = context.output.flush();
                        drop(guard);
                        flushed.map_err(|error| {
                            context.error(NativeError::new("ProbeError", error.to_string()))
                        })?;
                    }
                    context.checkpoint()?;
                    let reply = shared.replies[ticket.index]
                        .borrow_mut()
                        .take()
                        .expect("resuming supplies one reply");
                    match reply {
                        Resume::Value(value) => Ok(value),
                        Resume::Throw(message) => {
                            Err(context.error(NativeError::new("ProbeError", message)))
                        }
                    }
                },
            ),
        )
        .unwrap();
    owner
        .register(
            "Probe::collect",
            NativeFunction::reentrant(
                NativeSignature::new(vec![], NativeType::Null),
                |context, _| {
                    context.runtime.collect_garbage();
                    Ok(Value::Null)
                },
            ),
        )
        .unwrap();
}

fn setup(
    source: &str,
    options: RuntimeOptions,
    max_tasks: usize,
    enabled: bool,
) -> (Runtime, Rc<Shared>, Permit) {
    let mut owner = Runtime::with_options(options);
    let (shared, root) = Shared::new(&owner, max_tasks, enabled).unwrap();
    register(&mut owner, &shared);
    owner.execute_source(source, &mut Vec::new()).unwrap();
    owner.execution.steps = 0;
    (owner, shared, root)
}

fn stack() -> DefaultStack {
    DefaultStack::new(STACK_BYTES).unwrap()
}

#[cfg(test)]
#[path = "benchmark.rs"]
mod benchmark;
#[cfg(test)]
#[path = "lifecycle.rs"]
mod lifecycle;
#[cfg(test)]
#[path = "parent.rs"]
mod parent;
#[cfg(test)]
#[path = "select.rs"]
mod select;
#[cfg(test)]
#[path = "tests.rs"]
mod tests;
