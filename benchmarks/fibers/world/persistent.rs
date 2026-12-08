//! Owned coroutine handles; the only driver is explicit start/resume/cancel.
use super::*;
use crate::{NativeObject, NativeResult, ScriptOutput};
use corosensei::{Coroutine, CoroutineResult};
use std::{any::Any, io::Write, rc::Weak};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in super::super) enum Status {
    New,
    Running,
    Suspended,
    Completed,
    Failed,
    Exited(u8),
    Interrupted,
    Cancelled,
    Poisoned,
    Closed,
}

enum Packet {
    Resume(Resume),
    Io(NativeResult<()>),
}
enum Message {
    Suspended(Value),
    Write(Vec<u8>),
    Flush,
    Check,
}
struct Done {
    result: InvocationResult,
    runtime: Box<Runtime>,
}
type Actor = Coroutine<Packet, Message, Done>;

#[derive(Default)]
struct Stats {
    generated: Cell<Option<usize>>,
    remaining: Cell<Option<usize>>,
    error: RefCell<Option<NativeError>>,
}
struct Entry {
    permit: Option<Permit>,
    target: Value,
    proof: Option<Rc<Proof>>,
    actor: Option<Actor>,
}
struct Slot {
    generation: Cell<u64>,
    status: Cell<Status>,
    entry: Cell<Option<Box<Entry>>>,
    spare: Cell<Option<Box<Entry>>>,
}
struct Cache {
    target: Weak<Function>,
    proof: Option<Rc<Proof>>,
}

pub(in super::super) struct Session {
    root: Rc<Permit>,
    slots: Vec<Slot>,
    pool: Vec<Cell<Option<Box<parent::active::PreparedFiber>>>>,
    cache: RefCell<Vec<Cache>>,
    stats: Rc<Stats>,
    current: Cell<Option<Ticket>>,
    closed: Cell<bool>,
    pub borrowed: Cell<usize>,
    pub owned: Cell<usize>,
    pub services: Cell<usize>,
}

#[derive(Debug)]
struct Handle {
    session: Weak<Session>,
    ticket: Ticket,
}
impl NativeObject for Handle {
    fn as_any(&self) -> Option<&dyn Any> {
        Some(self)
    }
    fn type_name(&self) -> &str {
        "ProbeFiber"
    }
    fn payload_bytes(&self) -> usize {
        std::mem::size_of::<Self>()
    }
    fn get_property(&self, name: &str) -> Result<Value, String> {
        if name != "status" {
            return Err("unknown fiber property".into());
        }
        let session = self.session.upgrade().ok_or("fiber scope ended")?;
        let status = session.status(self.ticket).map_err(|e| e.to_string())?;
        Ok(Value::String(format!("{status:?}")))
    }
}

fn state_error(message: &str) -> NativeError {
    NativeError::new("FiberStateError", message)
}
fn invocation(context: &InvocationContext<'_>, error: NativeError) -> InvocationError {
    context.error(error)
}

