use crate::{Function, Result, Runtime, ScriptOutput, Signal, Span, Value, native, ops};
use scr_ast::{BinaryOp, Expr, ExprKind, Literal};

fn ungroup(mut expr: &Expr) -> &Expr {
    while let ExprKind::Grouped(inner) = &expr.kind {
        expr = inner;
    }
    expr
}

impl Runtime {
    pub(super) fn prefixed_integer_string(
        &mut self,
        left: &Expr,
        right: &Expr,
        span: Span,
        output: &mut dyn ScriptOutput,
    ) -> Option<Result<Value>> {
        #[cfg(test)]
        if self.disable_prefixed_integer_strings || self.disable_integer_string_calls {
            return None;
        }
        if self.options.max_value_bytes.is_some() {
            return None;
        }
        let ExprKind::Literal(Literal::String(prefix)) = &ungroup(left).kind else {
            return None;
        };
        let call = ungroup(right);
        let ExprKind::Call(callee, args) = &call.kind else {
            return None;
        };
        if args.len() != 1
            || matches!(args[0].kind, ExprKind::Spread(_))
            || !matches!(callee.kind, ExprKind::Identifier(_) | ExprKind::Variable(_))
        {
            return None;
        }
        Some((|| {
            // A UTF-8 literal without a quota cannot fail validation or run code.
            // Resolve the callee before arguments and never repeat either evaluation.
            let Value::Callable(callable) = self.evaluate(callee, output)? else {
                return self.fail("call requires a callable value", call.span);
            };
            let values = self.evaluate_arguments(args, call.span, output)?;
            let integer = match callable.0.as_ref() {
                Function::Native { function, .. } if self.options.max_value_bytes.is_none() => {
                    function.integer_string_input(&values)
                }
                _ => None,
            };
            let Some(integer) = integer else {
                let right = self.call_captured_callable(callable, values, call.span, output)?;
                return self.concatenate_values(Value::String(prefix.clone()), right, span);
            };
            let result = self
                .enter_call_frame(callable.0.as_ref(), call.span)
                .and_then(|()| {
                    #[cfg(test)]
                    {
                        self.prefixed_integer_strings_executed += 1;
                        self.integer_string_calls_executed += 1;
                    }
                    let result = native::format_integer_text(
                        integer,
                        self.options.interrupt_flag.as_deref(),
                    )
                    .map_err(|error| self.native_error(error, call.span));
                    self.execution.stack.pop();
                    result
                });
            self.recycle_arguments(values);
            let digits = result?;
            // Concatenation happens after native return, including allocation errors.
            let len = prefix
                .len()
                .checked_add(digits.as_str().len())
                .ok_or_else(|| Signal::Error(self.error("string allocation failed", span)))?;
            let mut text = String::new();
            text.try_reserve(len)
                .map_err(|_| Signal::Error(self.error("string allocation failed", span)))?;
            text.push_str(prefix);
            text.push_str(digits.as_str());
            Ok(Value::String(text))
        })())
    }

    pub(super) fn concatenate_values(
        &self,
        left: Value,
        right: Value,
        span: Span,
    ) -> Result<Value> {
        if let (Value::String(a), Value::String(b), Some(limit)) =
            (&left, &right, self.options.max_value_bytes)
        {
            let bytes = a
                .len()
                .checked_add(b.len())
                .and_then(|n| n.checked_add(std::mem::size_of::<Value>()));
            if bytes.is_none_or(|bytes| bytes > limit) {
                return self.fail("execution value byte limit exceeded", span);
            }
        }
        self.operation(ops::binary(BinaryOp::Concat, left, right), span)
    }
}

#[cfg(test)]
mod tests;
