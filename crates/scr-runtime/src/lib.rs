//! Safe, synchronous AST interpretation with lexical scopes and injectable output.
#![forbid(unsafe_code)]

#[cfg(test)]
mod adaptive_read_tests;
mod arrays;
mod bindings;
#[cfg(test)]
mod block_scope_tests;
#[cfg(test)]
mod call_reuse_tests;
#[cfg(test)]
mod call_setup_tests;
mod captured_call;
mod compact_call;
#[cfg(test)]
mod compact_call_tests;
#[cfg(test)]
mod compact_frame_tests;
#[cfg(test)]
mod comprehension_tests;
mod constants;
mod copy_validation;
#[cfg(test)]
mod copy_validation_tests;
mod environment;
mod error;
mod exceptions;
mod execution_state;
#[cfg(feature = "experimental-fibers")]
pub use environment::fibers;
mod field_read;
#[cfg(test)]
mod field_update_tests;
mod float_loop;
mod initialization;
mod integer_loop;
mod interface_contract;
mod invocation;
mod list;
mod literal_read;
mod literal_write;
pub use list::List;
mod map;
pub use map::Map;
mod map_key_text;
pub use map_key_text::MapKeyText;
mod map_builder;
#[cfg(test)]
mod map_builder_tests;
mod map_index;
#[cfg(test)]
mod method_branch_tests;
mod method_cache;
#[cfg(test)]
mod method_cache_tests;
#[cfg(test)]
mod method_local_tests;
mod method_plan;
mod modules;
mod objects;
pub use invocation::{
    ExecutionOutcome, InvocationArgument, InvocationContext, InvocationError, InvocationResult,
};
mod native;
mod numeric_call;
mod numeric_call_loop;
mod ops;
mod output;
mod prepared_call;
#[cfg(test)]
mod test_support;
mod type_check;
pub use output::ScriptOutput;
mod value;

use environment::Environments;
pub use error::{RuntimeError, SourceFile, StackFrame};
pub use native::{
    ContextOptions, NativeError, NativeFunction, NativeResult, NativeSignature, NativeType,
    PermissionConfig, RuntimeContext,
};
use scr_ast::{
    AssignmentOp, BinaryOp, Block, Expr, ExprKind, Literal, Program, Statement, StatementKind,
    TypeAnnotation,
};
use scr_diagnostics::Span;
use std::{
    borrow::Cow,
    cell::Cell,
    io::Write,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use value::Function;
pub use value::{Callable, MapKey, NativeObject, Value};

/// Hard ceiling for the recursive AST evaluator, even if a host requests more.
pub const MAX_RECURSION_LIMIT: usize = 64;
pub const MAX_VALUE_DEPTH: usize = 128;
pub const DEFAULT_MAX_SOURCE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct RuntimeOptions {
    /// Maximum active script/native calls, excluding main (default 64).
    /// Values above MAX_RECURSION_LIMIT are capped for host stack safety.
    pub recursion_limit: usize,
    /// Host cancellation flag, checked at statements and loop back edges.
    pub interrupt_flag: Option<Arc<AtomicBool>>,
    /// Optional execution budget, reset for each execute call.
    pub instruction_limit: Option<u64>,
    pub context: ContextOptions,
    /// Logical bytes per value, including collection slots, string/byte contents, and reported native payloads.
    /// None preserves unrestricted payload sizes; this is not a process heap cap.
    pub max_value_bytes: Option<usize>,
    /// Live lexical scopes, including retained closure environments and globals.
    pub max_scopes: Option<usize>,
    pub max_source_bytes: usize,
    /// Cumulative bytes emitted to the host output writer.
    pub max_output_bytes: Option<usize>,
}

impl Default for RuntimeOptions {
    fn default() -> Self {
        Self::with_context(ContextOptions::default())
    }
}
impl RuntimeOptions {
    fn with_context(context: ContextOptions) -> Self {
        Self {
            recursion_limit: 64,
            interrupt_flag: None,
            instruction_limit: None,
            context,
            max_value_bytes: None,
            max_scopes: None,
            max_source_bytes: DEFAULT_MAX_SOURCE_BYTES,
            max_output_bytes: None,
        }
    }
}

enum Signal {
    Error(Box<RuntimeError>),
    TypeError(Box<RuntimeError>),
    NativeException(NativeError, Box<RuntimeError>),
    OperationException(&'static str, Box<RuntimeError>),
    Interrupted(Box<RuntimeError>),
    Throw(Value, Box<RuntimeError>),
    Return(Value),
    Break,
    Continue,
    Exit(u8),
}
type Result<T> = std::result::Result<T, Signal>;
const MAX_ARGUMENT_BUFFERS: usize = MAX_RECURSION_LIMIT;
const MAX_ARGUMENT_CAPACITY: usize = 16;

pub struct Runtime {
    // Drop host resources before globals, including host-retained aliases.
    execution_cleanups: ExecutionCleanups,
    #[cfg(test)]
    disable_method_plans: bool,
    #[cfg(test)]
    method_plans_executed: usize,
    #[cfg(test)]
    disable_method_local_plans: bool,
    #[cfg(test)]
    method_local_plans_executed: usize,
    #[cfg(test)]
    disable_method_branch_plans: bool,
    #[cfg(test)]
    method_branch_plans_executed: usize,
    #[cfg(test)]
    disable_empty_method_scopes: bool,
    #[cfg(test)]
    method_parameter_scopes_reused: usize,
    #[cfg(test)]
    empty_method_parameter_scopes_released: usize,
    #[cfg(test)]
    disable_comprehension_plans: bool,
    #[cfg(test)]
    disable_scalar_comprehension_inputs: bool,
    #[cfg(test)]
    scalar_comprehension_inputs_executed: usize,
    #[cfg(test)]
    comprehension_plans_executed: usize,
    #[cfg(test)]
    disable_compact_calls: bool,
    #[cfg(test)]
    compact_calls_executed: usize,
    #[cfg(test)]
    compact_frame_calls_executed: usize,
    #[cfg(test)]
    force_compact_frames: bool,
    #[cfg(test)]
    disable_integer_string_calls: bool,
    #[cfg(test)]
    disable_prefixed_integer_strings: bool,
    #[cfg(test)]
    prefixed_integer_strings_executed: usize,
    #[cfg(test)]
    integer_string_calls_executed: usize,
    environments: Environments,
    constants: std::collections::HashMap<String, Value>,
    map_indexes: std::cell::RefCell<map_index::MapIndexes>,
    #[cfg(test)]
    disable_literal_reads: bool,
    #[cfg(test)]
    literal_reads_executed: usize,
    #[cfg(test)]
    disable_variable_key_reads: bool,
    #[cfg(test)]
    variable_key_reads_executed: usize,
    #[cfg(test)]
    disable_nested_literal_reads: bool,
    #[cfg(test)]
    nested_literal_reads_executed: usize,
    #[cfg(test)]
    disable_literal_writes: bool,
    #[cfg(test)]
    literal_writes_executed: usize,
    #[cfg(test)]
    disable_variable_key_writes: bool,
    #[cfg(test)]
    disable_scalar_map_updates: bool,
    #[cfg(test)]
    scalar_map_updates_executed: usize,
    #[cfg(test)]
    variable_key_writes_executed: usize,
    exception_classes:
        std::cell::RefCell<std::collections::HashMap<String, Rc<objects::ScriptClass>>>,
    execution: execution_state::ExecutionState,
    #[cfg(test)]
    disable_argument_validation_reuse: bool,
    #[cfg(test)]
    argument_validations_reused: usize,
    #[cfg(test)]
    disable_call_reuse: bool,
    #[cfg(test)]
    disable_captured_calls: bool,
    #[cfg(test)]
    captured_calls_executed: usize,
    #[cfg(test)]
    disable_shared_parameter_names: bool,
    #[cfg(test)]
    force_field_snapshot: bool,
    #[cfg(test)]
    force_hashed_fields: bool,
    #[cfg(test)]
    disable_method_cache: bool,
    #[cfg(test)]
    disable_field_reads: bool,
    #[cfg(test)]
    disable_map_literal_index: bool,
    #[cfg(test)]
    fail_map_literal_index_after: Option<usize>,
    identity: Rc<()>,
    options: RuntimeOptions,
    #[cfg(test)]
    disable_integer_loops: bool,
    #[cfg(test)]
    integer_loops_executed: usize,
    #[cfg(test)]
    disable_integer_foreach: bool,
    #[cfg(test)]
    integer_foreach_executed: usize,
    #[cfg(test)]
    disable_dictionary_loops: bool,
    #[cfg(test)]
    dictionary_loops_executed: usize,
    #[cfg(test)]
    float_loops_executed: usize,
    #[cfg(test)]
    disable_numeric_calls: bool,
    #[cfg(test)]
    force_numeric_calls: bool,
    #[cfg(test)]
    disable_integer_numeric_calls: bool,
    #[cfg(test)]
    integer_numeric_calls_executed: usize,
    #[cfg(test)]
    disable_numeric_annotations: bool,
    #[cfg(test)]
    disable_primitive_annotations: bool,
    #[cfg(test)]
    disable_numeric_parameter_scopes: bool,
    #[cfg(test)]
    numeric_parameter_scopes_reused: usize,
    #[cfg(test)]
    disable_numeric_setup_elision: bool,
    #[cfg(test)]
    numeric_setup_elisions: usize,
    #[cfg(test)]
    numeric_calls_executed: usize,
    #[cfg(test)]
    numeric_predicates_executed: usize,
    #[cfg(test)]
    disable_prepared_calls: bool,
    #[cfg(test)]
    prepared_calls_executed: usize,
    #[cfg(test)]
    interrupt_prepared_after_ticks: Option<usize>,
    #[cfg(test)]
    disable_prepared_integer_proof: bool,
    #[cfg(test)]
    prepared_integer_calls_executed: usize,
    #[cfg(test)]
    disable_numeric_call_loops: bool,
    #[cfg(test)]
    numeric_call_loops_executed: usize,
    #[cfg(test)]
    disable_method_call_loops: bool,
    #[cfg(test)]
    disable_structured_method_call_loops: bool,
    #[cfg(test)]
    method_call_loops_executed: usize,
    #[cfg(test)]
    disable_prepared_method_calls: bool,
    #[cfg(test)]
    prepared_method_calls_executed: usize,
    #[cfg(test)]
    disable_copy_validation: bool,
    #[cfg(test)]
    copy_validations_executed: usize,
    error_stream: Option<Box<dyn Write>>,
    input_stream: Option<Box<dyn std::io::BufRead>>,
    module_policy: Option<Rc<modules::ModulePolicy>>,
    module_resolver: Option<Rc<modules::ModuleResolver>>,
}

/// Sticky native-cleanup failure state, including failures during runtime teardown.
/// Retaining this observer does not retain the runtime or its native resources.
#[derive(Clone, Default, Debug)]
pub struct ExecutionCleanupStatus(Rc<Cell<bool>>);
impl ExecutionCleanupStatus {
    /// Whether any execution or teardown cleanup callback has returned an error.
    /// A successful retry does not clear the failure history.
    pub fn failed(&self) -> bool {
        self.0.get()
    }
}

#[derive(Default)]
struct ExecutionCleanups {
    callbacks: Vec<Rc<dyn Fn() -> NativeResult<()>>>,
    status: Option<ExecutionCleanupStatus>,
}
impl Drop for ExecutionCleanups {
    fn drop(&mut self) {
        for cleanup in self.callbacks.iter().rev() {
            if cleanup().is_err()
                && let Some(status) = &self.status
            {
                status.0.set(true);
            }
        }
    }
}

/// A resolved assignment target. Index expressions and object receivers are
/// evaluated once, before the RHS, even for compound assignment.
enum Root<'a> {
    Variable {
        scope: usize,
        name: &'a str,
        slot: usize,
    },
    Property {
        object: Rc<dyn NativeObject>,
        name: Cow<'a, str>,
    },
}
struct Place<'a> {
    root: Root<'a>,
    path: Vec<Value>,
    append: bool,
}

