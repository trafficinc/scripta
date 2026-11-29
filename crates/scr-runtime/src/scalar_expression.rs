//! Read-only scalar expressions using the compact compiler's bounded operands.
use super::*;

pub(crate) struct Expression {
    code: Box<[Instruction]>,
    spans: Box<[Span]>,
    constants: Box<[Scalar]>,
}

impl Expression {
    pub fn scalar(value: &Value) -> bool {
        Scalar::from_value(value).is_some()
    }

    pub fn compile(expression: &Expr, binding: &str) -> Option<Self> {
        Self::compile_inputs(expression, &[binding], &[])
    }

    pub fn compile_inputs(expression: &Expr, bindings: &[&str], fields: &[&str]) -> Option<Self> {
        let mut compiler = Compiler {
            names: bindings.to_vec(),
            fields: fields.to_vec(),
            code: Vec::new(),
            spans: Vec::new(),
            constants: Vec::new(),
            calls: Vec::new(),
            nodes: 0,
        };
        compiler.expression(expression, 0)?;
        // Reject every effect, including local writes and calls compiled by
        // the more general function compiler, before evaluating anything.
        if compiler.code.iter().any(|i| {
            !matches!(
                i.code,
                Code::Constant
                    | Code::Local
                    | Code::Unary(_)
                    | Code::Binary(_)
                    | Code::Boolean
                    | Code::Short(_)
            )
        }) {
            return None;
        }
        Some(Self {
            code: compiler.code.into(),
            spans: compiler.spans.into(),
            constants: compiler.constants.into(),
        })
    }

    pub fn instruction_count(&self) -> usize {
        self.code.len()
    }

    #[cfg(test)]
    pub fn evaluate(&self, runtime: &Runtime, input: &Value) -> Result<Value> {
        self.evaluate_inputs(runtime, std::slice::from_ref(input))
    }

    #[cfg(test)]
    pub fn evaluate_inputs(&self, runtime: &Runtime, inputs: &[Value]) -> Result<Value> {
        self.evaluate_with::<false, STACK>(runtime, |index| {
            Scalar::from_value(&inputs[index]).expect("guarded scalar inputs")
        })
        .map(Scalar::value)
    }

    pub fn evaluate_scalars(&self, runtime: &Runtime, inputs: &[Scalar]) -> Result<Scalar> {
        self.evaluate_with::<true, STACK>(runtime, |index| inputs[index])
    }

    // Each read-only instruction pushes at most one operand and jumps only
    // forward. Eight instructions conservatively fit an eight-slot stack.
    pub fn evaluate_comprehension_scalars(
        &self,
        runtime: &Runtime,
        inputs: &[Scalar],
    ) -> Result<Scalar> {
        if self.code.len() <= 8 {
            self.evaluate_with::<true, 8>(runtime, |index| inputs[index])
        } else {
            self.evaluate_scalars(runtime, inputs)
        }
    }

