//! Opaque parent-owned per-execution control. Request data cannot supply a lease.
use std::{io, sync::Arc};
pub trait ExecutionControlHost: std::fmt::Debug + Send + Sync {
    fn begin(&self) -> io::Result<ExecutionControlLease>;
}
/// Holding the guard keeps the parent authority service alive. Dropping it ends
/// only this execution, including pending authorization and background work.
#[derive(Clone)]
pub struct ExecutionControlLease {
    pub startup: Vec<u8>,
    pub guard: Arc<dyn Send + Sync>,
}
impl std::fmt::Debug for ExecutionControlLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ExecutionControlLease { private startup }")
    }
}
pub const MAX_EXECUTION_CONTROL_BYTES: usize = 4096;