impl Runtime {
    /// Register host cleanup after each top-level execution, including explicit
    /// exits, cancellation, fatal limits, and output failures. Callbacks run in
    /// reverse registration order and must not invoke script code. Every callback
    /// runs even if another fails. Also runs best effort before globals are
    /// dropped at runtime teardown. Callbacks must be idempotent and must not
    /// panic. Keep backend state in the registering crate.
    pub fn add_execution_cleanup(&mut self, cleanup: impl Fn() -> NativeResult<()> + 'static) {
        self.execution_cleanups.callbacks.push(Rc::new(cleanup));
    }

    /// Observe native cleanup failures before and after dropping this runtime.
    /// Hosts can use the sticky status to retire an isolated worker after failed
    /// cleanup without parsing script diagnostics. This does not close resources
    /// or prohibit retries in trusted reusable runtimes. Allocate the shared
    /// observer only when requested or when cleanup first fails.
    pub fn execution_cleanup_status(&mut self) -> ExecutionCleanupStatus {
        self.execution_cleanups
            .status
            .get_or_insert_with(ExecutionCleanupStatus::default)
            .clone()
    }

    /// Opaque identity shared with native call contexts; contains no backend state.
    pub fn native_identity(&self) -> Rc<()> {
        self.identity.clone()
    }

    pub fn new() -> Self {
        Self::default()
    }

