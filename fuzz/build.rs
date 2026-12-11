fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        for symbol in ["_libafl_main", "_LLVMFuzzerCustomMutator", "_LLVMFuzzerCustomCrossOver"] {
            println!("cargo:rustc-link-arg=-Wl,-U,{symbol}");
        }
    }
}
