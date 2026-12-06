fn main() {
    println!(
        "cargo:rustc-env=SCR_EXTENSION_TARGET={}",
        std::env::var("TARGET").unwrap()
    );
}
