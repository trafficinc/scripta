# Execution-state and ownership gate

Gate one established bounded stack reuse and prepared-only admission on the
available native host. Its approved budgets remain 10 microseconds median setup
per stack and 5% overhead for ordinary synchronous task execution. Gate two must
establish safe execution ownership before a scheduler can run independently
suspended scripts in one shared language world.

## First step: explicit state boundaries

The current candidate extracts two private, inline structures from existing
runtime fields. It adds no allocation or public API for saving/restoring them.

| Storage | Current owner and purpose |
| --- | --- |
| ExecutionState | Runtime-local frames, argument buffers, optimized-call operand storage, instruction progress, lexical private/readonly rights, class-resolution depth, current source and active-module traversal |
| ScopeCursor | Current scope ID, active caller scope IDs and temporary receiver roots, owned inside the environment arena |
| Scope arena | Variables, functions, constants, classes, captured environments, module instances and collection/reuse metadata |
| Runtime identity | Native resource and callable ownership; remains unchanged across sequential execution and reentrant calls |
| Runtime host services | Policies/options, native cleanup registry, input/error streams and host configuration |

Both structures remain inline: no new Box/Rc/RefCell is introduced on evaluation's
hot path. Runtime still owns exactly one execution state and one cursor. The
collector reads the same active and temporary scope roots as before. The cleanup
registry remains the first Runtime field so teardown still closes registered host
resources before globals disappear. Existing optimization buffers retain their
bounded reuse behavior and cannot be lent simultaneously to another execution.

The functional regression exercises original-source LF/CRLF diagnostics through
nested host callbacks, lexical private/readonly rights after failure, unchanged
native identity, assignment preservation and cleanup. Existing runtime tests cover
exact instruction/scope/value limits, cancellation, captures, dynamic members,
module identity, optimized-call parity and resource cleanup.

## What extraction does not solve

The recursive evaluator holds &mut Runtime through function/native calls. A
suspended stack retains that exclusive borrow. Switching fields in the same
Runtime and borrowing it again from a peer stack would not be a valid ownership
model. These structures are not a coroutine context-switch API, and the code must
not park ScopeCursor independently while its arena's collector runs.

The next ownership step needs per-execution handles whose exclusive borrows are
distinct, with shared language storage accessed only through short-lived borrows.
This is a larger change than moving bookkeeping fields. In particular:

- Shared scope/object/module storage needs explicit access rules. No RefCell
  guard or borrowed arena entry may survive a suspension point; converting the
  current arena to Rc<RefCell<_>> alone would cause borrow conflicts.
- Every active or suspended cursor and temporary evaluation root must participate
  in tracing. Registration/removal must be bounded and failure-safe, and dropping
  one execution must not reclaim another's lexical environments or receivers.
- Function/class identity and native resource ownership must remain language-world
  identities. Replacing a Runtime with an unrelated one per fiber cannot provide
  shared closures or globals with PHP-style semantics.
- Private access and readonly initialization rights belong to the executing lexical
  call/receiver, not whichever fiber happens to run next. Reentrant calls and
  defaults must preserve their current rules.
- Instruction, scope, output and native-resource policies need an explicit parent
  execution budget so spawning/resuming cannot reset ceilings. Cancellation must
  not strand suspended roots or leak admission permits.
- The existing top-level cleanup registry closes world-owned resources. Completing
  a single child task must not run that registry while peers still use the world;
  the parent execution needs a joined/cancelled task lifetime before cleanup.
- Existing native/FFI calls remain non-suspending until an adapter establishes safe
  argument/result ownership and a supported suspension boundary. Foreign pointers
  or borrowed interpreter data cannot be retained across arbitrary callbacks.

These requirements are design constraints, not newly implemented semantics.
Scheduler/timers and async HTTP/database adapters remain later gates.

One candidate to investigate is exclusive handoff of owned world storage between
distinct execution handles at a declared suspension boundary, rather than broad
interior mutability throughout the evaluator. That candidate still needs parked
cursor roots, parent budget accounting, module-initialization rules and parent-owned
cleanup. It must be proven with real interleaving/GC/cancellation tests before
adoption; the production extraction does not implement handoff. The test-only
prototype below investigates a limited, nested version of this candidate.

## Test-only world-handoff prototype

The private environment/handoff_probe.rs unit-test module moves an owned world
between two distinct Runtime addresses at a reentrant native callback boundary.
Each address retains its execution-local buffers and lexical rights. An RAII
guard restores the world and parent's lookup position on normal return, script
failure and host unwinding. World
storage includes identity, globals, classes, caches, host services and cleanup;
child invocation uses the parent's output writer and does not run top-level
cleanup. Instruction progress continues from the parent. Diagnostic ancestry,
recursion depth and class-resolution depth carry across; private and readonly
rights remain execution-local. Suspension during module initialization is refused.

The arena carries the nested chain's active/temporary scope roots. The guard
lends the diagnostic frame buffer instead of copying its ancestors, remembers
the parent lengths and removes child frames/roots before restoration.
Tests run the real evaluator with collection inside child work, shared objects
and callables, LF/CRLF scripts, failed assignments, private/readonly access,
instruction/recursion/scope/output ceilings, cancellation and host unwinding.
This lending only supports nested last-in-first-out execution. It does not
provide a bounded root registry for arbitrary resume order, independent coroutine
stacks, a scheduler, or a public suspension API. Production builds exclude the
entire module. No unsafe code or dependency is added.

