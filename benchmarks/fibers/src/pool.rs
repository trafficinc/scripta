//! Bounded, lazy stack cache for the isolated probe; runtimes are never reused.
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoolStats {
    pub live: usize,
    pub cached: usize,
    pub allocations: usize,
    pub reuses: usize,
}

struct State {
    idle: Vec<DefaultStack>,
    max_live: usize,
    max_cached: usize,
    live: usize,
    allocations: usize,
    reuses: usize,
}

/// Only stacks are cached. A fresh Runtime/bridge is created for every checkout.
#[derive(Clone)]
pub struct StackPool(Rc<RefCell<State>>);

// Release admission even if stack allocation or unwinding fails. No pool borrow
// is held while script execution, coroutine cleanup or native destructors run.
struct Permit(Rc<RefCell<State>>);
impl Drop for Permit {
    fn drop(&mut self) {
        self.0.borrow_mut().live -= 1;
    }
}

impl StackPool {
    pub fn new(max_live: usize, max_cached: usize) -> io::Result<Self> {
        if max_live == 0 || max_live > 4096 || max_cached > max_live {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid stack pool bounds",
            ));
        }
        Ok(Self(Rc::new(RefCell::new(State {
            idle: Vec::new(),
            max_live,
            max_cached,
            live: 0,
            allocations: 0,
            reuses: 0,
        }))))
    }

    pub fn stats(&self) -> PoolStats {
        let state = self.0.borrow();
        PoolStats {
            live: state.live,
            cached: state.idle.len(),
            allocations: state.allocations,
            reuses: state.reuses,
        }
    }

    /// The opt-out path neither allocates stacks nor borrows pool state.
    pub fn execute_sync(&self, program: &Program, options: RuntimeOptions) -> Completion {
        direct(program, options)
    }

    /// Explicit host setup: fill to a target idle count without running scripts.
    /// Preparing stacks is optional; new()/execute_sync() remain allocation-free.
    pub fn preallocate(&self, target: usize, cancellation: Option<&AtomicBool>) -> io::Result<()> {
        self.preallocate_with(target, cancellation, || {
            let stack = DefaultStack::new(SCRIPT_STACK_BYTES)?;
            // Touch the stack through the safe coroutine API. This is not a
            // hidden interpreter warmup: the coroutine executes no script code.
            let mut coroutine: Coroutine<(), (), ()> = Coroutine::with_stack(stack, |_, ()| ());
            assert!(matches!(coroutine.resume(()), CoroutineResult::Return(())));
            Ok(coroutine.into_stack())
        })
    }

    // The allocator seam permits deterministic rollback/cancellation tests.
    pub(super) fn preallocate_with(
        &self,
        target: usize,
        cancellation: Option<&AtomicBool>,
        mut allocate: impl FnMut() -> io::Result<DefaultStack>,
    ) -> io::Result<()> {
        let needed = {
            let state = self.0.borrow();
            if target > state.max_cached || target > state.max_live - state.live {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "preallocation exceeds stack pool bounds",
                ));
            }
            target.saturating_sub(state.idle.len())
        };
        let checkpoint = || {
            if cancellation.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
                Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "stack preallocation interrupted",
                ))
            } else {
                Ok(())
            }
        };
        checkpoint()?;
        // Stage off-pool. Failure drops new allocations and preserves the cache;
        // counters still record successful physical allocations before failure.
        let mut staged = Vec::with_capacity(needed);
        for _ in 0..needed {
            checkpoint()?;
            staged.push(allocate()?);
            self.0.borrow_mut().allocations += 1;
        }
        checkpoint()?;
        self.0.borrow_mut().idle.extend(staged);
        Ok(())
    }

    pub fn spawn(&self, program: Rc<Program>, options: RuntimeOptions) -> io::Result<PooledFiber> {
        self.spawn_inner(program, options, false)
    }

    /// Ready-phase admission: an empty cache fails instead of allocating a stack.
    pub fn spawn_prepared(
        &self,
        program: Rc<Program>,
        options: RuntimeOptions,
    ) -> io::Result<PooledFiber> {
        self.spawn_inner(program, options, true)
    }

    fn spawn_inner(
        &self,
        program: Rc<Program>,
        options: RuntimeOptions,
        cached_only: bool,
    ) -> io::Result<PooledFiber> {
        let cached = {
            let mut state = self.0.borrow_mut();
            if state.live >= state.max_live || (cached_only && state.idle.is_empty()) {
                return Err(io::Error::new(
                    io::ErrorKind::WouldBlock,
                    "stack pool admission unavailable",
                ));
            }
            state.live += 1;
            state.idle.pop()
        };
        let permit = Permit(self.0.clone());
        let stack = if let Some(stack) = cached {
            self.0.borrow_mut().reuses += 1;
            stack
        } else {
            let stack = DefaultStack::new(SCRIPT_STACK_BYTES)?;
            self.0.borrow_mut().allocations += 1;
            stack
        };
        Ok(PooledFiber {
            coroutine: Some(fiber_on_stack(stack, program, options)),
            permit,
        })
    }

    pub fn clear(&self) {
        let idle = std::mem::take(&mut self.0.borrow_mut().idle);
        drop(idle);
    }
}

pub struct PooledFiber {
    coroutine: Option<ScriptFiber>,
    permit: Permit,
}

impl PooledFiber {
    pub fn resume(&mut self, input: Resume) -> CoroutineResult<Value, Completion> {
        self.coroutine.as_mut().unwrap().resume(input)
    }

    pub fn drive(&mut self) -> Completion {
        drive(self.coroutine.as_mut().unwrap())
    }
}

impl Drop for PooledFiber {
    fn drop(&mut self) {
        let Some(mut coroutine) = self.coroutine.take() else {
            return;
        };
        // During a host panic, discard instead of caching the stack. Permit
        // release still happens through field Drop after coroutine cleanup.
        if std::thread::panicking() {
            drop(coroutine);
            return;
        }
        coroutine.force_unwind();
        let stack = coroutine.into_stack();
        let mut state = self.permit.0.borrow_mut();
        if state.idle.len() < state.max_cached {
            state.idle.push(stack);
        }
        // Otherwise the excess stack is dropped rather than growing the cache.
    }
}