impl Session {
    pub(in super::super) fn new(owner: &Runtime, root: Permit) -> Rc<Self> {
        Self::new_shared(owner, Rc::new(root))
    }
    pub(in super::super) fn new_shared(owner: &Runtime, root: Rc<Permit>) -> Rc<Self> {
        assert!(Rc::ptr_eq(&owner.native_identity(), &root.shared.identity));
        let size = root.shared.state.borrow().entries.len();
        Rc::new(Self {
            root,
            slots: (0..size)
                .map(|_| Slot {
                    generation: Cell::new(0),
                    status: Cell::new(Status::Closed),
                    entry: Cell::new(None),
                    spare: Cell::new(Some(Box::new(Entry {
                        permit: None,
                        target: Value::Null,
                        proof: None,
                        actor: None,
                    }))),
                })
                .collect(),
            pool: (1..size)
                .map(|_| Cell::new(Some(parent::active::PreparedFiber::new())))
                .collect(),
            cache: RefCell::new(Vec::new()),
            stats: Rc::new(Stats::default()),
            current: Cell::new(None),
            closed: Cell::new(false),
            borrowed: Cell::new(0),
            owned: Cell::new(0),
            services: Cell::new(0),
        })
    }
    pub(in super::super) fn prepare(&self, runtime: &Runtime, target: &Value) -> Option<Rc<Proof>> {
        let Value::Callable(target_fn) = target else {
            return None;
        };
        if let Some(cached) = self.cache.borrow().iter().find(|c| {
            c.target
                .upgrade()
                .is_some_and(|f| Rc::ptr_eq(&f, &target_fn.0))
        }) {
            return cached.proof.clone();
        }
        let proof = Proof::prepare(runtime, target).map(Rc::new);
        let mut cache = self.cache.borrow_mut();
        if cache.len() < MAX_TASKS {
            cache.push(Cache {
                target: Rc::downgrade(&target_fn.0),
                proof: proof.clone(),
            });
        }
        proof
    }
    fn owner(&self, context: &InvocationContext<'_>) -> NativeResult<()> {
        if self.closed.get()
            || !Rc::ptr_eq(&context.runtime.identity, &self.root.shared.identity)
            || self.current.get().is_some()
            || self
                .root
                .shared
                .state
                .borrow()
                .running
                .is_none_or(|r| r.ticket != self.root.ticket)
            || !context.runtime.execution.active_modules.is_empty()
        {
            return Err(state_error(
                "fiber operation requires its active parent outside module initialization",
            ));
        }
        Ok(())
    }
    fn validate(&self, ticket: Ticket) -> NativeResult<&Slot> {
        if self.closed.get() {
            return Err(state_error("fiber scope ended"));
        }
        Shared::validate(&self.root.shared.state.borrow(), ticket)
            .map_err(|_| state_error("stale or closed fiber"))?;
        let slot = self
            .slots
            .get(ticket.index)
            .ok_or_else(|| state_error("invalid fiber"))?;
        if slot.generation.get() != ticket.generation {
            return Err(state_error("stale fiber"));
        }
        Ok(slot)
    }
    pub(in super::super) fn status(&self, ticket: Ticket) -> NativeResult<Status> {
        Ok(self.validate(ticket)?.status.get())
    }
    pub(in super::super) fn create(
        &self,
        context: &InvocationContext<'_>,
        target: Value,
    ) -> NativeResult<Ticket> {
        self.owner(context)?;
        let Value::Callable(callable) = &target else {
            return Err(NativeError::type_error("fiber target must be callable"));
        };
        if matches!(callable.0.as_ref(),Function::User{owner,..} if !Rc::ptr_eq(owner,&self.root.shared.identity))
        {
            return Err(NativeError::type_error("foreign fiber callable"));
        }
        let permit = self.root.shared.admit()?;
        let ticket = permit.ticket;
        let proof = self.prepare(context.runtime, &target);
        let slot = &self.slots[ticket.index];
        assert!(slot.entry.take().is_none());
        slot.generation.set(ticket.generation);
        slot.status.set(Status::New);
        let mut entry = slot
            .spare
            .take()
            .expect("free admission has prepared metadata");
        entry.permit = Some(permit);
        entry.target = target;
        entry.proof = proof;
        entry.actor = None;
        slot.entry.set(Some(entry));
        Ok(ticket)
    }
    fn refresh(&self, output: &dyn ScriptOutput) {
        self.stats.generated.set(output.generated_bytes());
        self.stats.remaining.set(output.remaining_bytes());
    }
    fn checkout(&self, ticket: Ticket, expected: Status) -> NativeResult<EntryLease<'_>> {
        let slot = self.validate(ticket)?;
        if slot.status.get() != expected {
            return Err(state_error("invalid fiber transition"));
        }
        let entry = slot
            .entry
            .take()
            .ok_or_else(|| state_error("fiber is busy"))?;
        Ok(EntryLease {
            slot,
            entry: Some(entry),
        })
    }
    pub(in super::super) fn start(
        &self,
        context: &mut InvocationContext<'_>,
        ticket: Ticket,
        args: &[Value],
    ) -> Result<lifecycle::Event, InvocationError> {
        self.owner(context).map_err(|e| invocation(context, e))?;
        context.output.check().map_err(|e| invocation(context, e))?;
        let mut lease = self
            .checkout(ticket, Status::New)
            .map_err(|e| invocation(context, e))?;
        let entry = lease.entry.as_mut().unwrap();
        lease.slot.status.set(Status::Running);
        let _current = Current::new(&self.current, ticket);
        if let Some(proof) = &entry.proof {
            if proof.valid(context.runtime) {
                self.borrowed.set(self.borrowed.get() + 1);
                let result = proof.invoke(context, &self.root, args);
                lease.slot.status.set(outcome(&result));
                return Ok(lifecycle::Event::Returned(result));
            }
        }
        self.owned.set(self.owned.get() + 1);
        let prepared = self
            .pool
            .iter()
            .find_map(Cell::take)
            .ok_or_else(|| invocation(context, limit("prepared stack capacity reached")))?;
        let mut runtime = prepared.peer.runtime;
        copy_ancestry(context.runtime, &mut runtime);
        // The slot keeps the owning permit until close. The actor only needs a
        // checked ticket view; it cannot retire the slot when it completes.
        let permit = Permit {
            shared: self.root.shared.clone(),
            ticket: entry.permit.as_ref().unwrap().ticket,
            fiber_active: Cell::new(false),
            owns_admission: false,
        };
        let callee = entry.target.clone();
        let args = args.to_vec();
        let stats = self.stats.clone();
        let span = context.span;
        entry.actor = Some(Coroutine::with_stack(prepared.stack, move |yielder, _| {
            let mut output = Proxy {
                yielder,
                shared: &permit.shared,
                ticket: permit.ticket,
                stats,
            };
            Task::prepare(&mut runtime, &permit).unwrap();
            let mut task = Task {
                runtime: &mut runtime,
                permit: &permit,
                completed: false,
            };
            permit.shared.active_adapter.set(Some(permit.ticket));
            let result = invoke_at(task.runtime, &mut output, span, callee, &args);
            task.completed = true;
            drop(task);
            Done { result, runtime }
        }));
        self.drive(
            context,
            entry,
            lease.slot,
            Packet::Resume(Resume::Value(Value::Null)),
        )
    }
    pub(in super::super) fn resume(
        &self,
        context: &mut InvocationContext<'_>,
        ticket: Ticket,
        reply: Resume,
    ) -> Result<lifecycle::Event, InvocationError> {
        self.owner(context).map_err(|e| invocation(context, e))?;
        context.output.check().map_err(|e| invocation(context, e))?;
        let mut lease = self
            .checkout(ticket, Status::Suspended)
            .map_err(|e| invocation(context, e))?;
        lease.slot.status.set(Status::Running);
        let _current = Current::new(&self.current, ticket);
        self.drive(
            context,
            lease.entry.as_mut().unwrap(),
            lease.slot,
            Packet::Resume(reply),
        )
    }
    fn drive(
        &self,
        context: &mut InvocationContext<'_>,
        entry: &mut Entry,
        slot: &Slot,
        mut packet: Packet,
    ) -> Result<lifecycle::Event, InvocationError> {
        self.refresh(context.output);
        let park = Park::new(context.runtime, &self.root);
        let actor = entry.actor.as_mut().unwrap();
        let mut unwind = Unwind { actor, armed: true };
        loop {
            match unwind.actor.resume(packet) {
                CoroutineResult::Yield(Message::Suspended(value)) => {
                    unwind.armed = false;
                    slot.status.set(Status::Suspended);
                    drop(unwind);
                    drop(park);
                    return Ok(lifecycle::Event::Suspended(value));
                }
                CoroutineResult::Yield(message) => {
                    self.services.set(self.services.get() + 1);
                    let result = match message {
                        Message::Write(bytes) => context.output.check().and_then(|()| {
                            context
                                .output
                                .write_all(&bytes)
                                .map_err(|e| NativeError::new("OutputError", e.to_string()))
                        }),
                        Message::Flush => context
                            .output
                            .flush()
                            .map_err(|e| NativeError::new("OutputError", e.to_string())),
                        Message::Check => context.output.check(),
                        Message::Suspended(_) => unreachable!(),
                    };
                    if let Err(error) = &result {
                        *self.stats.error.borrow_mut() = Some(error.clone());
                    }
                    self.refresh(context.output);
                    packet = Packet::Io(result);
                }
                CoroutineResult::Return(done) => {
                    unwind.armed = false;
                    drop(unwind);
                    drop(park);
                    let actor = entry.actor.take().unwrap();
                    let stack = actor.into_stack();
                    self.put_back(done.runtime, stack);
                    let result = if done.result.is_ok() {
                        context
                            .output
                            .check()
                            .map_err(|e| context.error(e))
                            .and(done.result)
                    } else {
                        done.result
                    };
                    slot.status.set(outcome(&result));
                    return Ok(lifecycle::Event::Returned(result));
                }
            }
        }
    }
    fn put_back(&self, runtime: Box<Runtime>, stack: DefaultStack) {
        let mut prepared = Some(Box::new(parent::active::PreparedFiber {
            peer: super::super::super::PreparedPeer {
                runtime,
                poisoned: false,
            },
            stack,
        }));
        for slot in &self.pool {
            if let Some(occupied) = slot.take() {
                slot.set(Some(occupied));
            } else {
                slot.set(prepared.take());
                return;
            }
        }
        panic!("prepared pool capacity is conserved");
    }
    pub(in super::super) fn cancel(
        &self,
        context: &mut InvocationContext<'_>,
        ticket: Ticket,
    ) -> NativeResult<()> {
        self.owner(context)?;
        let status = self.status(ticket)?;
        if !matches!(status, Status::New | Status::Suspended) {
            return Err(state_error("only new or suspended fibers can be cancelled"));
        }
        let mut lease = self.checkout(ticket, status)?;
        if let Some(mut actor) = lease.entry.as_mut().unwrap().actor.take() {
            {
                let _park = Park::new(context.runtime, &self.root);
                actor.force_unwind();
            }
            self.put_back(Box::new(Runtime::new()), actor.into_stack());
        }
        lease.entry.as_mut().unwrap().actor = None;
        lease.slot.status.set(Status::Cancelled);
        Ok(())
    }
    pub(in super::super) fn release(
        &self,
        context: &mut InvocationContext<'_>,
        ticket: Ticket,
    ) -> NativeResult<()> {
        self.owner(context)?;
        let slot = self.validate(ticket)?;
        let slot = if matches!(slot.status.get(), Status::New | Status::Suspended) {
            self.cancel(context, ticket)?;
            // Forced unwind may run host destructors. Revalidate after that
            // boundary; terminal handles have no intervening callback.
            self.validate(ticket)?
        } else {
            slot
        };
        if slot.status.get() == Status::Running {
            return Err(state_error("fiber is busy"));
        }
        let mut entry = slot
            .entry
            .take()
            .ok_or_else(|| state_error("fiber is busy"))?;
        entry.actor = None;
        entry.proof = None;
        entry.target = Value::Null;
        entry.permit = None;
        slot.spare.set(Some(entry));
        slot.status.set(Status::Closed);
        Ok(())
    }
    fn shutdown(&self, context: &mut InvocationContext<'_>) {
        for slot in &self.slots {
            if let Some(mut entry) = slot.entry.take() {
                if let Some(actor) = entry.actor.as_mut() {
                    let _park = Park::new(context.runtime, &self.root);
                    actor.force_unwind();
                }
                slot.status.set(Status::Closed);
                drop(entry);
            }
        }
        self.closed.set(true);
        context.runtime.collect_garbage();
    }
    pub(in super::super) fn bind(self: &Rc<Self>, owner: &mut Runtime) {
        for (name, signature, operation) in [
            (
                "Probe::create",
                NativeSignature::new(vec![NativeType::Callable], NativeType::Any),
                0,
            ),
            (
                "Probe::start",
                NativeSignature::new(vec![NativeType::Any, NativeType::List], NativeType::Any),
                1,
            ),
            (
                "Probe::resume",
                NativeSignature::new(vec![NativeType::Any, NativeType::Any], NativeType::Any),
                2,
            ),
            (
                "Probe::cancel",
                NativeSignature::new(vec![NativeType::Any], NativeType::Null),
                3,
            ),
            (
                "Probe::close",
                NativeSignature::new(vec![NativeType::Any], NativeType::Null),
                4,
            ),
        ] {
            let weak = Rc::downgrade(self);
            owner
                .register(
                    name,
                    NativeFunction::reentrant(signature, move |context, args| {
                        let session = weak
                            .upgrade()
                            .ok_or_else(|| context.error(state_error("fiber scope ended")))?;
                        if operation == 0 {
                            let ticket = session
                                .create(context, args[0].clone())
                                .map_err(|e| context.error(e))?;
                            return Ok(Value::NativeObject(Rc::new(Handle {
                                session: Rc::downgrade(&session),
                                ticket,
                            })));
                        }
                        let ticket = session.handle(&args[0]).map_err(|e| context.error(e))?;
                        let event = match operation {
                            1 => {
                                let Value::List(values) = &args[1] else {
                                    unreachable!()
                                };
                                session.start(context, ticket, values)?
                            }
                            2 => session.resume(context, ticket, Resume::Value(args[1].clone()))?,
                            3 => {
                                session
                                    .cancel(context, ticket)
                                    .map_err(|e| context.error(e))?;
                                return Ok(Value::Null);
                            }
                            4 => {
                                session
                                    .release(context, ticket)
                                    .map_err(|e| context.error(e))?;
                                return Ok(Value::Null);
                            }
                            _ => unreachable!(),
                        };
                        match event {
                            lifecycle::Event::Suspended(v) => {
                                Ok(Value::list(vec![Value::String("suspended".into()), v]))
                            }
                            lifecycle::Event::Returned(r) => {
                                r.map(|v| Value::list(vec![Value::String("completed".into()), v]))
                            }
                        }
                    }),
                )
                .unwrap();
        }
    }
    fn handle(self: &Rc<Self>, value: &Value) -> NativeResult<Ticket> {
        let Value::NativeObject(object) = value else {
            return Err(NativeError::type_error("expected a fiber handle"));
        };
        let handle = object
            .as_any()
            .and_then(|v| v.downcast_ref::<Handle>())
            .ok_or_else(|| NativeError::type_error("expected a fiber handle"))?;
        if handle
            .session
            .upgrade()
            .is_none_or(|s| !Rc::ptr_eq(&s, self))
        {
            return Err(state_error("foreign or closed fiber scope"));
        }
        self.validate(handle.ticket)?;
        Ok(handle.ticket)
    }
    pub(in super::super) fn execute(
        self: &Rc<Self>,
        owner: &mut Runtime,
        program: &scr_ast::Program,
        target: &mut impl Write,
    ) -> Result<crate::ExecutionOutcome, crate::RuntimeError> {
        let options = owner.options.clone();
        let output = crate::output::ExecutionOutput::new(target, &options);
        let mut output = SessionOutput {
            inner: output,
            stats: self.stats.clone(),
        };
        let mut guard = Execution {
            runtime: owner,
            session: self,
            finished: false,
        };
        let mut result = guard.runtime.execute_inner(program, &mut output);
        self.shutdown(&mut InvocationContext {
            runtime: guard.runtime,
            output: &mut output,
            span: crate::Span::default(),
        });
        if result.is_ok() {
            if let Err(error) = output.check() {
                result = Err(*guard
                    .runtime
                    .error(error.to_string(), crate::Span::default()));
            }
        }
        for cleanup in guard.runtime.execution_cleanups.0.iter().rev() {
            if let Err(error) = cleanup() {
                match &mut result {
                    Ok(_) => {
                        result = Err(*guard
                            .runtime
                            .error(error.to_string(), crate::Span::default()))
                    }
                    Err(original) => original
                        .message
                        .push_str(&format!("; native cleanup failed: {error}")),
                }
            }
        }
        guard.finished = true;
        result
    }
}

