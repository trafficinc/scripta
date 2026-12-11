# Scripta syntax fuzzing

Run these commands from the repository root. This standalone cargo-fuzz package
has its own lockfile and does not add libFuzzer to the interpreter's dependency
graph. Existing Proptest tests in `crates/scr-parser/tests/robustness.rs` continue
to run in the normal test suite.

## Target and checks

`lexer_parser` passes unmodified UTF-8 source to the lexer, the recovering program
parser, and the expression parser. It also checks one truncated token stream per
input. Invalid UTF-8 inputs are discarded because these APIs accept `&str`; bytes
are never decoded lossily. Syntax errors are expected outcomes.

The harness checks token ordering, terminal EOF, UTF-8 span boundaries, nested
interpolation tokens, sampled line/column positions, diagnostic spans, and spans
exposed by the AST's expression visitors. Panics and assertion failures remain
visible to libFuzzer. It does not catch panics or execute Scripta programs.

The source hard limit is **65,536 bytes**. Increasing libFuzzer's `-max_len` above
that value does not increase the harness limit. Seeds include tag-free and tagged
source, BOM/shebangs, Unicode with LF and CRLF, malformed syntax, numeric bounds,
interpolation, parser nesting boundaries, 10,000-level delimiters/operator chains,
and an exact-limit string literal. Seed bytes are preserved by `.gitattributes`.

## Setup

Coverage-guided runs require cargo-fuzz, a nightly Rust toolchain, and a native
C++ compiler. See the [Rust Fuzz Book](https://rust-fuzz.github.io/book/cargo-fuzz/setup.html).

```sh
cargo install cargo-fuzz --locked
rustup toolchain install nightly --profile minimal
cargo metadata --manifest-path fuzz/Cargo.toml --locked
rustc +nightly -vV
```

Use the native host reported by `rustc +nightly -vV` for `TARGET` below. On macOS,
set `MACOSX_DEPLOYMENT_TARGET=15.0`. Using `+nightly` selects the fuzz compiler
without changing Scripta's pinned toolchain or the user's default toolchain.
Fuzz-tool support is separate from the interpreter's release platform matrix.

## Bounded run

```sh
mkdir -p fuzz/corpus/lexer_parser
cargo +nightly fuzz run lexer_parser fuzz/corpus/lexer_parser fuzz/seeds/lexer_parser --target TARGET -- -dict=fuzz/scripta.dict -max_len=65536 -timeout=5 -rss_limit_mb=1024 -max_total_time=60
```

AddressSanitizer, coverage instrumentation, debug assertions, and overflow checks
are enabled by cargo-fuzz's default run configuration. The first corpus directory
receives generated inputs; the second supplies tracked seeds. Do not use the seed
directory as the writable output corpus. The dictionary supplies language tokens,
UTF-8 sequences, preambles, and malformed fragments.

This command bounds the campaign to roughly 60 seconds, individual executions to
5 seconds, and monitored resident memory to 1 GiB. libFuzzer's watchdogs are not a
strict OS memory sandbox. The harness only depends on syntax crates and registers
no interpreter, filesystem, process, network, or extension capabilities.

Generated corpus entries, crash/timeout/OOM artifacts, coverage, and build outputs
are ignored. The harness, dictionary, lockfile, and reviewed seeds are tracked.

## Reproduce and retain findings

Replay the exact artifact reported by libFuzzer, substituting its path:

```sh
cargo +nightly fuzz run lexer_parser fuzz/artifacts/lexer_parser/crash-HASH --target TARGET -- -runs=1 -max_len=65536 -timeout=5 -rss_limit_mb=1024
```

Keep the original artifact bytes and compiler/fuzzer versions while investigating.
Timeouts and OOMs need investigation too. Check whether the failure is in Scripta
or in a harness assertion; do not suppress a finding merely to keep fuzzing.
After reducing a finding, add a meaningful regression to the affected crate and
a small seed here when appropriate. A short clean run is not a security proof.

## Deterministic checks

Seed replay and harness linting use the pinned development compiler:

```sh
cargo test --manifest-path fuzz/Cargo.toml --lib --locked --target TARGET
cargo clippy --manifest-path fuzz/Cargo.toml --all-targets --locked --target TARGET -- -D warnings
cargo fmt --manifest-path fuzz/Cargo.toml -- --check
```

The library test replays the tracked seed directory without starting a mutation
campaign. Keep validation and commands in [development](../docs/development.md)
aligned when adding targets. Archive, HTTP/configuration, and bounded interpreter
execution targets are not implemented by this syntax harness.