    #[inline(always)]
    fn evaluate_with<const DIRECT_SCALARS: bool, const CAPACITY: usize>(
        &self,
        runtime: &Runtime,
        input: impl Fn(usize) -> Scalar,
    ) -> Result<Scalar> {
        // A compiled literal or input read has no operations, errors or ticks.
        // Return it directly instead of initializing the bounded operand stack.
        if let [Instruction { code, operand }] = self.code.as_ref() {
            match code {
                Code::Constant => return Ok(self.constants[*operand as usize]),
                Code::Local => return Ok(input(*operand as usize)),
                _ => {}
            }
        }
        let mut values = [Scalar::Null; CAPACITY];
        let mut top = 0;
        let mut ip = 0;
        while ip < self.code.len() {
            let Instruction { code, operand } = self.code[ip];
            let span = self.spans[ip];
            ip += 1;
            match code {
                Code::Constant | Code::Local => {
                    values[top] = if matches!(code, Code::Constant) {
                        self.constants[operand as usize]
                    } else {
                        input(operand as usize)
                    };
                    top += 1;
                }
                Code::Unary(op) => {
                    values[top - 1] = if DIRECT_SCALARS {
                        runtime.operation(values[top - 1].unary(op), span)?
                    } else {
                        Scalar::from_value(
                            &runtime.operation(ops::unary(op, values[top - 1].value()), span)?,
                        )
                        .unwrap()
                    };
                }
                Code::Binary(op) => {
                    top -= 1;
                    values[top - 1] = if DIRECT_SCALARS {
                        runtime.operation(values[top - 1].binary(op, values[top]), span)?
                    } else {
                        Scalar::from_value(&runtime.operation(
                            ops::binary(op, values[top - 1].value(), values[top].value()),
                            span,
                        )?)
                        .unwrap()
                    };
                }
                Code::Boolean => {
                    values[top - 1] = Scalar::Bool(runtime.operation(
                        if DIRECT_SCALARS {
                            values[top - 1].boolean()
                        } else {
                            ops::boolean(values[top - 1].value())
                        },
                        span,
                    )?);
                }
                Code::Short(stop) => {
                    let value = runtime.operation(
                        if DIRECT_SCALARS {
                            values[top - 1].boolean()
                        } else {
                            ops::boolean(values[top - 1].value())
                        },
                        span,
                    )?;
                    if value == stop {
                        values[top - 1] = Scalar::Bool(value);
                        ip = operand as usize;
                    } else {
                        top -= 1;
                    }
                }
                _ => unreachable!("read-only expression instructions"),
            }
        }
        debug_assert_eq!(top, 1);
        Ok(values[0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compile(source: &str) -> Expression {
        let program =
            scr_parser::parse(&scr_lexer::lex(&format!("echo {source};")).unwrap()).unwrap();
        let StatementKind::Echo(expression) = &program.statements[0].kind else {
            panic!("expression");
        };
        Expression::compile_inputs(expression, &["x", "y", "z"], &[]).unwrap()
    }

    fn result(
        result: Result<Scalar>,
    ) -> std::result::Result<Scalar, (&'static str, Box<crate::RuntimeError>)> {
        result.map_err(|signal| match signal {
            crate::Signal::Error(error) => ("fatal", error),
            crate::Signal::TypeError(error) => ("TypeError", error),
            crate::Signal::OperationException(kind, error) => (kind, error),
            _ => panic!("unexpected scalar expression signal"),
        })
    }

    #[test]
    fn bounded_stacks_preserve_scalar_results_and_errors() {
        let runtime = Runtime::new();
        let values = [
            Scalar::Null,
            Scalar::Bool(false),
            Scalar::Bool(true),
            Scalar::Int(0),
            Scalar::Int(-1),
            Scalar::Int(i64::MIN),
            Scalar::Int(i64::MAX),
        ];
        for source in [
            "$x",
            "null",
            "+$x",
            "-$x",
            "!$x",
            "$x+$y",
            "$x-$y",
            "$x*$y",
            "$x/$y",
            "$x%$y",
            "$x===$y",
            "$x!==$y",
            "$x<$y",
            "$x<=$y",
            "$x>$y",
            "$x>=$y",
            "($x%2)===0",
            "($x+$y)*$z",
            "$x+($y+$z)",
            "$x&&($y||$z)",
            "$x||($y&&$z)",
            "($x&&$y)===$z",
            "false&&(1/0===0)",
            "true||(1/0===0)",
        ] {
            let expression = compile(source);
            for x in values {
                for y in values {
                    let inputs = [x, y, Scalar::Int(3)];
                    assert_eq!(
                        result(expression.evaluate_comprehension_scalars(&runtime, &inputs)),
                        result(expression.evaluate_with::<true, STACK>(&runtime, |i| inputs[i])),
                        "{source}: {inputs:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn short_expression_capacity_keeps_longer_branch_fallback() {
        for (source, short) in [
            ("$x+$y", true),
            ("$x+($y+($z+(1+2)))", false),
            ("(($x+$y)+$z)+1", true),
            ("((($x+$y)+$z)+1)+2", false),
            ("($x+$y)*$z", true),
            ("$x+($y+$z)", true),
            ("$x&&($y||$z)", true),
            ("$x||($y&&($z===1))", false),
            ("$x+($y*($z+1))", true),
            ("($x||$y)+($z||false)", false),
            ("$x+($y&&($z===1))", true),
        ] {
            let expression = compile(source);
            assert_eq!(expression.code.len() <= 8, short, "{source}");
            for inputs in [
                [Scalar::Int(1), Scalar::Int(2), Scalar::Int(3)],
                [Scalar::Bool(true), Scalar::Bool(false), Scalar::Bool(true)],
                [Scalar::Null; 3],
            ] {
                assert_eq!(
                    result(expression.evaluate_comprehension_scalars(&Runtime::new(), &inputs)),
                    result(expression.evaluate_with::<true, STACK>(&Runtime::new(), |i| inputs[i])),
                    "{source}: {inputs:?}"
                );
            }
        }
    }
}
