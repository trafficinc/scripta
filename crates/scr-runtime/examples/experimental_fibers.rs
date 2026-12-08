//! Run with --features experimental-fibers. This uses only the embedding API.
use scr_runtime::{ExecutionOutcome, Runtime, fibers::FiberOptions};

fn main() {
    let mut runtime = Runtime::new();
    let mut output = Vec::new();
    let outcome = runtime
        .execute_source_with_fibers(
            r#"
        function task($n) {
            $reply = Fiber::suspend($n);
            return $n + $reply;
        }
        $fiber = Fiber::create(task);
        $first = Fiber::start($fiber, [7]);
        echo $first[0] . "\n";
        $last = Fiber::resume($fiber, 35);
        echo $last[0] . "\n";
        Fiber::close($fiber);
        "#,
            FiberOptions { max_fibers: 4 },
            &mut output,
        )
        .expect("experimental fiber execution");
    assert_eq!(outcome, ExecutionOutcome::Completed);
    assert_eq!(
        runtime.get_global("last"),
        Some(&scr_runtime::Value::list(vec![
            scr_runtime::Value::String("completed".into()),
            scr_runtime::Value::Int(42),
        ]))
    );
    assert_eq!(output, b"suspended\ncompleted\n");
    print!("{}", String::from_utf8(output).unwrap());
}
