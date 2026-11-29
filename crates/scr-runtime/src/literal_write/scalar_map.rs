use super::*;
use crate::MapKey;

pub(super) struct ScalarMapAddition<'a> {
    scope: usize,
    slot: usize,
    name: &'a str,
    position: usize,
    key: MapKey,
    old: i64,
    increment: i64,
}

impl Runtime {
    // The caller already excludes byte quotas, receiver/nested targets and
    // operations other than +=. Selection never runs script or native hooks.
    #[inline(never)]
    pub(super) fn select_scalar_map_addition<'a>(
        &self,
        binding: (usize, usize, &'a str),
        root: &Value,
        key: ops::IndexKey<'_>,
        rhs: &Expr,
    ) -> Option<ScalarMapAddition<'a>> {
        #[cfg(test)]
        if self.disable_scalar_map_updates {
            return None;
        }
        let ExprKind::Literal(Literal::Int(increment)) = &ungroup(rhs).kind else {
            return None;
        };
        let Value::Map(entries) = root else {
            return None;
        };
        let (scope, slot, name) = binding;
        let hint = if map_index::eligible_size(entries.len()) {
            self.map_indexes
                .borrow_mut()
                .position_key(scope, name, entries, key, true)
        } else {
            None
        };
        let position =
            hint.or_else(|| entries.iter().position(|(stored, _)| key.matches(stored)))?;
        let (stored_key, Value::Int(old)) = &entries[position] else {
            return None;
        };
        Some(ScalarMapAddition {
            scope,
            slot,
            name,
            position,
            key: stored_key.clone(),
            old: *old,
            increment: *increment,
        })
    }

    pub(super) fn apply_scalar_map_addition(
        &mut self,
        update: ScalarMapAddition<'_>,
        rhs: &Expr,
        span: Span,
        retain: bool,
        output: &mut dyn ScriptOutput,
    ) -> Result<Value> {
        #[cfg(test)]
        {
            self.variable_key_writes_executed += 1;
            self.scalar_map_updates_executed += 1;
        }
        // A literal int cannot rebind the root/key or call host code. Share the
        // stored immutable key through COW; verify its position again at commit.
        self.evaluate(rhs, output)?;
        let replacement = Value::Int(self.operation(
            ops::integer(BinaryOp::Add, update.old, update.increment),
            span,
        )?);
        self.validate_value(&replacement, 1, span)?;
        let key = match &update.key {
            MapKey::Int(value) => ops::IndexKey::Int(*value),
            MapKey::String(text) => ops::IndexKey::String(text.as_str()),
        };
        let current = self
            .environments
            .scope_mut(update.scope)
            .variables
            .get_slot_mut(update.slot, update.name)
            .unwrap();
        let result = ops::set_index_key(current, key, replacement.clone(), Some(update.position));
        self.operation(result, span)?;
        Ok(if retain { replacement } else { Value::Null })
    }
}