fn outcome(result: &InvocationResult) -> Status {
    match result {
        Ok(_) => Status::Completed,
        Err(e) if e.is_interrupted() => Status::Interrupted,
        Err(e) => e.exit_code().map_or(Status::Failed, Status::Exited),
    }
}
struct EntryLease<'a> {
    slot: &'a Slot,
    entry: Option<Box<Entry>>,
}
impl Drop for EntryLease<'_> {
    fn drop(&mut self) {
        if self.slot.status.get() == Status::Running {
            self.slot.status.set(Status::Poisoned);
        }
        self.slot.entry.set(self.entry.take());
    }
}
struct Current<'a> {
    cell: &'a Cell<Option<Ticket>>,
    old: Option<Ticket>,
}
impl<'a> Current<'a> {
    fn new(cell: &'a Cell<Option<Ticket>>, ticket: Ticket) -> Self {
        Self {
            old: cell.replace(Some(ticket)),
            cell,
        }
    }
}
impl Drop for Current<'_> {
    fn drop(&mut self) {
        self.cell.set(self.old);
    }
}
struct Park<'a> {
    runtime: &'a mut Runtime,
    root: &'a Permit,
}
impl<'a> Park<'a> {
    fn new(runtime: &'a mut Runtime, root: &'a Permit) -> Self {
        root.shared.detach(runtime, root.ticket, true).unwrap();
        root.fiber_active.set(true);
        Self { runtime, root }
    }
}
impl Drop for Park<'_> {
    fn drop(&mut self) {
        self.root
            .shared
            .attach(self.runtime, self.root.ticket)
            .unwrap();
        self.root.shared.fast_root.set(true);
        self.root.fiber_active.set(false);
    }
}
struct Unwind<'a> {
    actor: &'a mut Actor,
    armed: bool,
}
impl Drop for Unwind<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.actor.force_unwind();
        }
    }
}
struct Execution<'a> {
    runtime: &'a mut Runtime,
    session: &'a Session,
    finished: bool,
}
impl Drop for Execution<'_> {
    fn drop(&mut self) {
        if !self.finished {
            // The abandoned parent will not resume after a Rust panic. Keep only global
            // roots before teardown; parked children retain their own captured roots.
            self.runtime.environments.cursor.current = 0;
            self.runtime.environments.cursor.active = vec![0];
            self.runtime.environments.cursor.temporary_roots.clear();
            if let Some(running) = self.session.root.shared.state.borrow_mut().running.as_mut() {
                running.active_prefix = 0;
                running.temporary_prefix = 0;
            }
            self.runtime.execution.active_modules.clear();
            self.session.shutdown(&mut InvocationContext {
                runtime: self.runtime,
                output: &mut Vec::new(),
                span: crate::Span::default(),
            });
        }
    }
}

