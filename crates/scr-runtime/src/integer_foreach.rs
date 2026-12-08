//! Closed integer foreach bodies; retain the ordinary snapshot and lexical scopes.
use crate::{Result, Runtime, Value, ops};
use scr_ast::{AssignmentOp, BinaryOp, Binding, Expr, ExprKind, Literal, Statement, StatementKind};
use scr_diagnostics::Span;
use std::sync::atomic::Ordering;

struct Slot<'a> {
    scope: usize,
    slot: usize,
    name: &'a str,
    value: i64,
    dirty: bool,
}
enum Integer {
    Literal(i64),
    Input,
    Slot(usize),
    Binary(Box<Integer>, BinaryOp, Box<Integer>, Span),
}
struct Assignment {
    slot: usize,
    operation: AssignmentOp,
    rhs: Integer,
    span: Span,
    checkpoint: Span,
}
struct Builder<'a, 'r> {
    runtime: &'r Runtime,
    input: &'a str,
    slots: Vec<Slot<'a>>,
    nodes: usize,
}
impl<'a> Builder<'a, '_> {
    fn slot(&mut self, name: &'a str) -> Option<usize> {
        if name == "this" || name == self.input {
            return None;
        }
        if let Some(i) = self.slots.iter().position(|s| s.name == name) {
            return Some(i);
        }
        if self.slots.len() == 16 {
            return None;
        }
        let (scope, slot, Value::Int(value)) = self.runtime.environments.resolve_variable(name)?
        else {
            return None;
        };
        self.slots.push(Slot {
            scope,
            slot,
            name,
            value: *value,
            dirty: false,
        });
        Some(self.slots.len() - 1)
    }
    fn integer(&mut self, expr: &'a Expr, depth: usize) -> Option<Integer> {
        self.nodes += 1;
        if self.nodes > 128 || depth > 32 {
            return None;
        }
        Some(match &expr.kind {
            ExprKind::Literal(Literal::Int(value)) => Integer::Literal(*value),
            ExprKind::Variable(name) if name == self.input => Integer::Input,
            ExprKind::Variable(name) => Integer::Slot(self.slot(name)?),
            ExprKind::Grouped(inner) => return self.integer(inner, depth + 1),
            ExprKind::Binary(left, op, right)
                if matches!(
                    op,
                    BinaryOp::Add
                        | BinaryOp::Subtract
                        | BinaryOp::Multiply
                        | BinaryOp::Divide
                        | BinaryOp::Remainder
                ) =>
            {
                Integer::Binary(
                    Box::new(self.integer(left, depth + 1)?),
                    *op,
                    Box::new(self.integer(right, depth + 1)?),
                    expr.span,
                )
            }
            _ => return None,
        })
    }
    fn assignment(&mut self, statement: &'a Statement) -> Option<Assignment> {
        self.nodes += 1;
        if self.nodes > 128 {
            return None;
        }
        let StatementKind::Expression(Expr {
            kind: ExprKind::Assignment(target, operation, rhs),
            ..
        }) = &statement.kind
        else {
            return None;
        };
        if *operation == AssignmentOp::Concat {
            return None;
        }
        let ExprKind::Variable(name) = &target.kind else {
            return None;
        };
        Some(Assignment {
            slot: self.slot(name)?,
            operation: *operation,
            rhs: self.integer(rhs, 0)?,
            span: target.span,
            checkpoint: statement.span,
        })
    }
}
impl Integer {
    fn evaluate(&self, input: i64, slots: &[Slot<'_>], runtime: &Runtime) -> Result<i64> {
        match self {
            Self::Literal(value) => Ok(*value),
            Self::Input => Ok(input),
            Self::Slot(i) => Ok(slots[*i].value),
            Self::Binary(left, op, right, span) => {
                let a = left.evaluate(input, slots, runtime)?;
                let b = right.evaluate(input, slots, runtime)?;
                runtime.operation(ops::integer(*op, a, b), *span)
            }
        }
    }
}
impl Assignment {
    fn execute(&self, input: i64, slots: &mut [Slot<'_>], runtime: &mut Runtime) -> Result<()> {
        runtime.checkpoint(self.checkpoint)?;
        let old = slots[self.slot].value;
        let value = self.rhs.evaluate(input, slots, runtime)?;
        let value = if self.operation == AssignmentOp::Assign {
            value
        } else {
            let op = match self.operation {
                AssignmentOp::Add => BinaryOp::Add,
                AssignmentOp::Subtract => BinaryOp::Subtract,
                AssignmentOp::Multiply => BinaryOp::Multiply,
                AssignmentOp::Divide => BinaryOp::Divide,
                _ => unreachable!("verified integer assignment"),
            };
            runtime.operation(ops::integer(op, old, value), self.span)?
        };
        slots[self.slot].value = value;
        slots[self.slot].dirty = true;
        Ok(())
    }
}
impl Runtime {
    // Outline planning/execution so other statements retain their ordinary path.
    #[inline(never)]
    pub(super) fn integer_foreach(
        &mut self,
        entries: &[(Value, Value)],
        key: Option<&Binding>,
        binding: &Binding,
        body: &Statement,
        span: Span,
    ) -> Option<Result<()>> {
        #[cfg(test)]
        if self.disable_integer_foreach {
            return None;
        }
        if self.options.max_value_bytes.is_some()
            || key.is_some()
            || binding.name == "this"
            || entries.is_empty()
            || entries.len() > 65_536
        {
            return None;
        }
        let StatementKind::Block(block) = &body.kind else {
            return None;
        };
        if block.statements.is_empty() || block.statements.len() > 32 {
            return None;
        }
        let mut builder = Builder {
            runtime: self,
            input: &binding.name,
            slots: Vec::new(),
            nodes: 0,
        };
        let mut assignments = Vec::new();
        for statement in &block.statements {
            assignments.push(builder.assignment(statement)?);
        }
        // Reject unsupported syntax before scanning input. A cancellation during
        // admission delegates to the original loop checkpoint and error span.
        for (i, (_, value)) in entries.iter().enumerate() {
            if !matches!(value, Value::Int(_))
                || (i % 256 == 0
                    && self
                        .options
                        .interrupt_flag
                        .as_deref()
                        .is_some_and(|f| f.load(Ordering::Relaxed)))
            {
                return None;
            }
        }
        let mut slots = builder.slots;
        let binding_scope = self.environments.cursor.current;
        let mut input_slot = None;
        #[cfg(test)]
        {
            self.integer_foreach_executed += 1;
        }
        let result = (|| {
            for (_, value) in entries {
                self.checkpoint(span)?;
                let Value::Int(input) = value else {
                    unreachable!("guarded foreach input")
                };
                let variables = &mut self.environments.scope_mut(binding_scope).variables;
                if let Some(slot) = input_slot {
                    *variables
                        .get_slot_mut(slot, &binding.name)
                        .expect("live foreach binding") = Value::Int(*input);
                } else {
                    variables.insert(binding.name.clone(), Value::Int(*input));
                    input_slot = Some(
                        variables
                            .resolve(&binding.name)
                            .expect("inserted foreach binding")
                            .0,
                    );
                }
                self.checkpoint(body.span)?;
                let previous =
                    self.enter_empty_scope(self.environments.cursor.current, block.span)?;
                let result = (|| {
                    for assignment in &assignments {
                        assignment.execute(*input, &mut slots, self)?;
                    }
                    Ok(())
                })();
                self.environments.leave_empty(previous);
                result?;
            }
            Ok(())
        })();
        // No calls, captures, binding creation or collection writes can observe
        // the cached integers. Publish completed writes even on fatal failure.
        for slot in slots.into_iter().filter(|s| s.dirty) {
            self.map_indexes.get_mut().invalidate(slot.scope, slot.name);
            *self
                .environments
                .scope_mut(slot.scope)
                .variables
                .get_slot_mut(slot.slot, slot.name)
                .expect("live foreach accumulator") = Value::Int(slot.value);
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests;
