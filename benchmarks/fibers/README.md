# Fiber experiment and benchmark gates

Gate one is an isolated stackful-coroutine feasibility and cost experiment.
The [ownership gate](ownership.md) begins with a private runtime bookkeeping
extraction and a real-interpreter before/after benchmark. Neither adds a public
fiber/task API, async syntax, a scheduler or a new native ABI. The experimental
coroutine dependency remains outside the default runtime/CLI graph. The later
[opt-in embedding feature](../../docs/experimental-fibers.md) declares it only
behind `experimental-fibers`.
Review the evidence from each gate before adopting that section or starting the
next one. Nothing is committed or published by this workflow.

Core implementation work remains shared ownership and a
[checked, manually controlled lifecycle](world/README.md#manually-controlled-fiber-lifecycle).
A separately authorized [local HTTP experiment](world/http-experiment.md) now
measures actual I/O overlap through an isolated nonblocking adapter and explicit
polling driver. Production scheduler, timers, event-loop and I/O integration
remain deferred; the later gates below describe separate future work. The
throughput experiment does not clear the stopped core execution gate.

The [frozen public invocation control](control/README.md) investigates test-worker
layout and timing variability using an independently built ordinary-library
control. It is diagnostic evidence, not a replacement for the stopped fiber gates.

## Gates

1. **Stack and interpreter experiment:** verify suspension through nested calls,
   resume values, injected exceptions, cancellation, limits and ownership cleanup.
   Measure synchronous execution, stack creation, switching, and retained memory.
   A median synchronous slowdown above **5%** triggers review. This is the agreed
   review threshold, not a noisy CI test or automatic authorization to integrate.
2. **Runtime integration:** design per-fiber execution state and shared-value/GC
   ownership. Benchmark the synchronous path against a preserved pre-change build,
   alongside many live/suspended fibers. Resolve stack bounds, execution cleanup,
   diagnostics and supported suspension boundaries before adopting core fibers.
3. **Scheduler and timers (deferred):** bounded runnable/waiting tasks, structured
   lifetime, fairness, cancellation and error propagation. Benchmark scheduler overhead,
   timer latency and memory growth separately from network latency.
4. **HTTP integration:** nonblocking transport progress, bounded bodies and existing
   TLS/policy rules. Compare equivalent local delayed HTTP fixtures against the
   existing cURL multi/batch implementation, including throughput, CPU, tails,
   cancellation and memory. Public endpoints are not benchmark fixtures.
5. **Database integration:** evaluate each backend independently against its
   current worker implementation, using controlled database fixtures. Measure
   concurrency, connection/transaction ownership, query cancellation and memory.
6. **Web request scheduling:** only after request-state isolation is designed,
   compare the current worker model with multiple suspended requests per worker.
   Check bounded admission, tail latency, cleanup and fault isolation.

The first gate and the initial bookkeeping step of the ownership gate have
experiments here. The ownership follow-up adds a test-only, nested world-handoff
prototype and [paired benchmark](ownership.md#test-only-world-handoff-prototype).
Independent shared execution, scheduler and I/O integration still need their own
correctness/benchmark evidence and the repository's required native validation.

The [deferred-transfer follow-up](world/README.md) now exercises independent real
coroutine stacks over a shared world, bounded parked GC roots and arbitrary resume
order. It compiles a recorded copy of the runtime as a separate test package;
production integration, scheduling and I/O remain subsequent work.

## Lazy allocation and bounded stack reuse

The gate-one follow-up keeps synchronous evaluation on the existing direct path.
Constructing a StackPool creates no coroutine stacks; execute_sync neither checks
out a stack nor borrows pool state. Only an explicit spawn checks out a stack.
The pool caps both live fibers and cached stacks. Admission failure occurs before
allocating a stack, and excess returned stacks are freed rather than cached.
Configuration accepts 1–4096 live fibers and 0–max_live cached stacks. These are
experiment bounds, not proposed production defaults or a process heap cap.

Every checkout still creates a fresh Runtime, globals, bridge, options and output.
Completed fibers return only their stack allocation to the cache after interpreter
state has dropped. Dropping an unstarted or suspended fiber first releases its
captured state/unwinds its Rust stack, then caches the finished allocation. RAII
releases admission even during allocation/cleanup failure; host-panic unwinding
discards the stack. Clearing the idle cache leaves checked-out fibers alone.
The previous limitation on script finally/foreign suspension still applies.

The separate version-two worker protocol and pool.py driver compare five modes:

| Mode | Measured work |
| --- | --- |
| direct | Original direct execution; no pool |
| lazy | Direct execution through a configured, empty pool; zero stack allocation |
| fresh | Allocate/start/complete/free an unpooled stack on every observation |
| first | First checkout from a new empty pool; allocate a stack, execute and return it to the cache |
| pooled | Checkout/execute/return a previously used stack, with a fresh interpreter |

Scripts, programs and pool configuration are prepared outside timing. All modes
include RuntimeOptions creation, runtime setup/execution/drop, and result transport.
The first mode's cold pool is never primed, even after warmup trials; dropping
that pool and freeing its cached stack happens after its measured checkout.
The pooled mode is explicitly primed once before observations. Worker assertions
require exactly one allocation for the warm pool, one allocation and no reuse
for every first-mode pool, and zero allocations for the lazy mode. Completion
and interpreter cleanup precede a stack's return to the cache.

Mode order rotates within each trial and case order reverses between rounds.
The 5% review applies separately to startup/arithmetic/calls/maps for lazy, first
and pooled execution. A fast warm pool cannot override a first-fiber failure.
Fresh-stack results are retained as the control. The script-suspend case is
reported separately; its explicit suspension work is not a synchronous-path gate.
This remains warm-process, in-process runtime startup, not CLI launch or cold OS
startup. Review individual rounds as well as their median; retain noisy runs.

After the timing trials, memory controls measure bare runtimes and unpooled script
fibers. Additional processes exercise the lazy path and retain live pooled fibers.
Pooled checkpoints are before/retained/cached/dropped: finish all live scripts,
retain at most eight cached stacks, then clear the cache. The driver verifies
admission/cache counts at every checkpoint and records RSS at each. The lazy
control repeats synchronous executions while retaining no runtimes or stacks.
Allocator retention can keep RSS above baseline after both runtime drop and cache
clear; ownership cleanup has separate deterministic tests.

Build/validate with the commands below, then run this follow-up on an idle host:

```sh
python3 -B benchmarks/fibers/pool.py --worker target/fiber-probe/TARGET/release/scripta-fiber-probe --output target/fiber-probe/stack-pool.json
```

It defaults to five rounds, five warmups and 51 observations per mode, plus memory
trials at 64 and 256 operations/fibers. The report records raw timings, per-mode
threshold reviews, source/worker hashes and memory checkpoints. It never overwrites
an existing report. Use --skip-memory only for a timing-only run; this cannot
establish the cache's resident-memory behavior. Earlier v1 worker commands and
gate-one evidence remain usable, with their original worker preserved separately
when comparing historical builds.

## Explicit preallocation and first-task accounting

The optional preallocation follow-up adds explicit host setup to gate one. It
does not advance the runtime/scheduler/I/O gates. Run it after the same validation
and release-worker build, with a new evidence path:

```sh
python3 -B benchmarks/fibers/pool.py --preallocate --worker target/fiber-probe/TARGET/release/scripta-fiber-probe --output target/fiber-probe/preallocation.json
```

`StackPool::preallocate(target, cancellation)` fills the idle cache to at least
the target, within both cache and total-live-plus-idle ceilings. It runs an empty
Rust coroutine on each new stack through the safe API, then extracts the finished
stack. No interpreter, script, function default or extension initializer runs
during preparation. This touches only the pages needed by that empty coroutine;
it does not guarantee that every future script/native call's stack pages are
resident. `new` and the ordinary synchronous path remain lazy.

Preparation stages allocations off-pool. Allocation failure or cooperative
cancellation drops staged stacks and preserves the old cache; counters retain
successful allocation attempts even if those stacks were rolled back. Checks
run before work, between allocations and before committing the prepared cache.
Repeated preparation at the same target does not allocate again. Preparation
respects checked-out fibers and does not increase configured ceilings.

The version-three timing protocol retains all five previous modes and adds:

| Measurement | Included cost |
| --- | --- |
| preparation | Explicitly prepare one stack in a new empty pool, without script execution |
| prepared | First actual script execution on that prepared stack, including interpreter creation/drop and return to the cache |
| prepared_total | Contiguous preparation plus first script execution; no omitted setup interval |

Each prepared observation starts with a new empty pool, even after benchmark
warmups. The worker checks that preparation allocates exactly one stack and the
first actual task reuses it. The driver checks per-observation accounting between
setup, first execution and total. Pool configuration and final cache disposal
remain outside timing, matching the earlier first-mode scope. Both prepared
execution and the inclusive total are compared to the 5% threshold, along with
the previous lazy, cold-first and warm-pool gates. Moving cost to setup therefore
cannot automatically change an overall failure to a pass. Small improvements
or regressions need review across rounds; the experiment does not claim a cold
OS-cache or CLI-process startup result.

The additional memory trial records before/prepared/retained/cached/dropped RSS
and allocation/reuse counters. It prepares at most eight stacks, then retains 64
or 256 live script fibers. Demand beyond the prepared cache allocates more stacks
within the live ceiling; preallocation is not a promise of allocation-free bursts.
After completion the idle cache is bounded at eight, and clearing it frees those
stack allocations. RSS may remain elevated because of other allocator retention.
Earlier reports, worker protocols and reference binaries remain separate.

## Separate setup budget and prepared-only admission

The approved follow-up policy separates setup from task execution: preparation
may take at most **10 microseconds median per stack**, while synchronous task
execution retains the **5% overhead review threshold**. This is a benchmark
review policy, not a hard wall-clock deadline. The earlier inclusive reports
remain valid observations; their higher setup-plus-first-task cost is still
reported. Neither this policy nor an experiment passing it authorizes production
integration, shared-runtime semantics or unvalidated platforms automatically.

`spawn_prepared` checks both live admission and cached availability before changing
state. An empty cache returns WouldBlock without allocating a stack, even when
the live ceiling has spare capacity. It also rejects calls after the cache has
been cleared until explicit setup replenishes it. Ordinary `spawn` retains its
allocation-on-demand behavior for comparison. A prepared-only host must handle
admission failures; there is no task queue or scheduler in this experiment.

The version-four protocol measures the prepared first task through this stricter
entry point. The configured ready-phase memory trial prepares eight stacks in
an eight-live/eight-cached pool, checks that the ninth admission fails without
allocation, then completes/releases/clears all eight. The larger 64/256-fiber
allocation-on-demand controls remain separate. Named checkpoints distinguish
setup RSS from live-fiber RSS; additional setup checkpoints do not change which
point supplies retained-memory growth.

```sh
python3 -B benchmarks/fibers/pool.py --preallocate --setup-budget-us 10 --worker target/fiber-probe/TARGET/release/scripta-fiber-probe --output target/fiber-probe/ready-pool.json
```

In addition to the prior cases and inclusive totals, this mode measures preparing
one and eight stacks directly. Each trial starts with an empty pool; pool
configuration and final cache disposal are outside timing, matching the earlier
setup scope. It records raw total observations, then divides each fixed-size
batch's median by its stack count. No script or interpreter runs in these setup
trials. Target order alternates between rounds. The setup budget applies both to
these batch measurements and to the setup segments in the script workload cases.

With --setup-budget-us, the task gates are lazy synchronous execution, warm reuse,
and prepared-only first execution; cold allocation and inclusive totals remain
diagnostics rather than task gates. Without that explicit option, the earlier
inclusive 5% review remains in force. The report requires evidence for both setup
batch sizes and rejects allocation-allowed prepared-task measurements. It retains
all costs so a different policy can be reviewed against the same observations.

## Dependency and implementation boundary

The standalone package has its own Cargo.lock and is outside the production
workspace. It pins corosensei 0.3.4, whose manifest declares Rust 1.59 and
MIT OR Apache-2.0 licensing. This standalone experiment requires Rust 1.89,
matching its production workspace dependencies. Cargo resolves dependencies for
that minimum. Native validation with the pinned toolchain does not itself prove
a build on the minimum compiler.

Corosensei supplies stack allocation/switching and unwind-on-drop through safe
public APIs. Its implementation contains platform-specific unsafe code; this
experiment's own Rust code forbids unsafe code. Upstream lists Linux x86-64,
Darwin ARM64 and Windows x86-64 as supported, but each needs native evidence
before production adoption. This package is not part of release packaging.

Each coroutine owns one complete Runtime. This proves independent interpreter
stacks, not shared-runtime PHP fiber semantics. No mutable Runtime is reused
while a peer's stack holds a borrow. A test-only `Probe::suspend` native callback
passes a pending value through an output flush adapter, whose borrowed yielder
can suspend safely without a `'static` lifetime cast or thread-local tricks.
It is a benchmark bridge, not a proposed output contract or public API. Do not
copy it into production I/O. No foreign-extension stack is suspended by the probe.

Ordinary completion and injected catchable exceptions preserve normal interpreter
control flow. Dropping a suspended stack releases Rust-owned values; it does not
execute script `finally` blocks or establish production fiber cancellation rules.
Core cancellation still follows the existing fatal-control-flow behavior.

Script stacks request 1 MiB each; raw switch-only trials use 64 KiB. These are
experimental sizes, not validated safe bounds for all supported script recursion
or arbitrary native callbacks. Stack reservation is not resident memory, and RSS
is not a measurement of virtual address reservation or exact allocator ownership.

## Build, validate and measure

Run from the repository root with its pinned toolchain. Substitute the native
target. On macOS set MACOSX_DEPLOYMENT_TARGET=15.0; omit it on other platforms.

```sh
cargo fetch --manifest-path benchmarks/fibers/Cargo.toml --locked --target TARGET
cargo fmt --manifest-path benchmarks/fibers/Cargo.toml -- --check
cargo test --manifest-path benchmarks/fibers/Cargo.toml --locked --offline --target TARGET --target-dir target/fiber-probe
cargo test --manifest-path benchmarks/fibers/Cargo.toml --profile dist --locked --offline --target TARGET --target-dir target/fiber-probe
cargo clippy --manifest-path benchmarks/fibers/Cargo.toml --all-targets --all-features --locked --offline --target TARGET --target-dir target/fiber-probe -- -D warnings
python3 -B -m unittest discover -s benchmarks/fibers -p 'test_*.py'
cargo build --manifest-path benchmarks/fibers/Cargo.toml --release --locked --offline --target TARGET --target-dir target/fiber-probe
python3 -B benchmarks/fibers/run.py --worker target/fiber-probe/TARGET/release/scripta-fiber-probe --output target/fiber-probe/gate-one.json
git diff --check
```

Windows executables have an `.exe` suffix. Build/test before measuring, and do not
run other builds, tests or benchmarks concurrently with the timing trials.
Output JSON paths must be new files; earlier evidence is never overwritten.
The driver defaults to three rounds, each with three warmups and 21 measured
samples per mode. Direct/fiber order alternates within a round; case order reverses
between rounds. Scripts are parsed once outside timing. Each execution uses a
fresh runtime and the same registered probe function. Script-fiber timings include
stack allocation, runtime setup, execution and runtime cleanup; direct timings
include the same runtime work without stack allocation/switching.

The 5% review compares the median of round-level fiber/direct median ratios for
startup, arithmetic, function calls and map updates. Startup remains a gate even
when allocating a stack dominates a trivial script. The worker's
`synchronous_review_case` flag identifies the three longer execution cases;
the Python review additionally includes startup. Inspect
individual rounds and raw paired observations too; the review is not statistical
proof of equivalence. Any individual round above the threshold is separately
flagged for variability review even when the median is below it; retain the first
run and use a larger confirmation run before interpreting inconsistent results.
The production synchronous path has not been changed, so
these comparisons measure the proposed execution wrapper's cost, not a regression
in the shipped CLI.

The nested script-suspend case compares the same native/output bridge with and
without stack switching. Its overhead includes value transport and bridge work;
the raw-switch case separately measures a yield/resume round trip with allocation
excluded. The raw-create case includes allocating, starting, completing and
dropping each stack. Do not interpret these as network throughput results.

After timings, separate processes retain 64 and 256 bare runtimes, raw suspended
coroutines, and suspended script runtimes. At before/retained/dropped checkpoints,
the parent samples current RSS using /proc on Linux or ps on macOS. Unsupported
platforms record unavailable RSS while still validating checkpoint order and
completion. Sampling on macOS may need sandbox approval. Use --skip-memory for a
timing-only report; that does not establish memory behavior. Freed allocator pages
may remain resident after drop. Small differences and fixed process overhead make
these observations estimates, not precise per-fiber allocation counts.

Reports record revision, compiler, native OS/architecture, worker and source
hashes, root lockfile hash, raw observations, median/p95, and memory checkpoints.
To reassess existing complete observations with the current gate logic, without
rerunning timings or altering the input report, use:

```sh
python3 -B benchmarks/fibers/run.py --assess target/fiber-probe/gate-one.json --output target/fiber-probe/gate-one-review.json
```

The assessment records the input report and reviewer hashes. Keep both artifacts;
an older report's original review label does not replace the current assessment.

Local evidence belongs under target/, not in the public performance table or
release assets. Stage one cannot establish shared-runtime behavior, I/O throughput,
web capacity, production stack safety, or Linux/Windows support from macOS alone.

References: [corosensei API](https://docs.rs/corosensei/0.3.4/corosensei/),
[dependency manifest](https://github.com/Amanieu/corosensei/blob/v0.3.4/Cargo.toml),
[repository benchmark methodology](../README.md).


## Experimental embedding integration decision

Following the local HTTP experiment, the user accepted proceeding with opt-in
core integration despite the historical 5–6% tiny-task overhead. Existing failed
reports are retained without promotion or threshold edits. The
[experimental runtime API](../../docs/experimental-fibers.md) now owns execution
and teardown, supports entry-file ancestry and uses 2 MiB stacks. Public
handle/event envelope costs and the larger stacks require separate measurement;
the old 1 MiB/private-API receipts are not measurements of this new boundary.
Default CLI behavior, production scheduling and production I/O remain separate.


## Explicit CLI trials

The later [CLI opt-in](../../docs/experimental-fibers.md#command-line-trials) is
available only in feature-enabled builds, per run/check invocation. The
[CLI process benchmark](cli/README.md) compares frozen ordinary/experimental
binaries with startup, setup and cleanup included. It does not replace the
private-lifecycle gate or the first public API measurements above. Scheduler,
timers and production I/O integration remain deferred.

The [public suspend/resume probe](suspension.md) measures already-started fibers,
different resume orders, useful work between yields, separate setup/completion,
and repeated cancellation/teardown resource and RSS observations. It retains the
5% execution and separate 10 µs setup review budgets; it adds no runtime changes.
