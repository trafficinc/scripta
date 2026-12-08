# Frozen public invocation control

This standalone package measures the same ten script fixtures as the copied
world experiment through public `Runtime::invoke` and reentrant native
registration. It builds scr-runtime as an ordinary library, without `cfg(test)`
fields/counters or the private world prototype. Its only direct dependencies
are the existing runtime and pinned serde_json used for fixture/report JSON.
Its lockfile is independent of the production workspace and the fiber experiment.
Nothing is added to release packaging.

Preparation, parsing and native registration are outside timing. Each process
runs five warmups and 51 observations, using 2,000 invocations per startup
observation and five per longer case. Every invocation checks its result, and
output cases verify the exact cumulative bytes. The default host placement is
one fixed 2 MiB Rust worker thread; `main` measures on the process main thread.
This is benchmark placement, not a Scripta scheduler or concurrent script API.

The direct callback contains only normal invocation. The test worker instead
retains captured prototype state and dispatch branches. Native output accounting
still comes from the normal runtime invocation policy. The unused `Probe::collect`
fixture binding is a no-op in this control; none of the ten fixtures calls it.
The suspension fixtures use a synchronous value/checkpoint callback and are not
part of the eight synchronous bridge cases.

## Build and preserve

Run from the repository root with its pinned compiler and native target. On
macOS set MACOSX_DEPLOYMENT_TARGET=15.0 for Cargo commands.

```sh
cargo test --manifest-path benchmarks/fibers/control/Cargo.toml --locked --offline --target TARGET --target-dir target/fiber-control-build
cargo clippy --manifest-path benchmarks/fibers/control/Cargo.toml --all-targets --all-features --locked --offline --target TARGET --target-dir target/fiber-control-build -- -D warnings
cargo build --manifest-path benchmarks/fibers/control/Cargo.toml --release --locked --offline --target TARGET --target-dir target/fiber-control-build
target/fiber-control-build/TARGET/release/scripta-fiber-control startup thread
```

Windows executables use `.exe`. Copy the worker to a new evidence directory,
record its SHA256 in a JSON receipt shaped as `{"worker":{"sha256":"..."}}`,
and preserve the sources, compiler, native OS/architecture and lockfile. Freeze
that executable for all subsequent comparisons. Do not replace the reference
when adding or modifying unrelated experimental tests.

Two native macOS builds from independent target directories have identical
code/data section hashes. Their full files differ by 48 bytes confined to the
Mach-O UUID and code-signature metadata; full SHA256 hashes are retained too.
The measured worker is one fixed file, not a normalized or stripped substitute.
Dependency and symbol inspection confirms the standalone control does not
depend on the fiber experiment package or link its world/coroutine modules.
This section records macOS 27.0.1 ARM64 evidence, not other-platform validation.

## Diagnostic bridge

`../world/control.py` checks fixture identity, worker hashes, exact results,
output and all observations. It rotates two samples of the **same** public
thread control (A/A), a public main-thread control, current ordinary/direct and
selected fiber modes, plus preserved ordinary/loan-direct controls. Case order
reverses and mode order rotates between rounds. The public main/thread comparison
helps identify sensitivity to host placement; A/A records repeatability without
changing the executable.

```sh
python3 -B benchmarks/fibers/world/control.py --control FROZEN_CONTROL --control-receipt CONTROL_BUILD.json --candidate TEST_WORKER --candidate-receipt CANDIDATE_BUILD.json --candidate-source CANDIDATE_SNAPSHOT/benchmark.rs --reference OLD_TEST_WORKER --reference-receipt OLD_BUILD.json --reference-source OLD_SNAPSHOT/benchmark.rs --output NEW_BRIDGE.json --rounds 9
```

Output paths must be new. Fixture extraction supports LF/CRLF and rejects drift
from the literal source table. The control reports its actual script source.
Build/test before timing; do not overlap measurements with builds, tests or
profilers. Keep the initial failed control packaging/rebuild observations as
well as the final standalone artifacts in local evidence.

The bridge is **diagnostic**. It does not replace the stopped 5% execution /
10 µs stack setup gate, nor clear historical failures. On the native audit host,
the public Runtime is 896 bytes versus 1,296 in the test worker. Extra test
fields/counters, callback captures and host layout can all influence timing;
the byte-size difference alone does not explain a percentage slowdown.
The current fiber prototype still uses test layout. Fair production-layout
fiber acceptance needs a corresponding isolated candidate worker before any
production API is enabled. This control establishes neither persistent fiber
scaling/retention nor HTTP/database throughput.

## Native bridge observations

The nine-round macOS 27.0.1 ARM64 run with Rust 1.99.1 retains all 576 process
measurements, each with 51 observations after five warmups. Median ratios are:

| Case | Public A/A difference | Current test direct vs public thread | Fiber vs its test direct |
| --- | ---: | ---: | ---: |
| Startup | +0.42% | +3.66% | +5.36% |
| Arithmetic | +0.00% | +5.26% | +0.07% |
| Calls | -0.03% | +4.14% | +3.06% |
| Closures | +0.18% | +1.24% | +0.66% |
| Classes | -0.11% | +1.46% | +0.83% |
| Exceptions | -0.18% | +8.47% | +0.11% |
| Output | +0.15% | +1.57% | -0.33% |
| Native output hints | -0.26% | +0.49% | +0.35% |

These ratios are diagnostic comparisons between the described implementations.
Negative ratios do not establish speedups. Public main/thread median differences
stay within 1.15%. Public A/A medians stay within 0.43%, but closure round eight
has a B/A ratio of 0.774: A's entire process is slower, with both halves of its
observations near the same elevated level. That process, its raw samples and
all other rounds remain in the report. The cause of this process-level variation
is unresolved; a frozen executable does not guarantee deterministic execution time.

The test direct path can exceed the public control by more than 5% before fiber
entry. The distinct runtime layouts, test instrumentation and callbacks prevent
attributing all of that difference to fibers or to Runtime's byte size. The
tiny fiber case also remains above 5% against its own test direct path. Keep the
existing gate stopped. The next fair candidate comparison needs the isolated
fiber worker running with ordinary library layout and matching control setup,
while retaining this frozen external control and the old failed reports.

Local receipts, raw observations, source/dependency hashes, section comparisons
and validation logs are under `target/fiber-control`. macOS 15 baseline, Linux
and Windows validation remain pending. No production fiber API, scheduler,
event loop or I/O integration is enabled by this work.
