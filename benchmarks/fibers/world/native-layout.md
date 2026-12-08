# Ordinary-layout fiber benchmark

This isolated follow-up builds the existing private fiber prototype inside a
copied runtime library with ordinary layout. It does not enable a production
feature or API in the repository workspace. The generated package alone declares
`fiber-probe`; the real scr-runtime manifest and sources stay unchanged.

The preparation script enables only the private ownership/prototype modules.
It leaves the runtime's `cfg(test)` fields, counters and optimization controls
disabled in the executable's library. Both direct and fiber modes prepare the
same bounded session/cache/stack pool and register the same captured callback.
The callback selects ordinary invocation or handle create/start/resume/release.
The frozen public control remains an independent, minimal external comparison.
The candidate and external control report identical Runtime size/alignment:
896 bytes on the audited macOS ARM64 host, versus 1,296 in the old test worker.

Script fixtures are byte-matched to the frozen control. Parsing, registration,
callable analysis and bounded preparation stay outside timing. Admission,
invocation, policy checks and handle lifecycle stay inside. The host uses the
same fixed 2 MiB thread placement as the frozen control. No scheduler or I/O
adapter is added. The new measurements cannot erase earlier failed reports.

## Preparing and validating

Run from the root with the pinned compiler and native target. On macOS set
MACOSX_DEPLOYMENT_TARGET=15.0 for Cargo commands. Preparation refuses to overwrite
an existing directory; it records original/copied hashes for runtime and probe
sources and preserves LF/CRLF in targeted edits.

```sh
python3 -B benchmarks/fibers/world/prepare_native.py --output target/fiber-native-next
cargo generate-lockfile --manifest-path target/fiber-native-next/Cargo.toml --offline
cargo test --manifest-path target/fiber-native-next/Cargo.toml --all-features --locked --offline --target TARGET
cargo clippy --manifest-path target/fiber-native-next/Cargo.toml --all-targets --all-features --locked --offline --target TARGET -- -D warnings
cargo build --manifest-path target/fiber-native-next/Cargo.toml --release --locked --offline --target TARGET
target/fiber-native-next/target/TARGET/release/scripta-native-world-probe smoke
```

Use offline lock generation only with cached dependencies; an intentional first
fetch requires network access. The generated package pins the existing corosensei
0.3.4 and serde_json 1.0.157 versions in its own lockfile. It retains unsafe-code
prohibition and is not a release target. Windows executables have `.exe` suffixes.

The copied legacy module gets a non-test dead-code allowance because its older
host-controller APIs are not all called by this worker. Its legacy LIFO constructor
uses test-only Bindings inspection and stays test-only, along with its test helper
registration/imports. Those assertions and all existing regressions still compile
and run in the test build. No resource or ownership check on the ordinary
worker's measured or smoke execution paths is disabled.

Tests alone are insufficient to validate this layout: the copied library's unit
tests still use test layout. The worker's `smoke` mode and its binary integration
test call the ordinary library. They run all ten fixtures in both direct and fiber
modes, check exact results/output/ownership transfers, then exercise parent
progress, parked captured values, collection, inline execution, non-LIFO resume,
cancellation and stale handles. The optimized worker refuses test-layout timing.

Preserve the executable, preparation receipt, lockfile and source hashes. The
driver checks the copied inputs against their receipt and each executable against
its build SHA256. A receipt uses `{"worker":{"sha256":"..."}}`.

```sh
python3 -B benchmarks/fibers/world/native_run.py --worker FROZEN_NATIVE_WORKER --worker-receipt NATIVE_BUILD.json --prepared target/fiber-native-next --control FROZEN_PUBLIC_CONTROL --control-receipt PUBLIC_BUILD.json --output NEW_COMPARISON.json --rounds 9
```

The output must be new. Do not overlap timing with builds, tests or profiling.
Mode order rotates, case order reverses, and two external-control samples use
the exact same frozen file. Each process keeps 51 observations after five warmups.
The eight synchronous cases retain the 5% median review independently against
matching direct and external direct controls. The direct path itself must also
stay within 5% of the external control. Setup allocates/primes batches of eight
stacks and retains the 10 µs median-per-stack budget. Explicit one/100-yield cases
report extra time separately. Script-visible handle/event envelope allocations,
persistent scaling/RSS and stdlib resources remain outside this gate.

## Native observations

On macOS 27.0.1 ARM64 with Rust 1.99.1, the nine-round run **fails** the gate.
Tiny-task median overhead is 6.27% against matching direct and 5.02% against
the frozen public control. Stack setup passes at 2.30 µs median per stack.
The other seven fiber/matching-direct medians pass. The exceptions matching
direct control is 5.29% above the public control, independently stopping that
case even though its fiber/direct comparison is below 5%.

Round-level differences remain substantial: startup fiber/direct ranges from
-1.68% to +13.50%, and other workloads have larger deviations. All observations
are retained. Equal Runtime size/layout removes the known test instrumentation
difference; it does not establish deterministic timings or explain every direct
control difference. Negative ratios are not evidence of a speedup.

Debug/dist each pass 513 copied library tests, the ordinary-library smoke test
and two doctests. All-target/all-feature Clippy, Rust 1.85 all-target compilation,
feature-disabled library compilation, formatting, locked metadata and 48 Python
tests pass. Local evidence and earlier failed preparation/check attempts remain
under `target/fiber-native`. The first compile exposed a legacy test-only
inspection helper; preparation now guards only that unused legacy constructor
and its registration, leaving the assertions intact for tests. An overly broad
import matcher was also tightened to top-level declarations. These corrections
do not change the core fiber algorithm.

Production integration remains stopped. The [same-process paired diagnostic](paired.md)
alternates direct/fiber batches to investigate process-state variance while
retaining this failed report and the frozen external controls. It does not
automatically replace the agreed gate. Module/file-entry,
parent-only control, start-time ancestry, session-driver teardown, stack safety,
stdlib interoperability, retention/scaling and other native platforms remain
pending. Scheduler, timers, event loop and HTTP/database work stay deferred.