Build an optimized unit-test executable and select the scr_runtime executable
reported by Cargo (compiler-artifact with profile.test=true):

```sh
cargo test -p scr-runtime --lib --release --no-run --message-format=json --locked --offline --target TARGET
python3 -B benchmarks/fibers/handoff.py --worker PATH_TO_UNIT_TEST_EXECUTABLE --output target/world-handoff/comparison.json
```

Add --reference PATH_TO_PRESERVED_EXECUTABLE to measure the earlier direct and
handoff paths in the same run. The driver rotates all four process modes and
reports both relative handoff costs and changes against the preserved direct
control. A slower candidate direct control cannot hide a regression.

Use MACOSX_DEPLOYMENT_TARGET=15.0 on macOS. Preserve the executable before further
builds. The driver alternates direct/handoff order over five rounds, collecting
51 observations after five warmups per mode/case. Exact results are checked on
every task. The handoff mode reuses a prepared idle handle. Setup, stack allocation,
coroutine switching and scheduling are excluded; the existing 10-microsecond stack
setup budget is not measured here. Both modes use the same cfg(test) runtime
layout, so this cannot establish production-layout performance. JSON retains raw
samples, source/compiler/platform identity, per-round ratios and the 5% review.

The first native ARM64 run exceeded the budget for the minimal task: median
slowdown 16.26% (about 1.14 to 1.32 microseconds per task). The other five cases
were within 5%. This candidate remains test-only. Ownership transfer on every
tiny task needs optimization or a design that defers it until actual suspension,
followed by another paired benchmark. Independent resume/GC ownership still needs
its own tests before scheduler work. No performance improvement is established
by small negative ratios within timing noise.

The follow-up transfers only world-owned fields, lends ancestry buffers, and
uses a prepared boxed handle so checkout moves a pointer rather than the whole
Runtime. The private prepared type establishes the empty-placeholder invariant
at setup. Its lease rejects busy admission without fallback allocation. A Rust
unwind restores the parent world and poisons/discards the child handle; ordinary
script errors and exits permit reuse. Tests cover these boundaries, including
child frames/scopes left behind by host unwinding. This adds no production
allocation, API or dependency: all these types remain in the unit-test module.

Successive preserved candidates measured tiny-task overhead around 15.3%, 12.0%,
6.9%, 7.3% and 7.3%. Inlining hints measured about 7.0% and established no clear
benefit; the current candidate omits them. The selected prepared/poison-aware
candidate remains above 5%, with the other five workload medians within 5%.
All attempts, including noisy rounds, remain in separate local reports. This is
a diagnostic for the small ownership boundary, not evidence of a production
runtime regression or a complete shared-fiber acceptance test. The next design
should defer transfer until actual suspension, then measure synchronous tasks
and explicit yield/resume separately. The approved budgets remain 5% median for
complete synchronous task execution and 10 microseconds median stack setup;
this experiment still does not remeasure stack setup.

## Deferred transfer on coroutine stacks

The [separate copied-runtime probe](world/README.md) follows the eager-handoff
failure with real independent coroutine stacks. It defers world movement until
suspension or completion with queued peers, owns every parked cursor in a bounded
registry, and keeps lexical rights on the appropriate execution. Its updated
native run passes the provisional synchronous execution and stack setup budgets.
The original eager-handoff evidence remains unchanged. This follow-up still adds
no production runtime API, dependency, scheduler or asynchronous I/O backend.

## Before/after measurement

The execution_state_bench example uses the real scr-runtime evaluator. Parse once
outside timing; measure fresh Runtime construction, execution and drop; validate
the exact result for every observation. Cases include startup, arithmetic, typed
calls, private-field methods, captured closures, discarded closure scope churn,
and caught exceptions/finally. No standard-library or external I/O is needed.

Before editing the runtime, build and preserve the baseline example and native CLI:

```sh
cargo build -p scr-runtime --example execution_state_bench --release --locked --offline --target TARGET
cargo build -p scr-cli --release --locked --offline --target TARGET
```

Preserve copies under target/execution-state/ along with compiler/revision,
source/fixture/lockfile hashes and binary hashes. Build the candidate with the
same commands after its focused tests. On macOS set MACOSX_DEPLOYMENT_TARGET=15.0
for build/test/Clippy commands; use the repository's native target.

```sh
python3 -B benchmarks/fibers/state.py --reference target/execution-state/baseline-bench --candidate target/aarch64-apple-darwin/release/examples/execution_state_bench --output target/execution-state/comparison.json
```

Substitute the native target/path on Linux/Windows, including .exe on Windows.
The driver defaults to five rounds, five warmups and 51 observations. It alternates
reference/candidate process order across cases and rounds, reports raw samples and
runtime struct size, and applies the 5% review threshold independently to every
case. It never overwrites prior evidence. No builds/tests should run concurrently
with timing. Startup is in-process runtime startup, not CLI process launch.

Use --case startup (or another case) with more samples/rounds for a focused
confirmation after variability appears. Such reports explicitly mark the full
case set as absent and cannot substitute for a complete gate run. Preserve the
initial observations alongside confirmations; do not discard anomalous rounds.

Validate focused runtime tests, native dist tests, the existing fiber probe tests,
the Python report tests, workspace default/all-feature tests, formatting and
all-target/all-feature Clippy. The benchmark fixture must be byte-identical in both
builds. Timing on one native platform cannot establish Linux/Windows or release
packaging support. This step's performance result does not establish safe shared
execution; that requires the additional ownership work above.