    fn checkpoint(&mut self, span: Span) -> Result<()> {
        if self
            .options
            .interrupt_flag
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            return Err(Signal::Interrupted(
                self.error("execution interrupted", span),
            ));
        }
        if self
            .options
            .instruction_limit
            .is_some_and(|limit| self.execution.steps >= limit)
        {
            return Err(Signal::Interrupted(
                self.error("execution instruction limit exceeded", span),
            ));
        }
        self.environments.collect_if_needed();
        self.execution.steps = self.execution.steps.saturating_add(1);
        Ok(())
    }

    /// Reclaim unreachable captured lexical scopes and return the number reclaimed.
    /// Globals, active calls, and callable Values retained by hosts stay alive.
    /// Native-held callbacks are conservative roots; opaque native ownership cycles
    /// are not collected. Freed storage may remain resident in the allocator.
    pub fn collect_garbage(&mut self) -> usize {
        self.environments.collect()
    }

    /// Register a native implementation with a required positional signature.
    pub fn register(
        &mut self,
        name: impl Into<String>,
        function: NativeFunction,
    ) -> NativeResult<()> {
        self.register_native(name, function)
    }

    pub fn register_native(
        &mut self,
        name: impl Into<String>,
        function: NativeFunction,
    ) -> NativeResult<()> {
        let name = name.into();
        if name.split("::").count() > 2 || !name.split("::").all(native::valid_identifier) {
            return Err(NativeError::new(
                "RegistryError",
                format!("invalid native function name {name}"),
            ));
        }
        if let Some((namespace, _)) = name.split_once("::")
            && self.environments.has_alias(namespace)
        {
            return Err(NativeError::new(
                "RegistryError",
                format!("namespace {namespace} is already a module alias"),
            ));
        }
        if self.constants.contains_key(&name)
            || self.environments.scope(0).constants.contains_key(&name)
        {
            return Err(NativeError::new(
                "RegistryError",
                format!("constant {name} is already registered or declared"),
            ));
        }
        let functions = &mut self.environments.scope_mut(0).functions;
        let entry = match functions.entry(name) {
            std::collections::hash_map::Entry::Vacant(entry) => entry,
            std::collections::hash_map::Entry::Occupied(entry) => {
                return Err(NativeError::new(
                    "RegistryError",
                    format!("function {} is already registered", entry.key()),
                ));
            }
        };
        let callable = Value::Callable(Callable(Rc::new(Function::Native {
            name: Rc::from(entry.key().as_str()),
            function,
        })));
        entry.insert(callable);
        Ok(())
    }

    /// Set the native diagnostic stream. Script echo and native stdout share
    /// the writer passed to execute; native stderr defaults to process stderr.
    pub fn set_error_stream(&mut self, stream: impl Write + 'static) {
        self.error_stream = Some(Box::new(stream));
    }

    pub fn set_input_stream(&mut self, stream: impl std::io::BufRead + 'static) {
        self.input_stream = Some(Box::new(stream));
    }

    fn native_error(&self, error: NativeError, span: Span) -> Signal {
        let runtime_error = self.error(error.to_string(), span);
        if error.kind != "Interrupted" {
            self.builtin_exception_class(&error.kind);
        }
        match error.kind.as_str() {
            "TypeError" => Signal::TypeError(runtime_error),
            "Interrupted" => Signal::Interrupted(runtime_error),
            _ => Signal::NativeException(error, runtime_error),
        }
    }

    fn property_result<T>(&self, result: std::result::Result<T, String>, span: Span) -> Result<T> {
        result
            .map_err(|message| self.native_error(NativeError::new("PropertyError", message), span))
    }

    pub fn get_global(&self, name: &str) -> Option<&Value> {
        self.environments.scope(0).variables.get(name)
    }

    pub fn set_global(
        &mut self,
        name: impl Into<String>,
        value: Value,
    ) -> std::result::Result<(), RuntimeError> {
        value
            .measure(0, self.options.max_value_bytes)
            .map_err(|message| *self.error(message, Span::default()))?;
        let name = name.into();
        self.map_indexes.get_mut().invalidate(0, &name);
        self.environments.scope_mut(0).variables.insert(name, value);
        Ok(())
    }

    /// Execute in this runtime's global environment. Exit is returned to the host;
    /// neither script exit nor script errors terminate the embedding process.
    pub fn execute(
        &mut self,
        program: &Program,
        output: &mut impl Write,
    ) -> std::result::Result<u8, RuntimeError> {
        self.execute_outcome(program, output)
            .map(|outcome| match outcome {
                ExecutionOutcome::Completed => 0,
                ExecutionOutcome::Exited(code) => code,
            })
    }

    /// Execute while distinguishing normal completion from explicit exit 0.
    pub fn execute_outcome(
        &mut self,
        program: &Program,
        output: &mut impl Write,
    ) -> std::result::Result<ExecutionOutcome, RuntimeError> {
        let mut output = output::ExecutionOutput::new(output, &self.options);
        let mut result = self.execute_inner(program, &mut output);
        if result.is_ok()
            && let Err(error) = output.finish()
        {
            result = Err(*self.error(error.to_string(), Span::default()));
        }
        self.finish_execution_cleanup(result)
    }
    fn finish_execution_cleanup(
        &mut self,
        mut result: std::result::Result<ExecutionOutcome, RuntimeError>,
    ) -> std::result::Result<ExecutionOutcome, RuntimeError> {
        let mut cleanup_failed = false;
        for cleanup in self.execution_cleanups.callbacks.iter().rev() {
            if let Err(error) = cleanup() {
                cleanup_failed = true;
                match &mut result {
                    Ok(_) => result = Err(*self.error(error.to_string(), Span::default())),
                    Err(original) => original
                        .message
                        .push_str(&format!("; native cleanup failed: {error}")),
                }
            }
        }
        if cleanup_failed {
            self.execution_cleanup_status().0.set(true);
        }
        result
    }
    fn execute_inner(
        &mut self,
        program: &Program,
        output: &mut dyn ScriptOutput,
    ) -> std::result::Result<ExecutionOutcome, RuntimeError> {
        self.collect_garbage();
        self.execution.steps = 0;
        if self
            .options
            .max_scopes
            .is_some_and(|limit| self.environments.live > limit)
        {
            return Err(*self.error("execution scope limit exceeded", Span::default()));
        }
        let entry = self
            .execution
            .source
            .as_ref()
            .map(|s| s.path.as_path())
            .or(self.options.context.script_path.as_deref())
            .and_then(|path| std::fs::canonicalize(path).ok());
        if let Some(path) = &entry {
            self.execution.active_modules.push(path.clone());
        }
        self.execution.stack.push(
            StackFrame {
                function: "<main>".into(),
                source: self.execution.source.clone(),
                span: program
                    .statements
                    .first()
                    .map_or(Span::default(), |statement| statement.span),
            }
            .into(),
        );
        let result = (|| {
            // Only direct top-level declarations are hoisted. Conditional and
            // nested declarations retain their execution-dependent behavior.
            for statement in &program.statements {
                if let StatementKind::Interface(interface) = &statement.kind {
                    self.declare_interface(interface, statement.span)?;
                }
            }
            for statement in &program.statements {
                match &statement.kind {
                    StatementKind::Class(class) => self.declare_class(class, statement.span)?,
                    StatementKind::Function(_) => self.statement(statement, output)?,
                    _ => {}
                }
            }
            for statement in &program.statements {
                if let StatementKind::Class(class) = &statement.kind {
                    self.check_class(&class.name.name, statement.span)?;
                }
                if !matches!(
                    statement.kind,
                    StatementKind::Function(_)
                        | StatementKind::Class(_)
                        | StatementKind::Interface(_)
                ) {
                    self.statement(statement, output)?;
                }
            }
            Ok(())
        })();
        let result = match result {
            Ok(()) => Ok(ExecutionOutcome::Completed),
            Err(Signal::Exit(code)) => Ok(ExecutionOutcome::Exited(code)),
            Err(
                Signal::Error(error)
                | Signal::TypeError(error)
                | Signal::Interrupted(error)
                | Signal::Throw(_, error)
                | Signal::NativeException(_, error)
                | Signal::OperationException(_, error),
            ) => Err(*error),
            Err(_) => Err(*self.error(
                "invalid control flow outside a function or loop",
                Span::default(),
            )),
        };
        self.execution.stack.pop();
        if let Some(path) = entry {
            self.execution.active_modules.pop();
            if result.is_ok() {
                self.environments.scope_mut(0).loaded_modules.insert(path);
            }
        }
        self.collect_garbage();
        result
    }

    fn error(&self, message: impl Into<String>, span: Span) -> Box<RuntimeError> {
        let mut secrets = self.options.context.redacted_values.clone();
        secrets.extend(
            self.options
                .context
                .environment
                .iter()
                .filter(|(key, _)| scr_diagnostics::sensitive_name(&key.to_string_lossy()))
                .filter_map(|(_, value)| {
                    value
                        .to_str()
                        .filter(|value| !value.is_empty())
                        .map(str::to_owned)
                }),
        );
        Box::new(RuntimeError {
            message: scr_diagnostics::redact_text(&message.into(), &secrets),
            span,
            trace: self
                .execution
                .stack
                .iter()
                .map(error::ActiveFrame::snapshot)
                .collect(),
            code: "E0401",
            help: None,
            redacted_values: Arc::new(secrets),
            source: self.execution.source.clone(),
        })
    }
    fn fail<T>(&self, message: impl Into<String>, span: Span) -> Result<T> {
        Err(Signal::Error(self.error(message, span)))
    }
    fn checked<T>(&self, result: std::result::Result<T, String>, span: Span) -> Result<T> {
        result.map_err(|message| Signal::Error(self.error(message, span)))
    }
    fn operation<T>(&self, result: ops::Result<T>, span: Span) -> Result<T> {
        result.map_err(|error| {
            let (kind, message) = match error {
                ops::Error::Type(message) => ("TypeError", message),
                ops::Error::Index(message) => ("IndexError", message),
                ops::Error::Arithmetic(message) => ("ArithmeticError", message),
                ops::Error::Fatal(message) => return Signal::Error(self.error(message, span)),
            };
            let error = self.error(format!("{kind}: {message}"), span);
            if kind == "TypeError" {
                Signal::TypeError(error)
            } else {
                Signal::OperationException(kind, error)
            }
        })
    }
    fn condition(&mut self, expr: &Expr, output: &mut dyn ScriptOutput) -> Result<bool> {
        let value = self.evaluate(expr, output)?;
        self.operation(ops::boolean(value), expr.span)
    }
    fn statements(
        &mut self,
        statements: &[Statement],
        output: &mut dyn ScriptOutput,
    ) -> Result<()> {
        for statement in statements {
            self.statement(statement, output)?;
        }
        Ok(())
    }
    fn block(&mut self, block: &Block, output: &mut dyn ScriptOutput) -> Result<()> {
        let previous = self.enter_empty_scope(self.environments.cursor.current, block.span)?;
        let result = self.statements(&block.statements, output);
        self.environments.leave_block(previous);
        result
    }
    fn expressions(
        &mut self,
        expressions: &[Expr],
        output: &mut dyn ScriptOutput,
    ) -> Result<Option<Value>> {
        let mut value = None;
        for expression in expressions {
            value = Some(self.evaluate(expression, output)?);
        }
        Ok(value)
    }

    fn statement(&mut self, statement: &Statement, output: &mut dyn ScriptOutput) -> Result<()> {
        self.checkpoint(statement.span)?;
        match &statement.kind {
            StatementKind::Const { name, initializer } => {
                self.declare_constant(name, initializer, output)?;
            }
            StatementKind::Class(class) => {
                self.declare_class(class, statement.span)?;
                self.check_class(&class.name.name, statement.span)?;
            }
            StatementKind::Interface(interface) => {
                self.declare_interface(interface, statement.span)?
            }
            StatementKind::Require { path, once, alias } => {
                let value = self.evaluate(path, output)?;
                let Value::String(path_value) = value else {
                    return Err(self.native_error(
                        NativeError::type_error("require path must be a string"),
                        path.span,
                    ));
                };
                self.require_module(&path_value, *once, alias.as_ref(), statement.span, output)?;
            }
            StatementKind::Expression(expr) => {
                if let ExprKind::Assignment(target, op, rhs) = &expr.kind {
                    #[cfg(test)]
                    let enabled = !self.disable_copy_validation;
                    #[cfg(not(test))]
                    let enabled = true;
                    if enabled
                        && *op == AssignmentOp::Assign
                        && matches!(&target.kind, ExprKind::Variable(_))
                        && matches!(&rhs.kind, ExprKind::Variable(_))
                    {
                        copy_validation::assignment(self, target, rhs, output)?;
                    } else {
                        self.assignment(target, *op, rhs, false, output)?;
                    }
                } else {
                    self.evaluate(expr, output)?;
                }
            }
            StatementKind::Echo(expr) => {
                let Value::String(value) = self.evaluate(expr, output)? else {
                    return self.fail("echo requires a string; use str(value)", expr.span);
                };
                self.checked(
                    output
                        .write_all(value.as_bytes())
                        .map_err(|error| format!("output failed: {error}")),
                    expr.span,
                )?;
            }
            StatementKind::Block(block) => self.block(block, output)?,
            StatementKind::Switch { value, cases } => {
                let subject = self.evaluate(value, output)?;
                for case in cases {
                    let mut selected = case.values.is_empty();
                    for label in &case.values {
                        self.checkpoint(label.span)?;
                        if subject == self.evaluate(label, output)? {
                            selected = true;
                            break;
                        }
                    }
                    if selected {
                        match self.block(&case.body, output) {
                            Ok(()) | Err(Signal::Break) => {}
                            Err(signal) => return Err(signal),
                        }
                        break;
                    }
                }
            }
            StatementKind::If {
                branches,
                else_branch,
            } => {
                for (condition, body) in branches {
                    if self.condition(condition, output)? {
                        return self.statement(body, output);
                    }
                }
                if let Some(body) = else_branch {
                    self.statement(body, output)?;
                }
            }
            StatementKind::While { condition, body } => {
                while self.condition(condition, output)? {
                    self.checkpoint(statement.span)?;
                    match self.statement(body, output) {
                        Ok(()) | Err(Signal::Continue) => {}
                        Err(Signal::Break) => break,
                        Err(signal) => return Err(signal),
                    }
                }
            }
            StatementKind::For {
                initializer,
                condition,
                increment,
                body,
            } => {
                let previous =
                    self.enter_scope(self.environments.cursor.current, statement.span)?;
                let result = (|| {
                    self.expressions(initializer, output)?;
                    if let Some(result) =
                        self.integer_loop(condition, increment, body, statement.span)
                    {
                        return result;
                    }
                    if let Some(result) =
                        self.float_loop(condition, increment, body, statement.span)
                    {
                        return result;
                    }
                    if let Some(result) =
                        self.numeric_call_loop(condition, increment, body, statement.span, output)
                    {
                        return result;
                    }
                    if let Some(result) =
                        self.dictionary_loop(condition, increment, body, statement.span)
                    {
                        return result;
                    }
                    loop {
                        self.checkpoint(statement.span)?;
                        if let Some(value) = self.expressions(condition, output)?
                            && !self.operation(ops::boolean(value), statement.span)?
                        {
                            break;
                        }
                        match self.statement(body, output) {
                            Ok(()) | Err(Signal::Continue) => {}
                            Err(Signal::Break) => break,
                            Err(signal) => return Err(signal),
                        }
                        self.expressions(increment, output)?;
                    }
                    Ok(())
                })();
                self.environments.leave(previous);
                result?;
            }
            StatementKind::Foreach {
                iterable,
                key,
                value,
                body,
            } => {
                let entries: Vec<_> = match self.evaluate(iterable, output)? {
                    Value::List(items) => items
                        .into_iter()
                        .enumerate()
                        .map(|(index, value)| (Value::Int(index as i64), value))
                        .collect(),
                    Value::Map(entries) => entries
                        .into_iter()
                        .map(|(key, value)| (key.value(), value))
                        .collect(),
                    _ => return self.fail("foreach requires a list or map", iterable.span),
                };
                let previous =
                    self.enter_scope(self.environments.cursor.current, statement.span)?;
                let result = (|| {
                    if let Some(result) =
                        self.integer_foreach(&entries, key.as_ref(), value, body, statement.span)
                    {
                        return result;
                    }
                    for (entry_key, entry_value) in entries {
                        self.checkpoint(statement.span)?;
                        let scope = self
                            .environments
                            .scope_mut(self.environments.cursor.current);
                        if let Some(key) = key {
                            scope.variables.insert(key.name.clone(), entry_key);
                        }
                        scope.variables.insert(value.name.clone(), entry_value);
                        match self.statement(body, output) {
                            Ok(()) | Err(Signal::Continue) => {}
                            Err(Signal::Break) => break,
                            Err(signal) => return Err(signal),
                        }
                    }
                    Ok(())
                })();
                self.environments.leave(previous);
                result?;
            }
            StatementKind::Break => return Err(Signal::Break),
            StatementKind::Continue => return Err(Signal::Continue),
            StatementKind::Function(declaration) => {
                if self.constants.contains_key(&declaration.name) {
                    return self.fail(
                        format!("constant {} is already registered", declaration.name),
                        declaration.name_span,
                    );
                }
                let scope = self.environments.cursor.current;
                if self
                    .environments
                    .scope(scope)
                    .functions
                    .contains_key(&declaration.name)
                    || self
                        .environments
                        .scope(scope)
                        .constants
                        .contains_key(&declaration.name)
                {
                    return self.fail(
                        format!(
                            "function {} is already declared in this scope",
                            declaration.name
                        ),
                        declaration.name_span,
                    );
                }
                let function = self.user_function(declaration)?;
                self.environments
                    .scope_mut(scope)
                    .functions
                    .insert(declaration.name.clone(), function);
            }
            StatementKind::Return(expr) => {
                let value = if let Some(expr) = expr {
                    self.evaluate(expr, output)?
                } else {
                    Value::Null
                };
                return Err(Signal::Return(value));
            }
            StatementKind::Try {
                body,
                catches,
                finally,
            } => {
                let pending = (|| {
                    match self.block(body, output) {
                        Err(
                            signal @ (Signal::Throw(..)
                            | Signal::TypeError(_)
                            | Signal::OperationException(..)
                            | Signal::NativeException(..)),
                        ) => {
                            for catch in catches {
                                if catch.exception_type.as_ref().is_none_or(|annotation| {
                                    self.signal_matches(&signal, &annotation.name)
                                }) {
                                    let value = match &signal {
                                        Signal::Throw(value, _) => value.clone(),
                                        Signal::TypeError(error) => self.exception_value(
                                            "TypeError",
                                            error,
                                            statement.span,
                                        )?,
                                        Signal::NativeException(error, diagnostic) => self
                                            .exception_value(
                                                &error.kind,
                                                diagnostic,
                                                statement.span,
                                            )?,
                                        Signal::OperationException(kind, error) => {
                                            self.exception_value(kind, error, statement.span)?
                                        }
                                        _ => unreachable!(),
                                    };
                                    self.validate_value(&value, 0, statement.span)?;
                                    let previous = self.enter_scope(
                                        self.environments.cursor.current,
                                        statement.span,
                                    )?;
                                    self.environments
                                        .scope_mut(self.environments.cursor.current)
                                        .variables
                                        .insert(catch.binding.name.clone(), value);
                                    let result = self.statements(&catch.body.statements, output);
                                    self.environments.leave(previous);
                                    return result;
                                }
                            }
                            return Err(signal);
                        }
                        result => result?,
                    }
                    Ok(())
                })();
                if matches!(&pending, Err(Signal::Error(_) | Signal::Interrupted(_))) {
                    return pending;
                }
                if let Some(body) = finally {
                    self.block(body, output)?;
                }
                pending?;
            }
            StatementKind::Throw(expr) => {
                let value = self.evaluate(expr, output)?;
                return self.throw_value(value, expr.span);
            }
            StatementKind::Exit(expr) => {
                let code = match expr {
                    None => 0,
                    Some(expr) => match self.evaluate(expr, output)? {
                        Value::Int(code) if (0..=255).contains(&code) => code as u8,
                        _ => {
                            return self
                                .fail("exit code must be an int between 0 and 255", expr.span);
                        }
                    },
                };
                return Err(Signal::Exit(code));
            }
        }
        Ok(())
    }

    fn evaluate(&mut self, expr: &Expr, output: &mut dyn ScriptOutput) -> Result<Value> {
        match &expr.kind {
            ExprKind::Literal(literal) => {
                let value = match literal {
                    Literal::Null => Value::Null,
                    Literal::Bool(value) => Value::Bool(*value),
                    Literal::Int(value) => Value::Int(*value),
                    Literal::Float(value) => Value::Float(*value),
                    Literal::String(value) => Value::String(value.clone()),
                };
                self.validate_value(&value, 0, expr.span)?;
                Ok(value)
            }
            ExprKind::InterpolatedString(parts) => {
                let mut text = String::new();
                for part in parts {
                    self.checkpoint(part.span)?;
                    let value = self.evaluate(part, output)?;
                    let piece = match value {
                        Value::String(value) => value,
                        Value::Int(value) => value.to_string(),
                        Value::Float(value) if value.is_finite() => value.to_string(),
                        Value::Bool(value) => value.to_string(),
                        value => return Err(self.native_error(
                            NativeError::type_error(format!(
                                "string interpolation requires string, int, float, or bool; got {}",
                                value.type_name()
                            )),
                            part.span,
                        )),
                    };
                    let bytes = text
                        .len()
                        .checked_add(piece.len())
                        .and_then(|n| n.checked_add(std::mem::size_of::<Value>()));
                    if bytes.is_none_or(|bytes| {
                        self.options
                            .max_value_bytes
                            .is_some_and(|limit| bytes > limit)
                    }) {
                        return self.fail("execution value byte limit exceeded", expr.span);
                    }
                    text.try_reserve(piece.len()).map_err(|_| {
                        Signal::Error(
                            self.error("string interpolation allocation failed", expr.span),
                        )
                    })?;
                    text.push_str(&piece);
                }
                Ok(Value::String(text))
            }
            ExprKind::Variable(name) => {
                let Some((_, value)) = self.environments.lookup(name, false) else {
                    return self.fail(format!("undefined variable ${name}"), expr.span);
                };
                Ok(value.clone())
            }
            ExprKind::Identifier(name) => {
                if let Some(value) = self.constants.get(name) {
                    self.validate_value(value, 0, expr.span)?;
                    Ok(value.clone())
                } else {
                    self.function(name, expr.span)
                }
            }
            ExprKind::Function(declaration) => self.user_function(declaration),
            ExprKind::Grouped(inner) => self.evaluate(inner, output),
            ExprKind::Unary(op, operand) => {
                let value = self.evaluate(operand, output)?;
                self.operation(ops::unary(*op, value), expr.span)
            }
            ExprKind::Binary(left, op, right) => {
                if *op == BinaryOp::Concat
                    && let Some(result) =
                        self.prefixed_integer_string(left, right, expr.span, output)
                {
                    return result;
                }
                let left = self.evaluate(left, output)?;
                if matches!(op, BinaryOp::And | BinaryOp::Or) {
                    let left = self.operation(ops::boolean(left), expr.span)?;
                    if (*op == BinaryOp::And && !left) || (*op == BinaryOp::Or && left) {
                        return Ok(Value::Bool(left));
                    }
                    let right = self.evaluate(right, output)?;
                    return self
                        .operation(ops::boolean(right), expr.span)
                        .map(Value::Bool);
                }
                let right = self.evaluate(right, output)?;
                if *op == BinaryOp::In {
                    return self.membership(&left, &right, expr.span);
                }
                if *op == BinaryOp::Concat {
                    return self.concatenate_values(left, right, expr.span);
                }
                self.operation(ops::binary(*op, left, right), expr.span)
            }
            ExprKind::Slice {
                base,
                start,
                stop,
                step,
            } => self.slice(
                base,
                start.as_deref(),
                stop.as_deref(),
                step.as_deref(),
                expr.span,
                output,
            ),
            ExprKind::Comprehension {
                value,
                binding,
                iterable,
                condition,
            } => self.comprehension(
                value,
                binding,
                iterable,
                condition.as_deref(),
                expr.span,
                output,
            ),
            ExprKind::Spread(_) => self.fail(
                "spread is only valid inside lists, call arguments, or destructuring",
                expr.span,
            ),
            ExprKind::New(construction) => self.construct(construction, expr.span, output),
            ExprKind::Assignment(target, op, rhs) => {
                self.assignment(target, *op, rhs, true, output)
            }
            ExprKind::Call(callee, args) => {
                if let ExprKind::PropertyAccess(base, name) = &callee.kind {
                    return self.call_property(base, name, args, callee.span, expr.span, output);
                }
                if let ExprKind::DynamicPropertyAccess(base, name) = &callee.kind {
                    let Value::NativeObject(object) = self.evaluate(base, output)? else {
                        return self.fail("property access requires a native object", callee.span);
                    };
                    let name = self.dynamic_member_name(name, output)?;
                    return self.call_object_property(
                        &object,
                        &name,
                        args,
                        callee.span,
                        expr.span,
                        output,
                    );
                }
                let callee = self.evaluate(callee, output)?;
                self.call(callee, args, expr.span, output)
            }
            ExprKind::StaticCall {
                namespace,
                name,
                arguments,
            } => {
                let ExprKind::Identifier(namespace) = &namespace.kind else {
                    return self.fail("invalid namespace", expr.span);
                };
                let callable = if let Some(alias) = self.environments.find_alias(namespace) {
                    self.environments
                        .scope(alias.scope)
                        .functions
                        .get(name)
                        .cloned()
                        .ok_or_else(|| {
                            self.native_error(
                                NativeError::new(
                                    "ModuleError",
                                    format!("module alias {namespace} has no function {name}"),
                                ),
                                expr.span,
                            )
                        })?
                } else {
                    self.function(&format!("{namespace}::{name}"), expr.span)?
                };
                self.call(callable, arguments, expr.span, output)
            }
            ExprKind::PropertyAccess(base, name) => {
                let Value::NativeObject(object) = self.evaluate(base, output)? else {
                    return self.fail("property access requires a native object", expr.span);
                };
                let value = self.object_property(&object, name, expr.span)?;
                self.validate_value(&value, 0, expr.span)?;
                Ok(value)
            }
            ExprKind::DynamicPropertyAccess(base, name) => {
                let Value::NativeObject(object) = self.evaluate(base, output)? else {
                    return self.fail("property access requires a native object", expr.span);
                };
                let name = self.dynamic_member_name(name, output)?;
                let value = self.object_property(&object, &name, expr.span)?;
                self.validate_value(&value, 0, expr.span)?;
                Ok(value)
            }
            ExprKind::IndexAccess(base, index) => {
                if let Some(result) = self.literal_index_read(base, index, expr.span) {
                    return result;
                }
                if borrowable(expr) {
                    let place = self.place(expr, output)?;
                    return self.read_place(&place, expr.span);
                }
                let base = self.evaluate(base, output)?;
                let index = self.evaluate(index, output)?;
                self.operation(ops::index(&base, &index), expr.span)
            }
            ExprKind::AppendAccess(_) => {
                self.fail("cannot read from a list append target", expr.span)
            }
            ExprKind::List(items) => self
                .expanded_values(items, expr.span, output)
                .map(Value::list),
            ExprKind::Map(entries) => self.map_literal(entries, expr.span, output),
        }
    }

    fn function(&self, name: &str, span: Span) -> Result<Value> {
        let Some((_, value)) = self.environments.lookup(name, true) else {
            // Isolated modules have no caller/global lexical parent. Only host
            // native registrations remain visible across that boundary.
            if let Some(value @ Value::Callable(callable)) =
                self.environments.scope(0).functions.get(name)
                && matches!(callable.0.as_ref(), Function::Native { .. })
            {
                return Ok(value.clone());
            }
            return self.fail(
                format!("undefined function {name} (or unregistered constant)"),
                span,
            );
        };
        Ok(value.clone())
    }

    fn validate_function(&self, declaration: &scr_ast::FunctionDeclaration) -> Result<()> {
        let mut names = std::collections::HashSet::new();
        let mut optional = false;
        for (index, parameter) in declaration.parameters.iter().enumerate() {
            if parameter.binding.name == "this" {
                return self.fail("$this is reserved for method receivers", parameter.span);
            }
            if !names.insert(&parameter.binding.name) {
                return self.fail("duplicate parameter name", parameter.span);
            }
            if parameter.variadic {
                if parameter.default.is_some() || index + 1 != declaration.parameters.len() {
                    return self.fail(
                        "variadic parameter must be last and cannot have a default",
                        parameter.span,
                    );
                }
            } else if parameter.default.is_some() {
                optional = true;
            } else if optional {
                return self.fail(
                    "required parameters must precede default parameters",
                    parameter.span,
                );
            }
        }
        Ok(())
    }

    fn user_function(&mut self, declaration: &scr_ast::FunctionDeclaration) -> Result<Value> {
        self.validate_function(declaration)?;
        self.environments.capture();
        let declaration = Rc::new(value::UserDeclaration::new(declaration.clone()));
        let _ = declaration
            .access_class
            .set(self.execution.member_access.clone());
        let function = Rc::new(Function::User {
            declaration,
            receiver: None,
            environment: self.environments.cursor.current,
            owner: self.identity.clone(),
            source: self.execution.source.clone(),
        });
        self.environments.track_function(&function);
        Ok(Value::Callable(Callable(function)))
    }

    fn call(
        &mut self,
        callee: Value,
        args: &[Expr],
        span: Span,
        output: &mut dyn ScriptOutput,
    ) -> Result<Value> {
        let Value::Callable(callable) = callee else {
            return self.fail("call requires a callable value", span);
        };
        let values = self.evaluate_arguments(args, span, output)?;
        self.call_captured_callable(callable, values, span, output)
    }

    fn call_callable(
        &mut self,
        callable: Callable,
        values: Vec<Value>,
        span: Span,
        output: &mut dyn ScriptOutput,
    ) -> Result<Value> {
        self.call_function(callable.0.as_ref(), values, span, output)
    }

    #[inline(always)]
    fn call_captured_callable(
        &mut self,
        callable: Callable,
        mut values: Vec<Value>,
        span: Span,
        output: &mut dyn ScriptOutput,
    ) -> Result<Value> {
        if matches!(callable.0.as_ref(), Function::User { environment, receiver: None, .. } if *environment != 0)
            && let Some(result) = self.captured_call(callable.0.as_ref(), &values, span)
        {
            values.clear();
            #[cfg(not(test))]
            let reuse = true;
            #[cfg(test)]
            let reuse = !self.disable_call_reuse;
            if reuse
                && (1..=MAX_ARGUMENT_CAPACITY).contains(&values.capacity())
                && self.execution.argument_buffers.len() < MAX_ARGUMENT_BUFFERS
            {
                self.execution.argument_buffers.push(values);
            }
            return result;
        }
        self.call_function(callable.0.as_ref(), values, span, output)
    }

    fn take_argument_buffer(&mut self) -> Vec<Value> {
        #[cfg(test)]
        if self.disable_call_reuse {
            return Vec::new();
        }
        self.execution.argument_buffers.pop().unwrap_or_default()
    }

    fn call_function(
        &mut self,
        function: &Function,
        values: Vec<Value>,
        span: Span,
        output: &mut dyn ScriptOutput,
    ) -> Result<Value> {
        self.call_function_with_initialization(function, values, span, output, None, None)
    }

    fn call_function_with_initialization(
        &mut self,
        function: &Function,
        mut values: Vec<Value>,
        span: Span,
        output: &mut dyn ScriptOutput,
        initialization: Option<std::rc::Weak<dyn NativeObject>>,
        positions: Option<&[Option<usize>]>,
    ) -> Result<Value> {
        let access = match function {
            Function::User { declaration, .. } => declaration.access_class.get().cloned().flatten(),
            Function::Native { .. } => None,
        };
        let previous_access = std::mem::replace(&mut self.execution.member_access, access);
        let previous_initialization =
            std::mem::replace(&mut self.execution.readonly_initialization, initialization);
        let result = self.call_function_inner(function, &mut values, span, output, positions);
        self.execution.member_access = previous_access;
        self.execution.readonly_initialization = previous_initialization;
        self.recycle_arguments(values);
        result
    }

    fn recycle_arguments(&mut self, mut values: Vec<Value>) {
        // Never retain argument values/roots. Suspended callers keep ownership
        // of their own buffers through recursive or reentrant calls.
        values.clear();
        #[cfg(not(test))]
        let reuse = true;
        #[cfg(test)]
        let reuse = !self.disable_call_reuse;
        if reuse
            && (1..=MAX_ARGUMENT_CAPACITY).contains(&values.capacity())
            && self.execution.argument_buffers.len() < MAX_ARGUMENT_BUFFERS
        {
            self.execution.argument_buffers.push(values);
        }
    }

    fn enter_call_frame(&mut self, function: &Function, span: Span) -> Result<()> {
        if self.execution.stack.len().saturating_sub(1)
            >= self.options.recursion_limit.min(MAX_RECURSION_LIMIT)
        {
            return self.fail("maximum call depth exceeded", span);
        }
        let frame = error::ActiveFrame::call(function, span, self.execution.source.clone());
        #[cfg(test)]
        let frame = if self.disable_call_reuse {
            frame.snapshot().into()
        } else {
            frame
        };
        self.execution.stack.push(frame);
        Ok(())
    }

    fn call_function_inner(
        &mut self,
        function: &Function,
        values: &mut Vec<Value>,
        span: Span,
        output: &mut dyn ScriptOutput,
        positions: Option<&[Option<usize>]>,
    ) -> Result<Value> {
        self.enter_call_frame(function, span)?;
        let result = match function {
            Function::Native { name, function } if function.is_reentrant() => {
                let mut context = InvocationContext {
                    runtime: self,
                    output,
                    span,
                };
                function
                    .invoke_reentrant(name, &mut context, values)
                    .map_err(|error| error.signal)
            }
            Function::Native { name, function } => {
                let integer = if self.options.max_value_bytes.is_none() {
                    function.integer_string_input(values)
                } else {
                    None
                };
                #[cfg(test)]
                let integer = if self.disable_integer_string_calls {
                    None
                } else {
                    integer
                };
                if let Some(integer) = integer {
                    #[cfg(test)]
                    {
                        self.integer_string_calls_executed += 1;
                    }
                    native::format_integer(integer, self.options.interrupt_flag.as_deref())
                        .map_err(|error| self.native_error(error, span))
                } else {
                    let settings = &mut self.options.context;
                    let mut context = RuntimeContext {
                        working_directory: &mut settings.working_directory,
                        script_path: settings.script_path.as_deref(),
                        cli_arguments: &settings.cli_arguments,
                        environment: &mut settings.environment,
                        permissions: &settings.permissions,
                        cancellation: self.options.interrupt_flag.clone(),
                        runtime_identity: Some(self.identity.clone()),
                        call_span: span,
                        max_value_bytes: self.options.max_value_bytes,
                        output,
                        input: self
                            .input_stream
                            .get_or_insert_with(|| {
                                Box::new(std::io::BufReader::new(std::io::stdin()))
                            })
                            .as_mut(),
                        error: self
                            .error_stream
                            .get_or_insert_with(|| Box::new(std::io::stderr()))
                            .as_mut(),
                    };
                    function
                        .invoke(name, &mut context, values)
                        .map_err(|error| self.native_error(error, span))
                }
            }
            Function::User {
                declaration,
                environment,
                owner,
                source,
                receiver,
            } => {
                if !Rc::ptr_eq(owner, &self.identity) {
                    self.execution.stack.pop();
                    return self.fail("user callable belongs to a different runtime", span);
                }
                let required = declaration.required;
                let variadic = declaration.variadic;
                let maximum = declaration.parameters.len();
                if positions.is_none()
                    && (values.len() < required || (!variadic && values.len() > maximum))
                {
                    let expected = if variadic {
                        format!("at least {required} arguments")
                    } else if required != maximum {
                        format!("between {required} and {maximum} arguments")
                    } else {
                        format!("{required} arguments")
                    };
                    let error = self.error(
                        format!(
                            "TypeError: {}() expects {}, got {}",
                            declaration.name,
                            expected,
                            values.len()
                        ),
                        span,
                    );
                    self.execution.stack.pop();
                    return Err(Signal::TypeError(error));
                }
                let caller_source = self.execution.source.clone();
                self.execution.source = source.clone();
                let reuse_parameters = positions.is_none()
                    && receiver.is_none()
                    && self.options.max_value_bytes.is_none()
                    && self.can_reuse_numeric_parameter_scope(declaration, values);
                if reuse_parameters
                    && self.options.max_scopes.is_none()
                    && let Some(result) = self.numeric_call_without_scopes(declaration, values)
                {
                    self.execution.source = caller_source;
                    self.execution.stack.pop();
                    return result;
                }
                // Only a warm cache selects the cheap storage path. This is a
                // storage hint, not admission: receiver/argument/capture guards
                // still run after the ordinary logical scope-limit check.
                let method_scope_reuse = positions.is_none()
                    && receiver.is_some()
                    && self.options.max_value_bytes.is_none();
                #[cfg(test)]
                let method_scope_reuse = method_scope_reuse
                    && !self.disable_empty_method_scopes
                    && !self.environments.disable_empty_reuse
                    && !self.environments.disable_parameter_reuse;
                let reuse_method_parameters = method_scope_reuse
                    && matches!(
                        declaration.special_call.get(),
                        Some(Some(value::SpecialCall::Method(_)))
                    );
                let parameter_scope = if reuse_parameters || reuse_method_parameters {
                    self.enter_empty_scope(*environment, span)
                } else {
                    self.enter_scope(*environment, span)
                };
                let previous = match parameter_scope {
                    Ok(previous) => previous,
                    Err(error) => {
                        self.execution.source = caller_source;
                        self.execution.stack.pop();
                        return Err(error);
                    }
                };
                self.environments
                    .scope_mut(self.environments.cursor.current)
                    .function_boundary = true;
                let mut empty_method_parameters = false;
                #[cfg(test)]
                if reuse_method_parameters {
                    self.method_parameter_scopes_reused += 1;
                }
                let result = (|| {
                    #[cfg(test)]
                    if reuse_parameters {
                        self.numeric_parameter_scopes_reused += 1;
                    }
                    if let Some(receiver) = receiver.as_ref().filter(|_| positions.is_none())
                        && let Some(result) = self.method_call(declaration, receiver, values)
                    {
                        // A completed admission (including a returned error)
                        // proves no parameter bindings/captures were created.
                        // Declined plans keep the general cleanup below.
                        empty_method_parameters = method_scope_reuse;
                        return result;
                    }
                    if positions.is_none()
                        && receiver.is_none()
                        && self.options.max_value_bytes.is_none()
                    {
                        if let Some(result) = self.numeric_call(declaration, values) {
                            return result;
                        }
                        if let Some(result) = self.prepared_call(function, declaration, values) {
                            return result;
                        }
                        if *environment == 0
                            && let Some(result) = self.compact_call(function, declaration, values)
                        {
                            return result;
                        }
                    }
                    #[cfg(not(test))]
                    let shared = true;
                    #[cfg(test)]
                    let shared = !self.disable_shared_parameter_names;
                    if let Some(receiver) = receiver {
                        let variables = &mut self
                            .environments
                            .scope_mut(self.environments.cursor.current)
                            .variables;
                        if shared {
                            variables
                                .insert_parameter(declaration.receiver_name(), receiver.clone());
                        } else {
                            variables.insert("this".into(), receiver.clone());
                        }
                    }
                    let mut next_argument = 0;
                    for (index, parameter) in declaration.parameters.iter().enumerate() {
                        let value = if parameter.variadic {
                            let items = if next_argument == values.len() {
                                Vec::new()
                            } else if values.capacity()
                                > (values.len() - next_argument).saturating_mul(2).max(4)
                            {
                                // A short retained tail must not keep a large
                                // argument allocation, including a pooled one.
                                values.drain(next_argument..).collect()
                            } else {
                                values.drain(..next_argument);
                                std::mem::take(values)
                            };
                            for value in &items {
                                self.annotation(
                                    &parameter.annotation,
                                    value,
                                    parameter.span,
                                    false,
                                )?;
                            }
                            let value = Value::list(items);
                            self.validate_value(&value, 0, parameter.span)?;
                            value
                        } else {
                            let position =
                                positions.map_or(Some(next_argument), |positions| positions[index]);
                            let value = if let Some(value) =
                                position.and_then(|position| values.get_mut(position))
                            {
                                next_argument += 1;
                                std::mem::replace(value, Value::Null)
                            } else {
                                let initialization = self.execution.readonly_initialization.take();
                                let value = self.evaluate(
                                    parameter.default.as_ref().expect("validated arity"),
                                    output,
                                );
                                self.execution.readonly_initialization = initialization;
                                value?
                            };
                            self.annotation(&parameter.annotation, &value, parameter.span, false)?;
                            value
                        };
                        let variables = &mut self
                            .environments
                            .scope_mut(self.environments.cursor.current)
                            .variables;
                        let name = if shared {
                            declaration.parameter_name(index)
                        } else {
                            None
                        };
                        if let Some(name) = name {
                            variables.insert_parameter(name, value);
                        } else {
                            variables.insert(parameter.binding.name.clone(), value);
                        }
                    }
                    let value = match self.block(&declaration.body, output) {
                        Ok(()) => Value::Null,
                        Err(Signal::Return(value)) => value,
                        Err(Signal::Break | Signal::Continue) => {
                            return self.fail("loop control cannot escape a function", span);
                        }
                        Err(signal) => return Err(signal),
                    };
                    self.annotation(
                        &declaration.return_type,
                        &value,
                        declaration.name_span,
                        true,
                    )?;
                    Ok(value)
                })();
                if reuse_parameters || empty_method_parameters {
                    #[cfg(test)]
                    if empty_method_parameters {
                        self.empty_method_parameter_scopes_released += 1;
                    }
                    self.environments
                        .scope_mut(self.environments.cursor.current)
                        .function_boundary = false;
                    self.environments.leave_empty(previous);
                } else {
                    self.environments.leave_parameter(previous);
                }
                self.execution.source = caller_source;
                result
            }
        };
        self.execution.stack.pop();
        if self.options.max_value_bytes.is_some() {
            let value = result?;
            self.validate_value(&value, 0, span)?;
            Ok(value)
        } else {
            result
        }
    }

    fn annotation(
        &self,
        annotation: &Option<TypeAnnotation>,
        value: &Value,
        span: Span,
        returning: bool,
    ) -> Result<()> {
        if let Some(annotation) = annotation {
            #[cfg(not(test))]
            let fast = true;
            #[cfg(test)]
            let fast = !self.disable_primitive_annotations;
            // These exact names cannot be declared as classes/interfaces.
            // Native objects, qualified names, and mismatches still use normal
            // resolution, including its downcasts and diagnostic ordering.
            if fast
                && (matches!(
                    (annotation.name.as_str(), value),
                    ("int", Value::Int(_))
                        | ("float", Value::Float(_))
                        | ("string", Value::String(_))
                        | ("bytes", Value::Bytes(_))
                        | ("bool", Value::Bool(_))
                        | ("list", Value::List(_))
                        | ("map", Value::Map(_))
                        | ("callable", Value::Callable(_))
                ) || (returning && annotation.name == "void" && matches!(value, Value::Null)))
            {
                return Ok(());
            }
            let (namespace, name) = annotation
                .name
                .split_once("::")
                .map_or((None, annotation.name.as_str()), |(ns, name)| {
                    (Some(ns), name)
                });
            let instance = if let Value::NativeObject(object) = value {
                object
                    .as_any()
                    .and_then(|o| o.downcast_ref::<objects::ScriptObject>())
            } else {
                None
            };
            let matches = if let Some(class) = self.class(namespace, name) {
                instance.is_some_and(|instance| {
                    (instance.class.is_a(&class)
                        || (class.is_interface
                            && instance
                                .class
                                .interfaces
                                .get()
                                .into_iter()
                                .flatten()
                                .any(|interface| Rc::ptr_eq(interface, &class))))
                        && Rc::ptr_eq(&instance.class.owner, &self.identity)
                })
            } else {
                instance.is_none()
                    && (annotation.name == value.type_name()
                        || (returning && annotation.name == "void" && *value == Value::Null))
            };
            if !matches {
                return Err(Signal::TypeError(self.error(
                    format!(
                        "TypeError: {} type annotation requires {}, got {}",
                        if returning { "return" } else { "argument" },
                        annotation.name,
                        value.type_name()
                    ),
                    span,
                )));
            }
        }
        Ok(())
    }

    fn place<'a>(&mut self, target: &'a Expr, output: &mut dyn ScriptOutput) -> Result<Place<'a>> {
        match &target.kind {
            ExprKind::Grouped(inner) => self.place(inner, output),
            ExprKind::Variable(name) if name == "this" => {
                self.fail("$this cannot be reassigned", target.span)
            }
            ExprKind::Variable(name) => {
                let (scope, slot) = self
                    .environments
                    .resolve_variable(name)
                    .map(|(scope, slot, _)| (scope, slot))
                    .unwrap_or((self.environments.cursor.current, usize::MAX));
                Ok(Place {
                    root: Root::Variable { scope, name, slot },
                    path: Vec::new(),
                    append: false,
                })
            }
            ExprKind::IndexAccess(base, index) => {
                let mut place = self.place(base, output)?;
                // Reading the base rejects implicit creation of indexed variables.
                self.check_place(&place, base.span)?;
                place.path.push(self.evaluate(index, output)?);
                Ok(place)
            }
            ExprKind::AppendAccess(base) => {
                let mut place = self.place(base, output)?;
                let is_list = match self.variable_ref(&place, base.span)? {
                    Some(value) => matches!(value, Value::List(_)),
                    None => matches!(self.read_place(&place, base.span)?, Value::List(_)),
                };
                if !is_list {
                    return self.operation(
                        Err(ops::Error::Type("list append requires a list")),
                        target.span,
                    );
                }
                place.append = true;
                Ok(place)
            }
            ExprKind::PropertyAccess(base, name) => {
                let Value::NativeObject(object) = self.evaluate(base, output)? else {
                    return self.fail("property assignment requires a native object", target.span);
                };
                Ok(Place {
                    root: Root::Property {
                        object,
                        name: Cow::Borrowed(name),
                    },
                    path: Vec::new(),
                    append: false,
                })
            }
            ExprKind::DynamicPropertyAccess(base, name) => {
                let Value::NativeObject(object) = self.evaluate(base, output)? else {
                    return self.fail("property assignment requires a native object", target.span);
                };
                let name = self.dynamic_member_name(name, output)?;
                Ok(Place {
                    root: Root::Property {
                        object,
                        name: Cow::Owned(name),
                    },
                    path: Vec::new(),
                    append: false,
                })
            }
            _ => self.fail("invalid assignment target", target.span),
        }
    }

    fn variable_ref<'a>(&'a self, place: &Place<'_>, span: Span) -> Result<Option<&'a Value>> {
        let Root::Variable { scope, name, slot } = &place.root else {
            return Ok(None);
        };
        let mut value = self
            .environments
            .scope(*scope)
            .variables
            .get_slot(*slot, name)
            .ok_or_else(|| {
                Signal::Error(self.error(format!("undefined variable ${name}"), span))
            })?;
        for (depth, key) in place.path.iter().enumerate() {
            if depth == 0
                && let Value::Map(entries) = value
            {
                if !map_index::eligible_size(entries.len()) {
                    value = self.operation(ops::index_ref(value, key), span)?;
                    continue;
                }
                if let Some(position) = self
                    .map_indexes
                    .borrow_mut()
                    .position(*scope, name, entries, key, true)
                {
                    value = &entries[position].1;
                    continue;
                }
            }
            value = self.operation(ops::index_ref(value, key), span)?;
        }
        Ok(Some(value))
    }
    fn check_place(&self, place: &Place<'_>, span: Span) -> Result<()> {
        if self.variable_ref(place, span)?.is_none() {
            self.read_place(place, span)?;
        }
        Ok(())
    }
    fn read_place(&self, place: &Place<'_>, span: Span) -> Result<Value> {
        if let Some(value) = self.variable_ref(place, span)? {
            return Ok(value.clone());
        }
        let Root::Property { object, name } = &place.root else {
            unreachable!()
        };
        let owned = self.object_field(object, name, span)?;
        self.checked(owned.validate(), span)?;
        let mut value = &owned;
        for key in &place.path {
            value = self.operation(ops::index_ref(value, key), span)?;
        }
        Ok(value.clone())
    }
    #[inline]
    fn validate_value(&self, value: &Value, depth: usize, span: Span) -> Result<()> {
        if depth > MAX_VALUE_DEPTH {
            return self.fail("value nesting exceeds 128 levels", span);
        }
        if self.options.max_value_bytes.is_none() && depth == 0 {
            return self.checked(value.validate(), span);
        }
        self.checked(value.measure(depth, self.options.max_value_bytes), span)
            .map(|_| ())
    }
    fn enter_scope(&mut self, parent: usize, span: Span) -> Result<usize> {
        if self
            .options
            .max_scopes
            .is_some_and(|limit| self.environments.live >= limit)
        {
            self.collect_garbage();
        }
        if self
            .options
            .max_scopes
            .is_some_and(|limit| self.environments.live >= limit)
        {
            return Err(Signal::Interrupted(
                self.error("execution scope limit exceeded", span),
            ));
        }
        Ok(self.environments.enter(parent))
    }
    #[inline]
    fn enter_empty_scope(&mut self, parent: usize, span: Span) -> Result<usize> {
        if self
            .options
            .max_scopes
            .is_some_and(|limit| self.environments.live >= limit)
        {
            self.collect_garbage();
        }
        if self
            .options
            .max_scopes
            .is_some_and(|limit| self.environments.live >= limit)
        {
            return Err(Signal::Interrupted(
                self.error("execution scope limit exceeded", span),
            ));
        }
        Ok(self.environments.enter_empty(parent))
    }
    // Non-reentrant natives have host services but no access to script bindings
    // or InvocationContext. They can perform I/O, throw, and cancel; all of that
    // still happens before the append commits. Never infer this from a name:
    // script replacements, module aliases, and callbacks keep the snapshot path.
    fn append_safe(&self, expression: &Expr) -> bool {
        let native = |name: &str| {
            matches!(self.function(name, expression.span),
                Ok(Value::Callable(callable))
                if matches!(callable.0.as_ref(), Function::Native { function, .. }
                    if !function.is_reentrant()))
        };
        match &expression.kind {
            ExprKind::Grouped(inner) | ExprKind::Unary(_, inner) => self.append_safe(inner),
            ExprKind::Binary(left, _, right) => self.append_safe(left) && self.append_safe(right),
            ExprKind::Call(callee, arguments) => {
                matches!(&callee.kind, ExprKind::Identifier(name) if native(name))
                    && arguments.iter().all(|argument| self.append_safe(argument))
            }
            ExprKind::StaticCall {
                namespace,
                name,
                arguments,
            } => {
                matches!(&namespace.kind, ExprKind::Identifier(namespace)
                    if self.environments.find_alias(namespace).is_none()
                        && native(&format!("{namespace}::{name}")))
                    && arguments.iter().all(|argument| self.append_safe(argument))
            }
            _ => pure(expression),
        }
    }

    fn assignment(
        &mut self,
        target: &Expr,
        op: AssignmentOp,
        rhs: &Expr,
        retain: bool,
        output: &mut dyn ScriptOutput,
    ) -> Result<Value> {
        if matches!(
            target.kind,
            ExprKind::IndexAccess(..) | ExprKind::Grouped(_)
        ) && let Some(result) = self.literal_index_assignment(target, op, rhs, retain, output)
        {
            return result;
        }
        if let ExprKind::List(items) = &target.kind {
            return self.destructure(items, op, rhs, retain, target.span, output);
        }
        let place = self.place(target, output)?;
        if place.append && op != AssignmentOp::Assign {
            return self.fail(
                "list append requires plain assignment with '='",
                target.span,
            );
        }
        // Only discarded assignments whose suffix cannot write script bindings
        // may reuse a variable's buffer. Reentrant/user calls need a snapshot.
        if !retain
            && place.path.is_empty()
            && !place.append
            && let Root::Variable { scope, name, slot } = &place.root
        {
            let append = match op {
                AssignmentOp::Concat => Some((rhs, target.span)),
                AssignmentOp::Assign => self_concat_suffix(rhs, name),
                _ => None,
            };
            if let Some((suffix, span)) = append.filter(|(suffix, _)| {
                matches!(
                    self.environments
                        .scope(*scope)
                        .variables
                        .get_slot(*slot, name),
                    Some(Value::String(_))
                ) && self.append_safe(suffix)
            }) {
                // Own the suffix before mutation, including reads of the
                // destination itself or of independent string copies.
                let value = self.evaluate(suffix, output)?;
                let Value::String(suffix) = value else {
                    return self.operation(
                        Err(ops::Error::Type(
                            "concatenation requires two strings; use str(value)",
                        )),
                        span,
                    );
                };
                let Value::String(text) = self
                    .environments
                    .scope(*scope)
                    .variables
                    .get_slot(*slot, name)
                    .unwrap()
                else {
                    unreachable!()
                };
                let length = text
                    .len()
                    .checked_add(suffix.len())
                    .and_then(|n| n.checked_add(std::mem::size_of::<Value>()))
                    .ok_or_else(|| {
                        let message = if op == AssignmentOp::Concat {
                            "string size overflow"
                        } else if self.options.max_value_bytes.is_some() {
                            "execution value byte limit exceeded"
                        } else {
                            "string allocation failed"
                        };
                        Signal::Error(self.error(message, span))
                    })?;
                if self
                    .options
                    .max_value_bytes
                    .is_some_and(|limit| length > limit)
                {
                    return self.fail("execution value byte limit exceeded", span);
                }
                let Value::String(text) = self
                    .environments
                    .scope_mut(*scope)
                    .variables
                    .get_slot_mut(*slot, name)
                    .unwrap()
                else {
                    unreachable!()
                };
                text.try_reserve(suffix.len())
                    .map_err(|_| Signal::Error(self.error("string allocation failed", span)))?;
                let Value::String(text) = self
                    .environments
                    .scope_mut(*scope)
                    .variables
                    .get_slot_mut(*slot, name)
                    .unwrap()
                else {
                    unreachable!()
                };
                text.push_str(&suffix);
                return Ok(Value::Null);
            }
        }
        let old = if op == AssignmentOp::Assign {
            None
        } else {
            Some(self.read_place(&place, target.span)?)
        };
        let mut value = self.evaluate(rhs, output)?;
        if let Some(old) = old {
            let binary = match op {
                AssignmentOp::Add => BinaryOp::Add,
                AssignmentOp::Subtract => BinaryOp::Subtract,
                AssignmentOp::Multiply => BinaryOp::Multiply,
                AssignmentOp::Divide => BinaryOp::Divide,
                AssignmentOp::Concat => BinaryOp::Concat,
                AssignmentOp::Assign => unreachable!(),
            };
            value = self.operation(ops::binary(binary, old, value), target.span)?;
        }
        if retain {
            self.write_place(&place, value.clone(), target.span)?;
            Ok(value)
        } else {
            self.write_place(&place, value, target.span)?;
            Ok(Value::Null)
        }
    }
    fn write_place(&mut self, place: &Place<'_>, replacement: Value, span: Span) -> Result<()> {
        self.validate_value(
            &replacement,
            place.path.len() + usize::from(place.append),
            span,
        )?;
        match &place.root {
            Root::Variable { scope, name, slot } => {
                if place.path.is_empty() && !place.append {
                    self.map_indexes.get_mut().invalidate(*scope, name);
                    let variables = &mut self.environments.scope_mut(*scope).variables;
                    if let Some(value) = variables.get_slot_mut(*slot, name) {
                        *value = replacement;
                    } else {
                        variables.insert((*name).into(), replacement);
                    }
                    return Ok(());
                }
                let hint = place.path.first().and_then(|key| {
                    let Value::Map(entries) = self
                        .environments
                        .scope(*scope)
                        .variables
                        .get_slot(*slot, name)?
                    else {
                        return None;
                    };
                    if !map_index::eligible_size(entries.len()) {
                        return None;
                    }
                    self.map_indexes
                        .borrow_mut()
                        .position(*scope, name, entries, key, false)
                });
                if self.options.max_value_bytes.is_some() {
                    // The explicitly configured budget uses a transactional candidate.
                    let mut value = self
                        .environments
                        .scope(*scope)
                        .variables
                        .get_slot(*slot, name)
                        .unwrap()
                        .clone();
                    self.operation(
                        ops::set_index_with_hint(
                            &mut value,
                            &place.path,
                            replacement,
                            place.append,
                            hint,
                        ),
                        span,
                    )?;
                    self.validate_value(&value, 0, span)?;
                    *self
                        .environments
                        .scope_mut(*scope)
                        .variables
                        .get_slot_mut(*slot, name)
                        .unwrap() = value;
                    return Ok(());
                }
                let result = ops::set_index_with_hint(
                    self.environments
                        .scope_mut(*scope)
                        .variables
                        .get_slot_mut(*slot, name)
                        .unwrap(),
                    &place.path,
                    replacement,
                    place.append,
                    hint,
                );
                self.operation(result, span)
            }
            Root::Property { object, name } => {
                if place.path.is_empty() && !place.append {
                    return self.set_object_field(object, name, replacement, span);
                }
                let mut value = self.object_field(object, name, span)?;
                self.operation(
                    ops::set_index(&mut value, &place.path, replacement, place.append),
                    span,
                )?;
                self.validate_value(&value, 0, span)?;
                self.set_object_field(object, name, value, span)
            }
        }
    }
}

