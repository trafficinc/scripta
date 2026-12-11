//! Shared coverage-guided entry point and deterministic seed replay.
use scr_ast::Expr;
use scr_diagnostics::{Diagnostic, SourcePosition, Span};
use scr_lexer::{StringPart, Token, TokenKind};

/// Bound the source supplied to syntax APIs, including when replaying artifacts.
pub const MAX_INPUT_BYTES: usize = 64 * 1024;

fn span(source: &str, span: Span) {
    assert!(span.start <= span.end);
    assert!(span.end <= source.len());
    assert!(source.is_char_boundary(span.start));
    assert!(source.is_char_boundary(span.end));
}

fn diagnostic(source: &str, error: &Diagnostic) {
    span(source, error.span);
    assert!(!error.message.is_empty());
}

fn tokens(source: &str, tokens: &[Token]) {
    let mut pending = vec![(tokens, Span::new(0, source.len()))];
    let mut checked_positions = 0;
    while let Some((tokens, enclosing)) = pending.pop() {
        assert_eq!(
            tokens.last().map(|token| &token.kind),
            Some(&TokenKind::Eof)
        );
        let mut end = enclosing.start;
        for (index, token) in tokens.iter().enumerate() {
            span(source, token.span);
            assert!(token.span.start >= end);
            assert!(token.span.end <= enclosing.end);
            assert_eq!(token.start.offset, token.span.start);
            assert_eq!(token.end.offset, token.span.end);
            assert!(token.start.line > 0 && token.start.column > 0);
            assert!(token.end.line > 0 && token.end.column > 0);
            assert_eq!(token.kind == TokenKind::Eof, index + 1 == tokens.len());
            if token.kind == TokenKind::Eof {
                assert_eq!(token.span.start, token.span.end);
            }
            // Full rescans for every token would make this oracle quadratic.
            // Sample at most six positions, including the middle and EOF.
            if checked_positions < 6
                && (index == 0 || index == tokens.len() / 2 || index + 1 == tokens.len())
            {
                assert_eq!(token.start, SourcePosition::at(source, token.span.start));
                assert_eq!(token.end, SourcePosition::at(source, token.span.end));
                checked_positions += 2;
            }
            if let TokenKind::InterpolatedString(parts) = &token.kind {
                for part in parts {
                    if let StringPart::Expression(tokens) = part {
                        pending.push((tokens.as_slice(), token.span));
                    }
                }
            }
            end = token.span.end;
        }
    }
}

fn expression(source: &str, expr: &Expr) {
    span(source, expr.span);
    expr.visit_children(|child| expression(source, child));
}

/// Exercise UTF-8 syntax and diagnostic APIs without registering or executing code.
/// Panics and assertions are deliberately left visible to libFuzzer.
pub fn lexer_parser(data: &[u8]) {
    if data.len() > MAX_INPUT_BYTES {
        return;
    }
    let Ok(source) = std::str::from_utf8(data) else {
        // The language accepts UTF-8 source; do not alter bytes with lossy decoding.
        return;
    };
    let lexed = match scr_lexer::lex(source) {
        Ok(lexed) => lexed,
        Err(error) => {
            span(source, error.span);
            assert_eq!(error.start, SourcePosition::at(source, error.span.start));
            assert_eq!(error.end, SourcePosition::at(source, error.span.end));
            diagnostic(source, &error.into());
            return;
        }
    };
    tokens(source, &lexed);
    match scr_parser::parse_with_diagnostics(&lexed) {
        Ok(program) => {
            for statement in &program.statements {
                span(source, statement.span);
                statement.visit_expressions(|expr| expression(source, expr));
            }
        }
        Err(errors) => {
            assert!(!errors.is_empty());
            for error in &errors {
                diagnostic(source, error);
            }
        }
    }
    match scr_parser::parse_expression(&lexed) {
        Ok(expr) => expression(source, &expr),
        Err(error) => diagnostic(source, &error),
    }
    // Select one truncated token stream per input, including the empty stream.
    // A prefix without the terminal EOF must be rejected without a panic.
    let cutoff = data.first().copied().map_or(0, usize::from) % lexed.len();
    let prefix = &lexed[..cutoff];
    let errors = scr_parser::parse_with_diagnostics(prefix).unwrap_err();
    assert!(!errors.is_empty());
    for error in &errors {
        diagnostic(source, error);
    }
    diagnostic(source, &scr_parser::parse_expression(prefix).unwrap_err());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_checked_in_seeds() {
        let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("seeds/lexer_parser");
        let mut paths = std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        paths.sort();
        assert!(!paths.is_empty());
        for path in paths {
            let bytes = std::fs::read(&path).unwrap();
            assert!(bytes.len() <= MAX_INPUT_BYTES, "{}", path.display());
            lexer_parser(&bytes);
            let name = path.file_name().unwrap().to_str().unwrap();
            if name.starts_with("reject_lex_") {
                let source = std::str::from_utf8(&bytes).unwrap();
                assert!(
                    scr_lexer::lex(source).is_err(),
                    "{name}: expected lexer rejection"
                );
            } else if name.starts_with("valid_")
                || name.starts_with("expr_")
                || name.starts_with("reject_")
                || name.starts_with("limit_")
                || name.starts_with("lex_")
            {
                let source = std::str::from_utf8(&bytes).unwrap();
                let tokens =
                    scr_lexer::lex(source).unwrap_or_else(|error| panic!("{name}: {error}"));
                if name.starts_with("valid_") {
                    assert!(
                        scr_parser::parse_with_diagnostics(&tokens).is_ok(),
                        "{name}: expected valid program"
                    );
                } else if name.starts_with("expr_") {
                    assert!(
                        scr_parser::parse_expression(&tokens).is_ok(),
                        "{name}: expected valid expression"
                    );
                } else if name.starts_with("limit_expr_") {
                    let error = scr_parser::parse_expression(&tokens).unwrap_err();
                    assert_eq!(error.code, "E0204", "{name}");
                } else if name.starts_with("limit_program_") {
                    let errors = scr_parser::parse_with_diagnostics(&tokens).unwrap_err();
                    assert!(errors.iter().any(|error| error.code == "E0204"), "{name}");
                } else if name.starts_with("reject_") {
                    assert!(
                        scr_parser::parse_with_diagnostics(&tokens).is_err(),
                        "{name}: expected parser rejection"
                    );
                }
            }
        }
    }
}
