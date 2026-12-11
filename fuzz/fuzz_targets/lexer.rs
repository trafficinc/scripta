#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if data.len() > 16384 { return; }
    let source = String::from_utf8_lossy(data);
    if let Ok(tokens) = scr_lexer::lex(&source) {
        assert!(matches!(tokens.last().map(|t| &t.kind), Some(scr_lexer::TokenKind::Eof)));
        assert!(tokens.iter().all(|t| t.start.offset <= t.end.offset && t.end.offset <= source.len() && source.is_char_boundary(t.start.offset) && source.is_char_boundary(t.end.offset)));
    }
});
