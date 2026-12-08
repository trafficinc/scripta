# Public suspend/resume benchmark

This probe measures the existing experimental embedding API. It adds no scheduler,
timers, event loop or I/O adapter, and makes no production runtime changes.

Build from the workspace root using the native target, repository toolchain and
MACOSX_DEPLOYMENT_TARGET=15.0 on macOS. Preserve prior working-tree changes and
freeze the worker before any subsequent build can replace it:

```sh
cargo test -p scr-runtime --example fiber_api_bench --features experimental-fibers --locked --target TARGET
cargo clippy -p scr-runtime --example fiber_api_bench --features experimental-fibers --locked --target TARGET -- -D warnings
cargo build -p scr-runtime --release --example fiber_api_bench --features experimental-fibers --locked --target TARGET
```

Copy `target/TARGET/release/examples/fiber_api_bench` to a new local evidence
directory, then use its frozen path. Append `.exe` on Windows. With cached
dependencies, `--offline` is appropriate. No builds or tests may overlap timing.

```sh
python3 -B benchmarks/fibers/suspend.py --worker FROZEN_WORKER --output NEW_TIMING_DIRECTORY --rounds 7
python3 -B benchmarks/fibers/suspend.py --worker FROZEN_WORKER --output NEW_MEMORY_DIRECTORY --memory-only
python3 -B benchmarks/fibers/suspend_sample.py --worker FROZEN_WORKER --output NEW_SAMPLE_DIRECTORY --case fiber
```

Native macOS sampling also accepts `--case direct` and `--case setup`. Sampling
and macOS RSS queries may require host permission. Linux reads `/proc` for RSS;
other platforms may report unavailable RSS. Stack sampling requires macOS.

## Boundaries and controls

Both modes execute the identical script `step(state, chunk, reply)` function.
It adds 0, 100 or 10,000 integers to per-task state and consumes reply `1`. Direct
execution invokes that function through `InvocationContext::invoke`. Fibers invoke
it inside a suspended script frame. The host resumes with `1`, and the fiber
updates its state and yields it back. State identifiers distinguish every fiber;
checked final values account for every completed unit of work.

Execution timing starts after all handles have been created and started to their
first suspension. Each measured cycle contains one public resume and subsequent
yield, including argument/event checks, values, interpreter dispatch, shared
state transfer and the driver loop. Completion uses a null reply after timing;
completion/close has a separate timer. No timer includes parsing. These numbers
are public API costs, not bare coroutine switches or network throughput.

The host's scoped invocation context cannot look up runtime bindings. The cached
AST passes native callable identifiers to the measuring callback. This uses the
public Program/Runtime embedding interfaces; it adds no namespaced callable
reference syntax to Scripta and adds no wrapper call to measured resumes.

Configurations cover one fiber, four fibers with FIFO/reverse/rotating order,
and sixteen with rotating order. Each order visits every fiber once per round.
Schedules are precomputed for one period, outside timing. A 256-function dummy
native registry checks completion costs; no dummy function executes. It does not
represent the complete standard library. Cycles per fiber are 256, 64 and 4 for
the three work sizes. Each process records two warmup and seven measured paired
batches, alternating direct/fiber order. Seven process rounds reverse case order,
retaining 49 measured pairs per configuration across 16 configurations.

Group entry and tail are separate aggregate measurements. Entry includes native
binding registration, stack/runtime preparation and initial script declarations;
it is not divided by capacity to claim a per-stack cost. An independent supporting
probe records raw 2 MiB DefaultStack allocations and representative boxed
Runtime-plus-stack preparation, holding allocations until each batch ends. It
matches the ingredients of PreparedFiber::new but does not instrument that private
constructor. Allocation drops are outside these setup timers. The first 32 of
144 allocations per kind/process are warmups. Results cannot silently promote the
separate 10 µs production stack-setup review budget.

## Cleanup and memory

Separate release-worker processes reuse one runtime for 128 groups of sixteen
fibers under normal completion, explicit cancellation, implicit group teardown,
and interruption. Every suspended native frame holds a 64 KiB allocation, while a
script closure captures task state. Exact drop counts must reach sixteen per group
before the persistent native execution-cleanup callback runs. All seven temporary
fiber bindings must disappear, and ordinary execution must work after every group.
Interruption is cleared only after the expected fatal result. Stale handles are
cleared; no explicit garbage collection is forced to improve the observations.

