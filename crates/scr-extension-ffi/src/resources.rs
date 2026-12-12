//! Host-owned resource wrappers. Native state never becomes a script integer.
use super::*;
use scr_runtime::NativeObject;
use std::{
    cell::Cell,
    sync::atomic::{AtomicI64, Ordering},
};

pub(super) const MAX_RESOURCES: usize = 1024;
#[cfg(test)]
thread_local! {
    // Fail the nth actual pending-vector growth on this test thread only.
    pub(super) static FAIL_PENDING_GROWTH: Cell<(usize, usize)> = const { Cell::new((0, 0)) };
}

fn reserve_pending(pending: &mut Vec<Rc<Resource>>) -> NativeResult<()> {
    let failure = |_| {
        NativeError::new(
            "ResourceLimitError",
            "native pending resource allocation failed",
        )
    };
    #[cfg(test)]
    if pending.len() == pending.capacity() {
        FAIL_PENDING_GROWTH
            .with(|fault| {
                let (stop, count) = fault.get();
                fault.set((stop, count + 1));
                if stop != 0 && count + 1 == stop {
                    Vec::<u8>::new().try_reserve(usize::MAX)
                } else {
                    Ok(())
                }
            })
            .map_err(failure)?;
    }
    pending.try_reserve(1).map_err(failure)
}
// Tokens remain unique across runtimes/extensions, including borrowed SDK handles
// retained outside an invocation. Never recycle an ID after close or teardown.
static NEXT_RESOURCE_ID: AtomicI64 = AtomicI64::new(0);

fn next_id(context: &RuntimeContext<'_>) -> NativeResult<i64> {
    let mut current = NEXT_RESOURCE_ID.load(Ordering::Relaxed);
    loop {
        context.check_cancelled()?;
        let next = current.checked_add(1).ok_or_else(|| {
            NativeError::new(
                "ResourceLimitError",
                "native resource identity limit exceeded",
            )
        })?;
        match NEXT_RESOURCE_ID.compare_exchange_weak(
            current,
            next,
            Ordering::Relaxed,
            Ordering::Relaxed,
        ) {
            Ok(_) => return Ok(next),
            Err(observed) => current = observed,
        }
    }
}

pub(super) struct Resource {
    instance: Weak<Instance>,
    id: i64,
    state: Cell<Option<*mut c_void>>,
    destroy: abi::DestroyResource,
    payload: usize,
}
impl std::fmt::Debug for Resource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExtensionResource")
            .field("closed", &self.state.get().is_none())
            .finish()
    }
}
impl NativeObject for Resource {
    fn as_any(&self) -> Option<&dyn std::any::Any> {
        Some(self)
    }
    fn type_name(&self) -> &str {
        "ExtensionResource"
    }
    fn payload_bytes(&self) -> usize {
        size_of::<Self>()
            + if self.state.get().is_some() {
                self.payload
            } else {
                0
            }
    }
    fn get_property(&self, name: &str) -> Result<Value, String> {
        match name {
            "closed" => Ok(Value::Bool(self.state.get().is_none())),
            _ => Err("unknown ExtensionResource property".into()),
        }
    }
}
impl Resource {
    fn close(&self) -> NativeResult<()> {
        if let Some(state) = self.state.take() {
            // SAFETY: state was transferred once by resource_create. Removing it
            // first makes close idempotent even if destruction reports failure.
            if unsafe { (self.destroy)(state) } != abi::OK {
                if let Some(instance) = self.instance.upgrade() {
                    instance.cleanup_failed.set(true);
                }
                return Err(NativeError::new(
                    "ExtensionError",
                    "native resource cleanup failed",
                ));
            }
        }
        Ok(())
    }
}
impl Drop for Resource {
    fn drop(&mut self) {
        let _ = self.close();
    }
}

