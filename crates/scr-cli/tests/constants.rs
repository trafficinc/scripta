use scr_cli::formatter;
use scr_runtime::{Runtime, Value};

#[test]
fn formatting_preserves_bare_constants_and_executes_with_lf_and_crlf() {
    let source = "$OPTION='variable';function option($value:int=OPTION):int{return $value;} $result=option(OPTION);echo LABEL;";
    for source in [source.to_owned(), source.replace(';', ";\r\n")] {
        let formatted = formatter::format(&source).unwrap();
        assert_eq!(formatter::format(&formatted).unwrap(), formatted);
        for text in [&source, &formatted] {
            let mut runtime = Runtime::new();
            runtime.register_constant("OPTION", Value::Int(10)).unwrap();
            runtime
                .register_constant("LABEL", Value::String("ok".into()))
                .unwrap();
            let program = scr_parser::parse(&scr_lexer::lex(text).unwrap()).unwrap();
            assert!(runtime.check_program(&program).is_empty());
            let mut output = Vec::new();
            runtime.execute_source(text, &mut output).unwrap();
            assert_eq!(output, b"ok");
            assert_eq!(runtime.get_global("result"), Some(&Value::Int(10)));
            assert_eq!(
                runtime.get_global("OPTION"),
                Some(&Value::String("variable".into()))
            );
        }
    }
}
