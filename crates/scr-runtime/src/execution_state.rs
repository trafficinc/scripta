//! Evaluation-local bookkeeping, separate from runtime identity and owned data.
//!
//! This is an inline ownership boundary, not a suspend/swap API. Recursive
//! evaluation still borrows its Runtime exclusively. Shared-arena fibers need
//! short-lived storage borrows and collector roots for every suspended cursor
//! before any context can be parked or resumed independently.
use crate::{
    NativeObject, SourceFile, Value, compact_call, error::ActiveFrame, objects::ScriptClass,
    prepared_call,
};
use std::{path::PathBuf, rc::Weak, sync::Arc};

#[derive(Default)]
pub(crate) struct ExecutionState {
    pub stack: Vec<ActiveFrame>,
    pub argument_buffers: Vec<Vec<Value>>,
    pub prepared_stack: Option<Box<prepared_call::Stack>>,
    pub compact_stack: Option<Box<compact_call::Stack>>,
    pub member_access: Option<Weak<ScriptClass>>,
    pub readonly_initialization: Option<Weak<dyn NativeObject>>,
    pub steps: u64,
    pub class_resolution_depth: usize,
    pub source: Option<Arc<SourceFile>>,
    pub active_modules: Vec<PathBuf>,
}