#[cfg(test)]
mod tests;

fn pure(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Literal(_) | ExprKind::Variable(_) => true,
        ExprKind::Grouped(e) | ExprKind::Unary(_, e) => pure(e),
        ExprKind::Binary(a, _, b) => pure(a) && pure(b),
        ExprKind::IndexAccess(a, b) => borrowable(a) && pure(b),
        _ => false,
    }
}
fn borrowable(expr: &Expr) -> bool {
    match &expr.kind {
        ExprKind::Variable(_) => true,
        ExprKind::Grouped(e) => borrowable(e),
        ExprKind::IndexAccess(a, b) => borrowable(a) && pure(b),
        _ => false,
    }
}

// Parentheses do not alter evaluation. Restrict the prefix to exactly the same
// variable: flattening chains or inspecting properties could change snapshots,
// intermediate value budgets, error spans, or user-code evaluation order.
fn self_concat_suffix<'a>(rhs: &'a Expr, name: &str) -> Option<(&'a Expr, Span)> {
    fn ungroup(mut expr: &Expr) -> &Expr {
        while let ExprKind::Grouped(inner) = &expr.kind {
            expr = inner;
        }
        expr
    }
    let concat = ungroup(rhs);
    let ExprKind::Binary(left, BinaryOp::Concat, suffix) = &concat.kind else {
        return None;
    };
    if matches!(&ungroup(left).kind, ExprKind::Variable(prefix) if prefix == name) {
        Some((suffix, concat.span))
    } else {
        None
    }
}

#[cfg(test)]
mod integer_string_tests;

mod prefixed_integer;

mod dictionary_loop;

mod integer_foreach;
