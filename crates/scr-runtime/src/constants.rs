//! Scalar constants share bare-name resolution with functions, but never variables.
use super::*;

impl Runtime {
    pub(super) fn declare_constant(
        &mut self,
        name: &scr_ast::Binding,
        initializer: &Expr,
        output: &mut dyn ScriptOutput,
    ) -> Result<()> {
        let scope = self.environments.scope(self.environments.current);
        if scope.constants.contains_key(&name.name) || scope.functions.contains_key(&name.name) {
            return self.fail(
                format!("name {} is already declared in this scope", name.name),
                name.span,
            );
        }
        let value = self.evaluate_constant(initializer, output)?;
        self.validate_value(&value, 0, initializer.span)?;
        self.environments
            .scope_mut(self.environments.current)
            .constants
            .insert(name.name.clone(), value);
        Ok(())
    }

    // Keep this restricted even for host-supplied ASTs. In particular, a bare
    // function name must not participate in an otherwise scalar comparison.
    fn evaluate_constant(&mut self, expr: &Expr, output: &mut dyn ScriptOutput) -> Result<Value> {
        self.checkpoint(expr.span)?;
        match &expr.kind {
            ExprKind::Literal(literal) => {
                if let Literal::String(text) = literal {
                    let bytes = text.len().checked_add(std::mem::size_of::<Value>());
                    if bytes.is_none_or(|bytes| {
                        self.options
                            .max_value_bytes
                            .is_some_and(|limit| bytes > limit)
                    }) {
                        return self.fail("execution value byte limit exceeded", expr.span);
                    }
                }
                self.evaluate(expr, output)
            }
            ExprKind::Identifier(name) => match self.environments.lookup(name, true) {
                Some((scope, value))
                    if self.environments.scope(scope).constants.contains_key(name) =>
                {
                    self.validate_value(value, 0, expr.span)?;
                    Ok(value.clone())
                }
                _ => self.fail(format!("undefined constant {name}"), expr.span),
            },
            ExprKind::Grouped(inner) => self.evaluate_constant(inner, output),
            ExprKind::Unary(op, operand) => {
                let value = self.evaluate_constant(operand, output)?;
                self.operation(ops::unary(*op, value), expr.span)
            }
            ExprKind::Binary(left, op, right) if *op != BinaryOp::In => {
                let left = self.evaluate_constant(left, output)?;
                if matches!(op, BinaryOp::And | BinaryOp::Or) {
                    let left = self.operation(ops::boolean(left), expr.span)?;
                    if (*op == BinaryOp::And && !left) || (*op == BinaryOp::Or && left) {
                        return Ok(Value::Bool(left));
                    }
                    let right = self.evaluate_constant(right, output)?;
                    return self
                        .operation(ops::boolean(right), expr.span)
                        .map(Value::Bool);
                }
                let right = self.evaluate_constant(right, output)?;
                if *op == BinaryOp::Concat {
                    return self.concatenate_values(left, right, expr.span);
                }
                self.operation(ops::binary(*op, left, right), expr.span)
            }
            _ => self.fail("invalid scalar constant initializer", expr.span),
        }
    }
}
