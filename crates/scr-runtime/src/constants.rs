//! Immutable host symbols and lexical script constant declarations.
use super::*;

impl Runtime {
    /// Register an immutable, case-sensitive bare constant. Constants accept
    /// null, bool, int, finite float, string and bytes, and cannot share a name
    /// with a function. Registration validates the runtime's logical value limit.
    pub fn register_constant(&mut self, name: impl Into<String>, value: Value) -> NativeResult<()> {
        let name = name.into();
        if !crate::native::valid_identifier(&name) {
            return Err(NativeError::new(
                "RegistryError",
                format!("invalid constant name {name}"),
            ));
        }
        if self.constants.contains_key(&name)
            || self.environments.has_function_name(&name)
            || self.environments.has_constant_name(&name)
        {
            return Err(NativeError::new(
                "RegistryError",
                format!("constant or function {name} is already registered or declared"),
            ));
        }
        if !matches!(
            value,
            Value::Null
                | Value::Bool(_)
                | Value::Int(_)
                | Value::Float(_)
                | Value::String(_)
                | Value::Bytes(_)
        ) {
            return Err(NativeError::new(
                "RegistryError",
                "constants require null, bool, int, finite float, string or bytes",
            ));
        }
        value
            .measure(0, self.options.max_value_bytes)
            .map_err(|message| NativeError::new("RegistryError", message))?;
        self.constants.insert(name, value);
        Ok(())
    }

    /// Inspect a registered constant without evaluating script code.
    pub fn get_constant(&self, name: &str) -> Option<&Value> {
        self.constants.get(name)
    }
}

impl Runtime {
    pub(super) fn declare_constant(
        &mut self,
        name: &scr_ast::Binding,
        initializer: &Expr,
        output: &mut dyn ScriptOutput,
    ) -> Result<()> {
        let scope = self.environments.scope(self.environments.cursor.current);
        if self.constants.contains_key(&name.name)
            || scope.constants.contains_key(&name.name)
            || scope.functions.contains_key(&name.name)
        {
            return self.fail(
                format!("name {} is already declared in this scope", name.name),
                name.span,
            );
        }
        let value = self.evaluate_constant(initializer, output)?;
        self.validate_value(&value, 0, initializer.span)?;
        self.environments
            .scope_mut(self.environments.cursor.current)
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
            ExprKind::Identifier(name) if self.constants.contains_key(name) => {
                let value = &self.constants[name];
                self.validate_value(value, 0, expr.span)?;
                Ok(value.clone())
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
