#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if data.len() > 16384 { return; }
    let mut source = String::from("<?scripta\n");
    for chunk in data.chunks(3).take(128) {
        let a = chunk.first().copied().unwrap_or(0);
        let b = chunk.get(1).copied().unwrap_or(0);
        let c = chunk.get(2).copied().unwrap_or(0);
        let expr = format!("({} {} {})", b, ["+", "-", "*", "/", "%"][usize::from(c) % 5], c);
        match a % 5 {
            0 => source.push_str(&format!("echo {expr};\n")),
            1 => source.push_str(&format!("$x = {expr};\n")),
            2 => source.push_str(&format!("if (true) {{ echo {expr}; }}\n")),
            3 => source.push_str(&format!("$x = [{b}, {c}];\n")),
            _ => source.push_str(&format!("echo \"value\" . \"{b}\";\n")),
        }
    }
    let tokens = scr_lexer::lex(&source).expect("generated source must lex");
    scr_parser::parse(&tokens).expect("generated source must parse");
});