pub(super) fn lookup(instance: &Rc<Instance>, id: i64, open: bool) -> NativeResult<Rc<Resource>> {
    let resource = instance
        .resources
        .borrow()
        .get(&id)
        .and_then(Weak::upgrade)
        .ok_or_else(|| {
            NativeError::new(
                "ResourceOwnershipError",
                "native resource is not owned by this extension runtime",
            )
        })?;
    if open && resource.state.get().is_none() {
        return Err(NativeError::new(
            "ResourceClosedError",
            "native resource is closed",
        ));
    }
    Ok(resource)
}
pub(super) fn argument(value: &Value, instance: &Rc<Instance>) -> NativeResult<Scalar> {
    if let Value::NativeObject(object) = value {
        let resource = object
            .as_any()
            .and_then(|object| object.downcast_ref::<Resource>())
            .ok_or_else(invalid)?;
        if !resource
            .instance
            .upgrade()
            .is_some_and(|owner| Rc::ptr_eq(&owner, instance))
        {
            return Err(NativeError::new(
                "ResourceOwnershipError",
                "native resource belongs to another runtime or extension",
            ));
        }
        let mut value = scalar(&Value::Null)?;
        value.tag = abi::RESOURCE;
        value.integer = resource.id;
        Ok(value)
    } else {
        scalar(value)
    }
}
pub(super) fn cleanup(instance: &Instance) -> NativeResult<()> {
    // Release the registry borrow before native destructors run.
    let resources = instance
        .resources
        .borrow()
        .values()
        .filter_map(Weak::upgrade)
        .collect::<Vec<_>>();
    let mut failure = None;
    for resource in resources {
        if let Err(error) = resource.close() {
            failure.get_or_insert(error);
        }
    }
    if failure.is_none() && instance.cleanup_failed.get() {
        failure = Some(NativeError::new(
            "ExtensionError",
            "native resource cleanup failed",
        ));
    }
    failure.map_or(Ok(()), Err)
}
fn report(frame: &mut Frame<'_, '_>, result: NativeResult<()>) -> u32 {
    match result {
        Ok(()) => abi::OK,
        Err(error) => {
            if frame.error.is_none() {
                frame.error = Some(error);
            }
            abi::ERROR
        }
    }
}

pub(super) unsafe extern "C" fn create(
    context: *mut c_void,
    state: *mut c_void,
    destroy: Option<abi::DestroyResource>,
    payload: usize,
    out: *mut i64,
) -> u32 {
    // SAFETY: the library synchronously returns the unchanged host context.
    let frame = unsafe { &mut *context.cast::<Frame<'_, '_>>() };
    if frame.error.is_some() {
        return abi::ERROR;
    }
    let result = (|| {
        frame.context.check_cancelled()?;
        if state.is_null() || out.is_null() {
            return Err(invalid());
        }
        let destroy = destroy.ok_or_else(invalid)?;
        let bytes = payload
            .checked_add(size_of::<Resource>())
            .ok_or_else(invalid)?;
        if bytes > payload_limit(frame.context) {
            return Err(NativeError::new(
                "ResourceLimitError",
                "native resource exceeds value limit",
            ));
        }
        let mut registry = frame.instance.resources.borrow_mut();
        registry.retain(|_, resource| resource.strong_count() != 0);
        if registry.len() >= MAX_RESOURCES {
            return Err(NativeError::new(
                "ResourceLimitError",
                "native resource count limit exceeded",
            ));
        }
        // Reserve before constructing a wrapper or accepting native ownership.
        // On failure the SDK/caller still owns state and must destroy it once.
        reserve_pending(&mut frame.pending)?;
        let id = next_id(frame.context)?;
        let resource = Rc::new(Resource {
            instance: Rc::downgrade(frame.instance),
            id,
            state: Cell::new(Some(state)),
            destroy,
            payload,
        });
        registry.insert(id, Rc::downgrade(&resource));
        frame.pending.push(resource);
        // SAFETY: the extension supplies one writable output slot. Ownership
        // transfers only after all fallible validation has completed.
        unsafe { *out = id };
        Ok(())
    })();
    report(frame, result)
}
pub(super) unsafe extern "C" fn get(context: *mut c_void, id: i64, out: *mut *mut c_void) -> u32 {
    // SAFETY: the library synchronously returns the unchanged host context.
    let frame = unsafe { &mut *context.cast::<Frame<'_, '_>>() };
    if frame.error.is_some() {
        return abi::ERROR;
    }
    let result = (|| {
        frame.context.check_cancelled()?;
        if out.is_null() {
            return Err(invalid());
        }
        let resource = lookup(frame.instance, id, true)?;
        // SAFETY: out is a writable slot. The handle stays alive through its
        // script arguments or frame.pending for the rest of this invocation.
        unsafe { *out = resource.state.get().ok_or_else(invalid)? };
        Ok(())
    })();
    report(frame, result)
}
pub(super) unsafe extern "C" fn close(context: *mut c_void, id: i64) -> u32 {
    // SAFETY: the library synchronously returns the unchanged host context.
    let frame = unsafe { &mut *context.cast::<Frame<'_, '_>>() };
    if frame.error.is_some() {
        return abi::ERROR;
    }
    let result = (|| {
        frame.context.check_cancelled()?;
        lookup(frame.instance, id, false)?.close()
    })();
    report(frame, result)
}
