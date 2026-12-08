//! A proven non-suspending child restores its paused caller in place.
use super::*;
use crate::{SourceFile, objects::ScriptClass};
use std::{rc::Weak, sync::Arc};
pub(super) struct Frame<'a> {
    pub(super) runtime: &'a mut Runtime,
    root: &'a Permit,
    current: usize,
    active: usize,
    temporary: usize,
    frames: usize,
    member: Option<Weak<ScriptClass>>,
    readonly: Option<Weak<dyn crate::NativeObject>>,
    source: Option<Arc<SourceFile>>,
    depth: usize,
    pub(super) completed: bool,
}
impl<'a> Frame<'a> {
    pub(super) fn new(runtime: &'a mut Runtime, root: &'a Permit) -> Self {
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
impl Drop for Frame<'_> {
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
        self.root.shared.fast_root.set(true);
    }
}