fn copy_ancestry(parent: &Runtime, child: &mut Runtime) {
    child.execution.stack.clear();
    child
        .execution
        .stack
        .extend(parent.execution.stack.iter().map(|f| {
            use crate::error::{ActiveFrame, FrameName};
            let name = match &f.name {
                FrameName::Shared(n) => FrameName::Shared(n.clone()),
                FrameName::User(n) => FrameName::User(n.clone()),
                FrameName::Owned(n) => FrameName::Owned(n.clone()),
            };
            ActiveFrame {
                name,
                span: f.span,
                source: f.source.clone(),
            }
        }));
    child.execution.source.clone_from(&parent.execution.source);
    child.execution.class_resolution_depth = parent.execution.class_resolution_depth;
}

struct Proxy<'a> {
    yielder: &'a Yielder<Packet, Message>,
    shared: &'a Shared,
    ticket: Ticket,
    stats: Rc<Stats>,
}
impl Proxy<'_> {
    fn cached(&self) -> NativeResult<()> {
        if self
            .shared
            .cancellation
            .as_ref()
            .is_some_and(|f| f.load(std::sync::atomic::Ordering::Relaxed))
        {
            return Err(NativeError::new("Interrupted", "execution interrupted"));
        }
        self.stats.error.borrow().clone().map_or(Ok(()), Err)
    }
    fn io(&self, message: Message) -> NativeResult<()> {
        match self.yielder.suspend(message) {
            Packet::Io(result) => result,
            Packet::Resume(_) => panic!("output service requires IO acknowledgement"),
        }
    }
}
impl ScriptOutput for Proxy<'_> {
    fn check(&self) -> NativeResult<()> {
        self.cached()?;
        self.io(Message::Check)
    }
    fn generated_bytes(&self) -> Option<usize> {
        self.stats.generated.get()
    }
    fn remaining_bytes(&self) -> Option<usize> {
        self.stats.remaining.get()
    }
}
impl Write for Proxy<'_> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.cached().map_err(io::Error::other)?;
        if self.stats.remaining.get().is_some_and(|n| bytes.len() > n) {
            let error = NativeError::new("OutputError", "cumulative output byte limit exceeded");
            *self.stats.error.borrow_mut() = Some(error.clone());
            return Err(io::Error::other(error));
        }
        let length = bytes.len().min(65_536);
        self.io(Message::Write(bytes[..length].to_vec()))
            .map_err(io::Error::other)?;
        Ok(length)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.check().map_err(io::Error::other)?;
        if let Some(pending) = self.shared.pending.take() {
            assert_eq!(pending.ticket, self.ticket);
            match self.yielder.suspend(Message::Suspended(pending.value)) {
                Packet::Resume(reply) => {
                    *self.shared.replies[self.ticket.index].borrow_mut() = Some(reply)
                }
                Packet::Io(_) => panic!("script suspension requires a resume value"),
            };
            Ok(())
        } else {
            self.io(Message::Flush).map_err(io::Error::other)
        }
    }
}
struct SessionOutput<'a, W> {
    inner: crate::output::ExecutionOutput<'a, W>,
    stats: Rc<Stats>,
}
impl<W: Write> ScriptOutput for SessionOutput<'_, W> {
    fn check(&self) -> NativeResult<()> {
        self.inner.check()?;
        self.stats.error.borrow().clone().map_or(Ok(()), Err)
    }
    fn generated_bytes(&self) -> Option<usize> {
        self.inner.generated_bytes()
    }
    fn remaining_bytes(&self) -> Option<usize> {
        self.inner.remaining_bytes()
    }
}
impl<W: Write> Write for SessionOutput<'_, W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.check().map_err(io::Error::other)?;
        self.inner.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.check().map_err(io::Error::other)?;
        self.inner.flush()
    }
}

#[path = "persistent_tests.rs"]
mod tests;

#[path = "handle_profile.rs"]
mod handle_profile;