The parent samples current RSS before, while sixteen frames are parked, after
groups 1/32/64/96/128, and after runtime drop. Checkpoints block until acknowledged.
This is sampled residency, not continuous peak RSS or allocated/live heap bytes.
Freed allocator pages can stay resident. There is no direct-mode RSS control;
these measurements cannot attribute all growth to fibers or prove absence of leaks.

The repeated-run regression checks actual suspension, native drop ordering,
persistent callback behavior and runtime reuse without interactive RSS pauses.
Protocol tests reject debug workers, incomplete pairs, failed resource receipts,
mixed profiling modes and execution durations of zero. Empty direct setup/cleanup
phases may round to zero at the host clock's resolution. Explicit LF/CRLF byte
fixtures validate worker receipts.

## Native observation

Native macOS 27.0.1 ARM64, Rust 1.99.1, target aarch64-apple-darwin,
MACOSX_DEPLOYMENT_TARGET=15.0. Revision b4b3733e35522d7b621fb11905d95d293b29cd8d
plus the recorded working tree. Production runtime source matches the previous
JSON-optimization candidate. No runtime optimization was made for this experiment.

| Fibers / resume order | Work iterations per yield | Fiber/direct paired ratio | Added µs/cycle |
| --- | ---: | ---: | ---: |
| 1 / FIFO | 0 | 4.602 | 1.467 |
| 4 / FIFO | 0 | 4.750 | 1.439 |
| 4 / reverse | 0 | 4.779 | 1.442 |
| 4 / rotating | 0 | 4.749 | 1.439 |
| 16 / rotating | 0 | 5.695 | 1.785 |
| 4 / rotating | 100 | 1.665 | 1.519 |
| 4 / rotating | 10,000 | 1.011 | 2.029 |
| 16 / rotating | 10,000 | 1.020 | 3.839 |

Ratios are medians of paired observations. Added time is separately summarized;
it need not equal a ratio of displayed medians. All five large-work configurations
have median overhead between 0.8% and 2.0%. Tiny and medium work exceed the 5%
review threshold. Adding 256 dummy bindings leaves sixteen-fiber tiny-work cost
similar (ratio 5.726) while completion/close rises from 4.854 to 16.924 µs/fiber.
Resuming four fibers in different orders has similar observed cost; this does
not establish equivalence under all workloads.

Raw stack allocation has a 0.958 µs median; representative Runtime-plus-stack
preparation has a 16.167 µs median. Full group entry medians are 107.500 µs at
capacity one, 166.792 µs at four, and 426.667 µs at sixteen in the tiny-work cases.
Those aggregate entries are not stack allocation timings. Overall status is
**STOP_FOR_REVIEW**: representative preparation exceeds 10 µs and small-work
execution exceeds 5%. Large-work medians do not promote historical failed gates.

Three-second native samples recorded 349 samples in detach and 326
in attach out of 2,160 main-thread samples (about 31% inclusive) during suspension;
none were in environment collection. The direct hold also had no collection
samples. The group-lifecycle hold recorded 1,449/1,808 samples in ContextOptions
construction (about 80% inclusive), including 1,129 in current-directory lookup.
It runs both setup and teardown, not an isolated constructor timer. Counts from
parent/child frames overlap and must not be added together. Holds have different
work counts/durations and provide attribution, not comparative speed measurements.
The first optimization candidate is redundant default host-context construction
for placeholder runtimes; that requires a separate reviewed implementation and
new measurements. Suspension bookkeeping is another independent cost.

All four memory scenarios released 2,048 native guards each (8,192 total) before
cleanup. RSS grew from roughly 2.6–2.7 MiB before execution to 6.1–6.3 MiB after
128 groups, and remained resident after runtime drop. The last 64 groups added
roughly 32–128 KiB depending on the scenario. This bounded observation shows correct
resource release and retained residency, not an established memory plateau or
proof of leak-free long-running behavior. Longer soaks and allocation evidence
would be needed for that claim.

