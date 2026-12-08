//! Closed, bounded integer-map bodies with real iteration scopes and text bindings.
use crate::{Callable, Function, MapKey, Place, Result, Root, Runtime, Signal, Value, native, ops};
use scr_ast::{AssignmentOp, BinaryOp, Expr, ExprKind, Literal, Statement, StatementKind};
use scr_diagnostics::Span;
use std::{cell::Cell, rc::Rc};

struct Binding<'a> {
    scope: usize,
    slot: usize,
    name: &'a str,
}
impl Binding<'_> {
    fn value<'r>(&self, runtime: &'r Runtime) -> &'r Value {
        runtime
            .environments
            .scope(self.scope)
            .variables
            .get_slot(self.slot, self.name)
            .expect("closed loop binding remains live")
    }
}
struct IntegerSlot<'a> {
    binding: Binding<'a>,
    value: i64,
    dirty: bool,
}
struct TextSlot<'a> {
    name: &'a str,
    shared_name: Rc<String>,
    outer: Option<(usize, usize)>,
    slot: usize,
    assigned: bool,
    positions: [Cell<Option<usize>>; 4],
}
enum Integer<'a> {
    Literal(i64),
    Slot(usize),
    Binary(Box<Integer<'a>>, BinaryOp, Box<Integer<'a>>, Span),
    Read(usize, Box<Key<'a>>, Span),
}
enum Key<'a> {
    Literal(&'a str),
    Text(usize),
    Integer(Box<Integer<'a>>),
}
struct Prefix<'a> {
    text: &'a str,
    callable: Callable,
    argument: Integer<'a>,
    call: Span,
    span: Span,
}
enum Action<'a> {
    Integer {
        slot: usize,
        op: AssignmentOp,
        rhs: Integer<'a>,
        span: Span,
        checkpoint: Span,
    },
    Text {
        slot: usize,
        value: Prefix<'a>,
        span: Span,
        checkpoint: Span,
    },
    Map {
        map: usize,
        key: Key<'a>,
        op: AssignmentOp,
        rhs: Integer<'a>,
        span: Span,
        checkpoint: Span,
    },
}
struct Builder<'a, 'r> {
    runtime: &'r Runtime,
    integers: Vec<IntegerSlot<'a>>,
    texts: Vec<TextSlot<'a>>,
    maps: Vec<Binding<'a>>,
    nodes: usize,
}
fn ungroup(mut expr: &Expr) -> Option<&Expr> {
    for _ in 0..=32 {
        match &expr.kind {
            ExprKind::Grouped(inner) => expr = inner,
            _ => return Some(expr),
        }
    }
    None
}

