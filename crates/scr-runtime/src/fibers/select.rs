//! Conservative eligibility for a retained immutable callable. Unknown is owned.
use super::*;
use crate::{InvocationContext, value::Function};
use scr_ast::{Block, Expr, ExprKind, Statement, StatementKind};

struct Dependency {
    name: String,
    namespace: Option<String>,
    function: Rc<Function>,
}
pub(super) struct Proof {
    target: Value,
    dependencies: Vec<Dependency>,
}

impl Proof {
    pub(super) fn prepare(runtime: &Runtime, target: &Value) -> Option<Self> {
        let Value::Callable(callable) = target else {
            return None;
        };
        let Function::User {
            declaration,
            receiver: None,
            environment: 0,
            owner,
            ..
        } = callable.0.as_ref()
        else {
            return None;
        };
        if !Rc::ptr_eq(owner, &runtime.identity) || declaration.parameters.len() > 128 {
            return None;
        }
        let mut scan = Scan {
            runtime,
            left: 2048,
            dependencies: Vec::new(),
        };
        if !declaration
            .parameters
            .iter()
            .all(|p| p.default.as_ref().is_none_or(|e| scan.expr(e, 0)))
            || !scan.block(&declaration.body, 0)
        {
            return None;
        }
        Some(Self {
            target: target.clone(),
            dependencies: scan.dependencies,
        })
    }
    pub(super) fn valid(&self, runtime: &Runtime) -> bool {
        let Value::Callable(target) = &self.target else {
            unreachable!()
        };
        let Function::User { owner, .. } = target.0.as_ref() else {
            unreachable!()
        };
        Rc::ptr_eq(owner,&runtime.identity) && self.dependencies.iter().all(|d| {
            if d.namespace.as_ref().is_some_and(|n|runtime.environments.scope(0).aliases.contains_key(n))
                || runtime.environments.scope(0).constants.contains_key(&d.name) || runtime.constants.contains_key(&d.name) {return false;}
            matches!(runtime.get_callable(&d.name),Some(Value::Callable(ref f)) if Rc::ptr_eq(&f.0,&d.function))
        })
    }
    pub(super) fn invoke(
        &self,
        context: &mut InvocationContext<'_>,
        root: &Permit,
        args: &[Value],
    ) -> InvocationResult {
        // The proof excludes suspension. Keep the world and all merged peer
        // roots at the caller; no controller can observe an intermediate state.
        let mut frame = Frame::new(context.runtime, root);
        let result = InvocationContext {
            runtime: frame.runtime,
            output: context.output,
            span: context.span,
        }
        .invoke(self.target.clone(), args);
        let result = if result.is_ok() {
            context
                .output
                .check()
                .map_err(|e| InvocationError {
                    signal: frame.runtime.native_error(e, context.span),
                })
                .and(result)
        } else {
            result
        };
        frame.completed = true;
        drop(frame);
        result
    }
}

struct Scan<'a> {
    runtime: &'a Runtime,
    left: usize,
    dependencies: Vec<Dependency>,
}
impl Scan<'_> {
    fn step(&mut self, depth: usize) -> bool {
        if depth > 64
            || self.left == 0
            || self
                .runtime
                .options
                .interrupt_flag
                .as_ref()
                .is_some_and(|f| f.load(std::sync::atomic::Ordering::Relaxed))
        {
            return false;
        }
        self.left -= 1;
        true
    }
    fn block(&mut self, block: &Block, depth: usize) -> bool {
        self.step(depth)
            && block
                .statements
                .iter()
                .all(|s| self.statement(s, depth + 1))
    }
    fn statement(&mut self, s: &Statement, depth: usize) -> bool {
        if !self.step(depth) {
            return false;
        }
        match &s.kind {
            StatementKind::Expression(e) => self.expr(e, depth + 1),
            StatementKind::Echo(e) => matches!(e.kind, ExprKind::Literal(_)),
            StatementKind::Block(b) => self.block(b, depth + 1),
            StatementKind::Return(e) | StatementKind::Exit(e) => {
                e.as_ref().is_none_or(|e| self.expr(e, depth + 1))
            }
            StatementKind::If {
                branches,
                else_branch,
            } => {
                branches
                    .iter()
                    .all(|(e, s)| self.expr(e, depth + 1) && self.statement(s, depth + 1))
                    && else_branch
                        .as_ref()
                        .is_none_or(|s| self.statement(s, depth + 1))
            }
            StatementKind::While { condition, body } => {
                self.expr(condition, depth + 1) && self.statement(body, depth + 1)
            }
            StatementKind::For {
                initializer,
                condition,
                increment,
                body,
            } => {
                initializer
                    .iter()
                    .chain(condition)
                    .chain(increment)
                    .all(|e| self.expr(e, depth + 1))
                    && self.statement(body, depth + 1)
            }
            StatementKind::Break | StatementKind::Continue => true,
            _ => false,
        }
    }
    fn expr(&mut self, e: &Expr, depth: usize) -> bool {
        if !self.step(depth) {
            return false;
        }
        match &e.kind {
            ExprKind::Literal(_) | ExprKind::Variable(_) => true,
            ExprKind::Grouped(e) | ExprKind::Unary(_, e) => self.expr(e, depth + 1),
            ExprKind::Binary(a, _, b) => self.expr(a, depth + 1) && self.expr(b, depth + 1),
            // List/map indexing has no callback hooks. Both operands must still
            // prove non-suspending, including every native dependency they use.
            ExprKind::IndexAccess(base, index) => {
                self.expr(base, depth + 1) && self.expr(index, depth + 1)
            }
            ExprKind::Assignment(a, _, b) => {
                matches!(a.kind, ExprKind::Variable(_)) && self.expr(b, depth + 1)
            }
            ExprKind::List(v) => v.iter().all(|e| self.expr(e, depth + 1)),
            ExprKind::Call(name, args) => {
                let ExprKind::Identifier(name) = &name.kind else {
                    return false;
                };
                self.native(name, None) && args.iter().all(|e| self.expr(e, depth + 1))
            }
            ExprKind::StaticCall {
                namespace,
                name,
                arguments,
            } => {
                let ExprKind::Identifier(namespace) = &namespace.kind else {
                    return false;
                };
                namespace
                    .len()
                    .checked_add(name.len())
                    .and_then(|n| n.checked_add(2))
                    .is_some_and(|n| n <= 256)
                    && self.native(&format!("{namespace}::{name}"), Some(namespace))
                    && arguments.iter().all(|e| self.expr(e, depth + 1))
            }
            _ => false,
        }
    }
    fn native(&mut self, name: &str, namespace: Option<&str>) -> bool {
        if name.len() > 256
            || self.dependencies.len() >= 16
            || namespace.is_some_and(|n| self.runtime.environments.scope(0).aliases.contains_key(n))
            || self
                .runtime
                .environments
                .scope(0)
                .constants
                .contains_key(name)
            || self.runtime.constants.contains_key(name)
        {
            return false;
        }
        let Some(Value::Callable(function)) = self.runtime.get_callable(name) else {
            return false;
        };
        if !matches!(function.0.as_ref(),Function::Native{function,..} if !function.is_reentrant())
        {
            return false;
        }
        self.dependencies.push(Dependency {
            name: name.into(),
            namespace: namespace.map(str::to_owned),
            function: function.0,
        });
        true
    }
}