Local evidence is in `target/fiber-suspension/`: build/source/binary hashes,
`timing-final/`, `memory-final/`, three `sample-*` directories and `review.md`.
Initial failed harness receipts and earlier complete timing observations remain
retained. The memory harness was corrected to declare functions once and register
one persistent cleanup callback, with a regression added before the final run.
Validation passed: three example tests, 23 existing fiber integration tests,
example Clippy with warnings denied, Rust 1.85 example checks, formatting,
70 Python tests and git diff --check. These benchmark/example additions leave
the previously validated runtime implementation unchanged. Prior full workspace
validation receipts remain unchanged. Native macOS 15, Linux and Windows evidence
remains pending. No scheduler, timers, event loop, commits or publication.

## Preparation follow-up and experimental core status

The follow-up replaces unused host snapshots in carrier/prepared runtimes with
inert context and no capabilities. The caller's complete world is attached before
script execution. A shared constructor initializes the supplied options directly;
ordinary default construction still captures host context once. New regressions
cover supplied context/limits, fresh identity, inert storage, and shared context
mutations across parent/child yields. No scheduler, timer or event loop was added.

The same native compiler/target/deployment baseline was used. Seven interleaved
old/new process rounds preserve the prior worker and its receipts. Setup medians
exclude the same 32 allocation warmups per process; the supporting probe now
mirrors inert runtime construction instead of default host-context construction.
It includes cloning prebuilt inert options, outside host-snapshot work. These are
still representative ingredients, not instrumentation of the private constructor.

| Observation | Before | After | Median paired after/before |
| --- | ---: | ---: | ---: |
| Representative preparation per stack | 16.812 µs | 1.188 µs | 0.067 |
| Public group entry, one fiber | 105.625 µs | 44.541 µs | 0.422 |
| Public group entry, four fibers | 183.667 µs | 52.291 µs | 0.305 |
| Public group entry, sixteen fibers | 426.792 µs | 76.459 µs | 0.169 |

The supporting preparation measurement is below the 10 µs review budget. Group
entry includes fixed setup and initial script work; these aggregate values are
not per-stack timings. Separately displayed medians and paired ratios differ.
Ordinary direct-call controls changed by -0.2% for tiny work and -0.1% for CPU
work; enabled-group direct medians changed by +1.3% and approximately 0.0%.
Individual rounds vary, including a tiny control above 5%; all observations remain
retained. These measurements establish no sustained ordinary regression above 5%
and do not claim zero overhead.

Rerunning all sixteen suspension configurations retained 49 measured pairs each.
Tiny resume/yield still adds about 1.5–1.8 µs per cycle; large-work median overhead
is 0.5–1.0%. The driver correctly retains STOP_FOR_REVIEW for small-work execution
above 5%. Historical failed gates are not promoted. Experimental finalization
accepts this documented limit; it is not production performance acceptance.
The unchanged CLI driver observed fiber/default paired medians of approximately
-0.7% startup, +2.1% CPU, +3.4% JSON and +2.0% file in this diagnostic run.
Negative startup overhead is noise; synchronous speedup is not established.

The new public group-lifecycle sample recorded zero ContextOptions/default or
current-directory frames in 1,926 main-thread samples, versus 1,449/1,808 default
context frames previously. This confirms removal of repeated host acquisition
from the held group loop, not from ordinary default Runtime construction.

Cleanup probes again released all 8,192 native guards before persistent cleanup
callbacks. Sampled RSS remained resident after runtime drop at approximately
4.9–6.2 MiB, with variation between scenarios. This is not a live-heap or leak-free
claim. Longer-term residency and arbitrary native stack/ABI interoperability remain
outside the established evidence.

`target/fiber-preparation/` retains paired controls, the repeated full suspension
run, memory checkpoints, the setup sample, worker/source/binary hashes and
validation logs. Native macOS ARM64 validation passed: 1,607 default and 1,643
all-feature workspace tests, 622 optimized runtime tests, three benchmark example
tests, all-target/all-feature Clippy with warnings denied, Rust 1.85 CLI checks,
collection checks, formatting, 70 Python tests and 20 native CLI example checks.
Both ordinary and experimental SQLite-enabled CLIs and the benchmark worker were
rebuilt locally. Native macOS 15, Linux and Windows remain pending.

The manually controlled core is complete for default-off experimental trials,
with documented limits. Scheduler, timers and production I/O integration stay
separate. No commits, publication, release packaging or dependency changes.