fn arithmetic(op: BinaryOp) -> bool {
    matches!(
        op,
        BinaryOp::Add
            | BinaryOp::Subtract
            | BinaryOp::Multiply
            | BinaryOp::Divide
            | BinaryOp::Remainder
    )
}
fn assignment_operator(op: AssignmentOp) -> BinaryOp {
    match op {
        AssignmentOp::Add => BinaryOp::Add,
        AssignmentOp::Subtract => BinaryOp::Subtract,
        AssignmentOp::Multiply => BinaryOp::Multiply,
        AssignmentOp::Divide => BinaryOp::Divide,
        _ => unreachable!("verified compound integer assignment"),
    }
}
impl<'a> Builder<'a, '_> {
    fn integer_slot(&mut self, name: &'a str) -> Option<usize> {
        if name == "this" || self.texts.iter().any(|s| s.name == name) {
            return None;
        }
        if let Some(i) = self.integers.iter().position(|s| s.binding.name == name) {
            return Some(i);
        }
        if self.integers.len() == 16 {
            return None;
        }
        let (scope, slot, Value::Int(value)) = self.runtime.environments.resolve_variable(name)?
        else {
            return None;
        };
        self.integers.push(IntegerSlot {
            binding: Binding { scope, slot, name },
            value: *value,
            dirty: false,
        });
        Some(self.integers.len() - 1)
    }
    fn text_slot(&mut self, name: &'a str, writing: bool) -> Option<usize> {
        if name == "this" || self.integers.iter().any(|s| s.binding.name == name) {
            return None;
        }
        if let Some(i) = self.texts.iter().position(|s| s.name == name) {
            return (writing || self.texts[i].assigned || self.texts[i].outer.is_some())
                .then_some(i);
        }
        if self.texts.len() == 8 {
            return None;
        }
        let outer = match self.runtime.environments.resolve_variable(name) {
            Some((scope, slot, Value::String(_))) => Some((scope, slot)),
            Some(_) => return None,
            None if writing => None,
            None => return None,
        };
        self.texts.push(TextSlot {
            name,
            shared_name: Rc::new(name.to_owned()),
            outer,
            slot: usize::MAX,
            assigned: false,
            positions: std::array::from_fn(|_| Cell::new(None)),
        });
        Some(self.texts.len() - 1)
    }
    fn map(&mut self, expr: &'a Expr) -> Option<usize> {
        self.nodes += 1;
        if self.nodes > 128 {
            return None;
        }
        let ExprKind::Variable(name) = &ungroup(expr)?.kind else {
            return None;
        };
        if name == "this" {
            return None;
        }
        if let Some(i) = self.maps.iter().position(|s| s.name == name) {
            return Some(i);
        }
        if self.maps.len() == 4 {
            return None;
        }
        let (scope, slot, Value::Map(entries)) =
            self.runtime.environments.resolve_variable(name)?
        else {
            return None;
        };
        // Bound speculative proof work. No native objects or nested owners can
        // be dropped/observed while cached integer assignments are unpublished.
        if entries.len() > 4096 || !entries.iter().all(|(_, v)| matches!(v, Value::Int(_))) {
            return None;
        }
        self.maps.push(Binding { scope, slot, name });
        Some(self.maps.len() - 1)
    }
    fn integer(&mut self, expr: &'a Expr, depth: usize) -> Option<Integer<'a>> {
        self.nodes += 1;
        if self.nodes > 128 || depth > 32 {
            return None;
        }
        Some(match &expr.kind {
            ExprKind::Literal(Literal::Int(value)) => Integer::Literal(*value),
            ExprKind::Variable(name) => Integer::Slot(self.integer_slot(name)?),
            ExprKind::Grouped(inner) => return self.integer(inner, depth + 1),
            ExprKind::Binary(left, op, right) if arithmetic(*op) => Integer::Binary(
                Box::new(self.integer(left, depth + 1)?),
                *op,
                Box::new(self.integer(right, depth + 1)?),
                expr.span,
            ),
            ExprKind::IndexAccess(base, key) => Integer::Read(
                self.map(base)?,
                Box::new(self.key(key, depth + 1)?),
                expr.span,
            ),
            _ => return None,
        })
    }
    fn key(&mut self, expr: &'a Expr, depth: usize) -> Option<Key<'a>> {
        self.nodes += 1;
        if self.nodes > 128 {
            return None;
        }
        let expr = ungroup(expr)?;
        if let ExprKind::Literal(Literal::String(text)) = &expr.kind {
            return Some(Key::Literal(text));
        }
        if let ExprKind::Variable(name) = &expr.kind {
            if self.texts.iter().any(|s| s.name == name)
                || matches!(
                    self.runtime.environments.lookup(name, false),
                    Some((_, Value::String(_)))
                )
            {
                return Some(Key::Text(self.text_slot(name, false)?));
            }
        }
        Some(Key::Integer(Box::new(self.integer(expr, depth)?)))
    }
    fn prefix(&mut self, expr: &'a Expr) -> Option<Prefix<'a>> {
        self.nodes += 4;
        if self.nodes > 128 {
            return None;
        }
        let ExprKind::Binary(left, BinaryOp::Concat, right) = &ungroup(expr)?.kind else {
            return None;
        };
        let ExprKind::Literal(Literal::String(text)) = &ungroup(left)?.kind else {
            return None;
        };
        let call = ungroup(right)?;
        let ExprKind::Call(callee, args) = &call.kind else {
            return None;
        };
        let ExprKind::Identifier(name) = &callee.kind else {
            return None;
        };
        let [argument] = args.as_slice() else {
            return None;
        };
        let Value::Callable(callable) = self.runtime.function(name, callee.span).ok()? else {
            return None;
        };
        if !matches!(callable.0.as_ref(),Function::Native { function,.. } if function.is_string_conversion())
        {
            return None;
        }
        Some(Prefix {
            text,
            callable,
            argument: self.integer(argument, 0)?,
            call: call.span,
            span: ungroup(expr)?.span,
        })
    }
    fn assignment(&mut self, expr: &'a Expr, checkpoint: Span) -> Option<Action<'a>> {
        self.nodes += 1;
        if self.nodes > 128 {
            return None;
        }
        let ExprKind::Assignment(target, op, rhs) = &expr.kind else {
            return None;
        };
        if *op == AssignmentOp::Concat {
            return None;
        }
        match &target.kind {
            ExprKind::Variable(name) => {
                if *op == AssignmentOp::Assign
                    && matches!(
                        &ungroup(rhs)?.kind,
                        ExprKind::Binary(_, BinaryOp::Concat, _)
                    )
                {
                    let value = self.prefix(rhs)?;
                    let slot = self.text_slot(name, true)?;
                    self.texts[slot].assigned = true;
                    Some(Action::Text {
                        slot,
                        value,
                        span: target.span,
                        checkpoint,
                    })
                } else {
                    Some(Action::Integer {
                        slot: self.integer_slot(name)?,
                        op: *op,
                        rhs: self.integer(rhs, 0)?,
                        span: target.span,
                        checkpoint,
                    })
                }
            }
            ExprKind::IndexAccess(base, key) if *op != AssignmentOp::Assign => Some(Action::Map {
                map: self.map(base)?,
                key: self.key(key, 0)?,
                op: *op,
                rhs: self.integer(rhs, 0)?,
                span: target.span,
                checkpoint,
            }),
            _ => None,
        }
    }
}
impl Integer<'_> {
    fn evaluate(
        &self,
        ints: &[IntegerSlot<'_>],
        texts: &[TextSlot<'_>],
        maps: &[Binding<'_>],
        runtime: &Runtime,
    ) -> Result<i64> {
        match self {
            Self::Literal(value) => Ok(*value),
            Self::Slot(i) => Ok(ints[*i].value),
            Self::Binary(left, op, right, span) => {
                let a = left.evaluate(ints, texts, maps, runtime)?;
                let b = right.evaluate(ints, texts, maps, runtime)?;
                runtime.operation(ops::integer(*op, a, b), *span)
            }
            Self::Read(map, key, span) => {
                let position = key.position(*map, ints, texts, maps, runtime, *span)?;
                let Value::Map(entries) = maps[*map].value(runtime) else {
                    unreachable!("verified map binding")
                };
                let Value::Int(value) = entries[position].1 else {
                    unreachable!("closed integer map")
                };
                Ok(value)
            }
        }
    }
}
impl Key<'_> {
    fn position(
        &self,
        map: usize,
        ints: &[IntegerSlot<'_>],
        texts: &[TextSlot<'_>],
        maps: &[Binding<'_>],
        runtime: &Runtime,
        span: Span,
    ) -> Result<usize> {
        // Closed bodies can only replace existing integer values. Map keys and
        // order stay fixed; each text assignment invalidates its positions.
        let cached = match self {
            Self::Text(slot) => Some(&texts[*slot].positions[map]),
            _ => None,
        };
        if let Some(position) = cached.and_then(Cell::get) {
            return Ok(position);
        }
        let key = self.evaluate(ints, texts, maps, runtime)?;
        let position = maps[map].position(runtime, key, span)?;
        if let Some(cached) = cached {
            cached.set(Some(position));
        }
        Ok(position)
    }
    fn evaluate<'s>(
        &'s self,
        ints: &[IntegerSlot<'_>],
        texts: &[TextSlot<'_>],
        maps: &[Binding<'_>],
        runtime: &'s Runtime,
    ) -> Result<ops::IndexKey<'s>> {
        Ok(match self {
            Self::Literal(text) => ops::IndexKey::String(text),
            Self::Integer(expr) => ops::IndexKey::Int(expr.evaluate(ints, texts, maps, runtime)?),
            Self::Text(i) => {
                let text = &texts[*i];
                let (scope, slot) = text
                    .outer
                    .unwrap_or((runtime.environments.cursor.current, text.slot));
                let Some(Value::String(value)) = runtime
                    .environments
                    .scope(scope)
                    .variables
                    .get_slot(slot, text.name)
                else {
                    unreachable!("dominating text assignment")
                };
                ops::IndexKey::String(value)
            }
        })
    }
}
impl Binding<'_> {
    fn position(&self, runtime: &Runtime, key: ops::IndexKey<'_>, span: Span) -> Result<usize> {
        let root = self.value(runtime);
        let Value::Map(entries) = root else {
            unreachable!("verified map binding")
        };
        let hint = if crate::map_index::eligible_size(entries.len()) {
            runtime
                .map_indexes
                .borrow_mut()
                .position_key(self.scope, self.name, entries, key, true)
        } else {
            None
        };
        if let Some(position) =
            hint.or_else(|| entries.iter().position(|(stored, _)| key.matches(stored)))
        {
            return Ok(position);
        }
        runtime
            .operation(ops::index_ref_key(root, key), span)
            .map(|_| unreachable!("missing map key"))
    }
}
impl Prefix<'_> {
    fn evaluate(
        &self,
        ints: &[IntegerSlot<'_>],
        texts: &[TextSlot<'_>],
        maps: &[Binding<'_>],
        runtime: &mut Runtime,
    ) -> Result<String> {
        let integer = self.argument.evaluate(ints, texts, maps, runtime)?;
        runtime.enter_call_frame(self.callable.0.as_ref(), self.call)?;
        let digits =
            native::format_integer_text(integer, runtime.options.interrupt_flag.as_deref())
                .map_err(|e| runtime.native_error(e, self.call));
        runtime.execution.stack.pop();
        let digits = digits?;
        let len = self
            .text
            .len()
            .checked_add(digits.as_str().len())
            .ok_or_else(|| Signal::Error(runtime.error("string allocation failed", self.span)))?;
        let mut result = String::new();
        result
            .try_reserve(len)
            .map_err(|_| Signal::Error(runtime.error("string allocation failed", self.span)))?;
        result.push_str(self.text);
        result.push_str(digits.as_str());
        Ok(result)
    }
}
impl Action<'_> {
    fn execute(
        &self,
        ints: &mut [IntegerSlot<'_>],
        texts: &mut [TextSlot<'_>],
        maps: &[Binding<'_>],
        runtime: &mut Runtime,
        checkpoint: bool,
    ) -> Result<()> {
        let step = match self {
            Self::Integer { checkpoint, .. }
            | Self::Text { checkpoint, .. }
            | Self::Map { checkpoint, .. } => *checkpoint,
        };
        if checkpoint {
            runtime.checkpoint(step)?;
        }
        match self {
            Self::Integer {
                slot,
                op,
                rhs,
                span,
                ..
            } => {
                let old = ints[*slot].value;
                let value = rhs.evaluate(ints, texts, maps, runtime)?;
                let value = if *op == AssignmentOp::Assign {
                    value
                } else {
                    runtime.operation(ops::integer(assignment_operator(*op), old, value), *span)?
                };
                ints[*slot].value = value;
                ints[*slot].dirty = true;
            }
            Self::Text {
                slot, value, span, ..
            } => {
                let value = value.evaluate(ints, texts, maps, runtime)?;
                let text = &mut texts[*slot];
                let (scope, slot) = text
                    .outer
                    .unwrap_or((runtime.environments.cursor.current, text.slot));
                if text.outer.is_some() {
                    let place = Place {
                        root: Root::Variable {
                            scope,
                            slot,
                            name: text.name,
                        },
                        path: Vec::new(),
                        append: false,
                    };
                    runtime.write_place(&place, Value::String(value), *span)?;
                } else {
                    let value = Value::String(value);
                    runtime.validate_value(&value, 0, *span)?;
                    runtime.map_indexes.get_mut().invalidate(scope, text.name);
                    runtime
                        .environments
                        .scope_mut(scope)
                        .variables
                        .insert_parameter(&text.shared_name, value);
                }
                for position in &text.positions {
                    position.set(None);
                }
                text.slot = runtime
                    .environments
                    .scope(scope)
                    .variables
                    .resolve(text.name)
                    .expect("committed text binding")
                    .0;
            }
            Self::Map {
                map,
                key,
                op,
                rhs,
                span,
                ..
            } => {
                let map_index = *map;
                let map = &maps[map_index];
                let (position, stored, old) = {
                    let position = key.position(map_index, ints, texts, maps, runtime, *span)?;
                    let Value::Map(entries) = map.value(runtime) else {
                        unreachable!("verified map")
                    };
                    let Value::Int(old) = entries[position].1 else {
                        unreachable!("integer map")
                    };
                    (position, entries[position].0.clone(), old)
                };
                let rhs = rhs.evaluate(ints, texts, maps, runtime)?;
                let value = Value::Int(
                    runtime.operation(ops::integer(assignment_operator(*op), old, rhs), *span)?,
                );
                runtime.validate_value(&value, 1, *span)?;
                let key = match &stored {
                    MapKey::Int(i) => ops::IndexKey::Int(*i),
                    MapKey::String(s) => ops::IndexKey::String(s),
                };
                let root = runtime
                    .environments
                    .scope_mut(map.scope)
                    .variables
                    .get_slot_mut(map.slot, map.name)
                    .expect("closed map root");
                let result = ops::set_index_key(root, key, value, Some(position));
                runtime.operation(result, *span)?;
            }
        }
        Ok(())
    }
}
impl Runtime {
    #[inline(never)]
    pub(super) fn dictionary_loop(
        &mut self,
        condition: &[Expr],
        increment: &[Expr],
        body: &Statement,
        span: Span,
    ) -> Option<Result<()>> {
        #[cfg(test)]
        if self.disable_dictionary_loops {
            return None;
        }
        if self.options.max_value_bytes.is_some() {
            return None;
        }
        let [condition] = condition else { return None };
        let [increment] = increment else { return None };
        let ExprKind::Binary(left, op, right) = &condition.kind else {
            return None;
        };
        if !matches!(
            op,
            BinaryOp::Less
                | BinaryOp::LessEqual
                | BinaryOp::Greater
                | BinaryOp::GreaterEqual
                | BinaryOp::Equal
                | BinaryOp::NotEqual
        ) {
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
            integers: Vec::new(),
            texts: Vec::new(),
            maps: Vec::new(),
            nodes: 0,
        };
        let left = builder.integer(left, 0)?;
        let right = builder.integer(right, 0)?;
        let mut actions = Vec::new();
        for statement in &block.statements {
            let StatementKind::Expression(expr) = &statement.kind else {
                return None;
            };
            actions.push(builder.assignment(expr, statement.span)?);
        }
        // Increment has no statement checkpoint and cannot introduce local text.
        let increment = builder.assignment(increment, increment.span)?;
        if !matches!(increment, Action::Integer { .. }) || builder.maps.is_empty() {
            return None;
        }
        let mut integers = builder.integers;
        let mut texts = builder.texts;
        let maps = builder.maps;
        let local_text = texts.iter().any(|text| text.outer.is_none());
        #[cfg(test)]
        {
            self.dictionary_loops_executed += 1;
        }
        let result = (|| {
            loop {
                self.checkpoint(span)?;
                let a = left.evaluate(&integers, &texts, &maps, self)?;
                let b = right.evaluate(&integers, &texts, &maps, self)?;
                if !match op {
                    BinaryOp::Less => a < b,
                    BinaryOp::LessEqual => a <= b,
                    BinaryOp::Greater => a > b,
                    BinaryOp::GreaterEqual => a >= b,
                    BinaryOp::Equal => a == b,
                    BinaryOp::NotEqual => a != b,
                    _ => unreachable!(),
                } {
                    break;
                }
                self.checkpoint(body.span)?;
                let previous =
                    self.enter_empty_scope(self.environments.cursor.current, block.span)?;
                for text in &mut texts {
                    if text.outer.is_none() {
                        text.slot = usize::MAX;
                    }
                }
                let result = (|| {
                    for action in &actions {
                        action.execute(&mut integers, &mut texts, &maps, self, true)?;
                    }
                    Ok(())
                })();
                if local_text {
                    // The same bounded recycler used by parameter scopes clears
                    // all values and parent edges now, retaining only storage.
                    self.environments.leave_parameter(previous);
                } else {
                    self.environments.leave_block(previous);
                }
                result?;
                increment.execute(&mut integers, &mut texts, &maps, self, false)?;
            }
            Ok(())
        })();
        // Only privately identified scalar formatting can run during this plan;
        // it cannot inspect bindings. Publish every completed integer assignment
        // before returning to a catch, native caller or subsequent statement.
        for integer in integers.into_iter().filter(|i| i.dirty) {
            let binding = integer.binding;
            self.map_indexes
                .get_mut()
                .invalidate(binding.scope, binding.name);
            *self
                .environments
                .scope_mut(binding.scope)
                .variables
                .get_slot_mut(binding.slot, binding.name)
                .expect("live integer binding") = Value::Int(integer.value);
        }
        Some(result)
    }
}

#[cfg(test)]
mod tests;
