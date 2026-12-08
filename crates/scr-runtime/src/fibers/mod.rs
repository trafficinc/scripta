//! Opt-in manually controlled fibers. No scheduler, timers or I/O backend.
use crate::{ExecutionOutcome, Program, Runtime, RuntimeError, SourceFile, Span};
use std::{io::Write, sync::Arc};

mod world;

/// Experimental per-execution capacity. New and completed handles retain a slot
/// until closed. Stacks reserve 2 MiB each; this is not a process heap/RSS cap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FiberOptions {
    /// Maximum live handles, excluding the parent; accepts 1 through 63.
    pub max_fibers: usize,
}
impl Default for FiberOptions {
    fn default() -> Self {
        Self { max_fibers: 16 }
    }
}

impl Runtime {
    /// Run a cached program with execution-scoped `Fiber::*` native bindings.
    /// All fibers are unwound before native execution cleanup, even if retained
    /// by globals. Only the parent controls handles; module initialization and
    /// child-driven nested control are refused. Requires an idle runtime.
    ///
    /// This API requires the `experimental-fibers` Cargo feature and may change.
    pub fn execute_with_fibers(
        &mut self,
        program: &Program,
        options: FiberOptions,
        output: &mut impl Write,
    ) -> Result<ExecutionOutcome, RuntimeError> {
        world::execute(self, program, options, output)
    }

    /// Parse and execute source with experimental fibers and source diagnostics.
    /// ContextOptions.script_path supplies the entry file and include base.
    pub fn execute_source_with_fibers(
        &mut self,
        source: &str,
        options: FiberOptions,
        output: &mut impl Write,
    ) -> Result<ExecutionOutcome, RuntimeError> {
        if source.len() > self.options.max_source_bytes {
            return Err(*self.error("source byte limit exceeded", Span::default()));
        }
        let path = self
            .options
            .context
            .script_path
            .clone()
            .unwrap_or_else(|| self.options.context.working_directory.join("<script>"));
        let path = if path.is_absolute() {
            path
        } else {
            std::env::current_dir().unwrap_or_default().join(path)
        };
        let previous = self.execution.source.replace(Arc::new(SourceFile {
            path,
            text: source.into(),
        }));
        let guard = Source {
            runtime: self,
            previous,
        };
        let program = guard
            .runtime
            .parse_source(source)
            .map_err(|signal| match signal {
                crate::Signal::NativeException(_, error) => *error,
                _ => unreachable!(),
            })?;
        guard.runtime.execute_with_fibers(&program, options, output)
    }
}
struct Source<'a> {
    runtime: &'a mut Runtime,
    previous: Option<Arc<SourceFile>>,
}
impl Drop for Source<'_> {
    fn drop(&mut self) {
        self.runtime.execution.source = self.previous.take();
    }
}

/// Register inert signatures for non-executing source checking. These bindings
/// cannot run fibers and must not be used as an execution driver.
pub fn register_signatures(runtime: &mut Runtime) -> crate::NativeResult<()> {
    for (name, signature) in signatures() {
        runtime.register(
            name,
            crate::NativeFunction::new(signature, |_, _| {
                Err(crate::NativeError::new(
                    "FiberStateError",
                    "checking-only fiber signature cannot execute",
                ))
            }),
        )?;
    }
    Ok(())
}

fn signatures() -> [(&'static str, crate::NativeSignature); 7] {
    use crate::{NativeSignature, NativeType};
    [
        (
            "Fiber::create",
            NativeSignature::new(vec![NativeType::Callable], NativeType::Object("Fiber")),
        ),
        (
            "Fiber::start",
            NativeSignature::new(
                vec![NativeType::Object("Fiber"), NativeType::List],
                NativeType::List,
            ),
        ),
        (
            "Fiber::resume",
            NativeSignature::new(
                vec![NativeType::Object("Fiber"), NativeType::Any],
                NativeType::List,
            ),
        ),
        (
            "Fiber::cancel",
            NativeSignature::new(vec![NativeType::Object("Fiber")], NativeType::Null),
        ),
        (
            "Fiber::close",
            NativeSignature::new(vec![NativeType::Object("Fiber")], NativeType::Null),
        ),
        (
            "Fiber::status",
            NativeSignature::new(vec![NativeType::Object("Fiber")], NativeType::String),
        ),
        (
            "Fiber::suspend",
            NativeSignature::new(vec![NativeType::Any], NativeType::Any),
        ),
    ]
}
