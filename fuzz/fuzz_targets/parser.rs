#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if data.len() > 16384 { return; }
    let source = String::from_utf8_lossy(data);
    if let Ok(tokens) = scr_lexer::lex(&source) {
        let _ = scr_parser::parse_with_diagnostics(&tokens);
    }
});
