# Core fiber diagnostic profiling

These diagnostics investigate the failed persistent-handle gate. They do not
replace the original acceptance reports or relax the 5% execution and 10 µs
stack setup budgets. Production source and the preserved workers remain intact.
Scheduler, event-loop and I/O work remain deferred.

## Handle bookkeeping

`handle_profile.rs` runs 8,192 operations per batch inside one active native
callback, with five warmups and 51 observations per process. `profile.py handles`
rotates eleven component/control phases over nine rounds. Callable analysis,
registration and the bounded session/stack pool are prepared before timing.
Each invocation result, zero world transfers and final admission are checked.
Components are isolated estimates, not additive percentages of the original gate.
The original gate pays the outer script/native call on every task; these batches
amortize it. Native handle/event envelope allocation remains outside both probes.

Native macOS 27.0.1 ARM64, Rust 1.99.1 diagnostic medians:

| Operation | ns per operation |
| --- | ---: |
| Empty dispatch/control | 2.2 |
| Parent ownership check | 4.8 |
| Admission and permit retirement | 7.7 |
| Warm callable cache lookup | 5.1 |
| Callable dependency guard, no native dependencies | 4.5 |
| Caller frame save/restore without invocation | 14.6 |
| Create and close modeled completed metadata | 34.1 |
| Direct invocation of `return 42` | 43.4 |
| Proof invocation with caller isolation/restoration | 61.5 |
| Guarded proof invocation | 64.1 |
| Full handle create/start/release | 108.2 |

The metadata phase creates a real admitted entry, sets its status to Completed
without executing a callable, then closes it. This synthetic phase includes an
extra checked slot lookup for that status change; it does not measure an actual
completed invocation. No running or suspended actor is bypassed.

Paired round differences put full-minus-direct at 64.9 ns, proof invocation
minus direct at 18.2 ns, and full minus guarded proof invocation at 44.2 ns.
The last difference includes admission, metadata, start/close validation, status
and current-handle guards. Separate phase timings cannot attribute that whole
difference to one function. A native stack sample independently finds parent
ownership/slot validation and frame teardown among the busy leaf functions.

The first focused optimization identified was avoiding duplicate slot validation
within a single close operation: `release` called `status` (which validates)
and then validated the same ticket again. Reuse a validated slot only where no
callback, cancellation or reentrant operation can invalidate it. Preserve checks
on every public operation, stale generations, ownership, cancellation and output
health. Also profile the parked-sibling scan in frame teardown before considering
an incrementally maintained count. The profiling stage applied neither change.

## Reusing validation when closing a completed handle

The focused follow-up reuses the first validated slot for terminal handles.
Closing a New or Suspended handle still cancels it and validates again after
forced unwinding, which may execute host destructors. Parent ownership, generation,
busy-state and closed-session checks remain in place. The caller-state guard and
callable proof are unchanged.

A close-specific regression covers unstarted, suspended and completed handles,
double close, stale closes after slot reuse, unchanged replacement status/admission,
stack reuse and collection of cancelled roots. Benchmark scripts, task timing
boundaries and fixtures match the preceding profiling stage. This is an isolated
experiment, with the earlier failed workers/reports retained for comparison.

The native macOS 27.0.1 ARM64 five-round follow-up measured **6.01%** median
tiny-task overhead, so it still fails the 5% execution gate. The other seven
synchronous case medians pass; stack setup is **2.00 µs** median per stack.
The separate ordinary-path run passes its same-build and preserved-direct
comparisons for this candidate. Earlier ordinary-control failures remain retained;
this rebuild does not resolve the layout sensitivity described below.

Nine rotated diagnostic rounds compare the previous profiling worker with this
candidate through the same component driver. Modeled create/close metadata is
7.44% faster by the median paired ratio (31.65 versus 34.18 ns), and the full
batched handle path is 2.32% faster (105.74 versus 108.65 ns). The direct-invocation
control's median paired ratio differs by less than 0.2%. All rounds are retained,
including a larger metadata difference in one round. These diagnostic batches
support a small bookkeeping improvement; they do not replace the complete-task
gate, establish production performance or isolate every build-layout effect.
Evidence and workers are under `target/fiber-close`. No further optimization or
production integration follows automatically from these results.

Copied-library debug and dist each pass 509 tests with three manual benchmarks
ignored. All-target/all-feature Clippy, Rust 1.85 all-target compilation, locked
metadata, formatting and 35 Python tests pass. Production runtime source remains
unchanged; full production workspace checks and the native CLI build were not
repeated for this private close-path change.

## Returning directly to a proven inline caller

The next focused change separates caller restoration from returning to a
coroutine controller. A proven non-suspending call restores the caller's cursor,
frames, source and private/readonly grants while retaining the world at the
caller Runtime. Parked peers' merged tracing roots remain installed. No peer scan,
detach or immediate reattach is needed before returning to that same caller.
The coroutine-controller path still scans and returns the world when a parked
peer may need to run. This uses a compile-time restoration mode rather than a
new shared counter or a new suspension boundary.

The new regression first reproduced two redundant transfers for each inline
call with parked peers. It then passes with zero inline transfers while two
peers are parked, and again with one peer remaining. It checks parent locals,
readonly constructor access, captured values surviving collection, non-LIFO
resume, exact total transfers and final scope reclamation. A separate regression
checks a Rust panic inside a proven inline call with a parked peer: caller world
ownership is restored and session teardown unwinds the remaining stack before
resources are released. No scheduler, timers or event loop are involved.

On native macOS 27.0.1 ARM64 with Rust 1.99.1, the five-round complete-task
comparison still fails: tiny-task median overhead is **5.89%**, above 5%.
Other seven synchronous case medians pass, and setup is **2.02 µs** median per
stack. The separate ordinary-path comparison passes for this build, including
its preserved-direct controls. Historical failures remain retained.

Nine rotated paired diagnostic rounds against the preceding close-validation
worker show 2.18% lower proof-invocation time and 1.99% lower full batched handle
time by median paired ratio. The controller-frame control differs by less than
0.1%, and the direct control is 0.68% slower. Every observation remains recorded,
including a larger proof-invocation difference in one round. These modest local
results do not replace the complete-task gate or establish production performance.
The exact two-transfer saving with parked peers is a separate regression result;
persistent-handle scaling/RSS and parked-peer throughput remain unmeasured.
Reports, workers and source snapshots are under `target/fiber-restore`.

Copied-library debug and dist each pass 511 tests, with three manual benchmarks
ignored. All-target/all-feature Clippy, Rust 1.85 all-target compilation, locked
metadata, formatting and 35 Python tests pass. Production runtime sources remain
unchanged; full production workspace checks and the native CLI build were not
repeated. The proof's eligibility rules and shared-output policies are unchanged.

## Borrowing identities for ownership checks

The next profiling pass measured parent ownership at 5.09 ns and a dependency-free
proof guard at 4.53 ns per diagnostic operation (empty dispatch: 2.17 ns).
Inspection of the preserved optimized worker showed reference-count increments,
decrements and a drop path in the ownership check: `native_identity()` creates
an owned `Rc` token, even when its only use is immediate pointer comparison.

The focused change compares borrowed `Rc` identities in the private parent-owner
check and proof preparation/revalidation. It keeps all comparisons, checks and
error ordering. Tokens retained by sessions, tasks, callables or native resources
still own their references. The production getter and native API are unchanged.

New regressions reject an identical callable from a different world, and reject
foreign create/start/resume/cancel/close operations without changing a live
handle's status or admission. The proper owner can still complete and close that
handle. Error kinds/spans and refusal of foreign callable admission are checked.
Benchmark fixtures, timing boundaries and the component driver are unchanged.

On native macOS 27.0.1 ARM64 with Rust 1.99.1, the initial five-round tiny-task
median is 4.47% above same-build direct, but 7.07% above the preserved direct
worker, so the complete gate remains stopped. One startup round reaches 8.29%.
A larger nine-round confirmation uses the **same executable**: tiny-task median
is **5.20%** above same-build direct and **7.28%** above preserved direct. Other
seven synchronous case medians pass in both runs. Setup passes at 2.07 µs and
2.34 µs respectively. Both reports and every observation are retained; the
confirmation does not replace the first run or change the 5%/10-µs budgets.

Nine paired diagnostic rounds against the preceding inline-restoration worker
show 8.95% lower modeled create/close metadata time and 4.01% lower full batched
handle time by median paired ratio. The direct control differs by 0.08% and the
admission control by 0.60%. The isolated owner phase is **31.79% slower**, while
the dependency-free proof guard is 4.26% faster. The owner no longer has a
separately emitted symbol in the optimized candidate, consistent with changed
compiler inlining; static code size or removing reference-count operations does
not guarantee lower latency for every isolated phase. These mixed component
results must not be summarized as every check becoming faster.

The ordinary-path comparison passes for this build. Persistent tiny-task
performance remains over budget against the preserved control, and the same-build
result crosses the boundary between runs. Before production integration, assess
that variability and the sensitivity of the copied test-worker control layout;
do not keep selecting rebuilds or relaxing the gate. Evidence is retained under
`target/fiber-validation`, including baseline component observations and raw
disassembly. No scheduler or event-loop work advances with this experiment.

Copied-library debug and dist each pass 513 tests, with three manual benchmarks
ignored. All-target/all-feature Clippy, Rust 1.85 all-target compilation, locked
metadata, formatting and 35 Python tests pass. Production source and the root
lockfile are unchanged; full production workspace checks and the native CLI build
were not repeated for this private experiment.

## Frozen public control follow-up

The [standalone control](../control/README.md) separates public invocation from
the copied unit-test executable. It freezes an ordinary-library worker, records
its script fixtures and hashes, and rotates repeated A/A controls plus main/worker
thread placement against the preserved/current test workers. Runtime size is
896 bytes in the ordinary library versus 1,296 bytes in the test worker on the
available native host. These layouts and callbacks are distinct; this diagnostic
bridge does not replace the existing acceptance gate or clear its failures.

## Callable-cache identity lookup experiment

An isolated candidate replaced `Weak::upgrade` followed by `Rc::ptr_eq` in the
private callable decision cache with direct pointer identity comparison. The
target argument owns a live strong reference. Every cached Weak keeps its own
allocation reserved even after its callable data is dropped, so a dead entry's
address cannot be recycled for a different live target while that entry remains.
The comparison never dereferences the cached pointer. Returned proof references
still retain their normal ownership; native-binding guards still run at start.

New regressions check that a negative decision releases callable data, does not
shadow a redeclared callable of the same name, and that cache capacity remains
bounded while new targets still receive fresh analysis after the cache is full.
Both tests pass on the baseline as well as the candidate. Existing rebinding,
foreign-world, cancellation, output and lifecycle checks remain in place.

An ordinary-layout component probe repeats a warm cache hit inside an active
native callback. It includes returned-proof identity checking and ownership,
amortizes outer invocation, and retains 51 observations after five warmups.
The pre-change nine-process baseline measures 5.90 ns median per cache hit.
Before/after component measurements rotate preserved workers. This component
is diagnostic; acceptance still uses complete tasks plus the frozen external
control, with same-process pairs as separate supporting evidence.

The nine-round interleaved component comparison finds no measurable improvement:
baseline and candidate are both about 4.17 ns per hit, with a median candidate /
baseline ratio of 1.0012. The earlier unpaired 5.90 ns observation remains
recorded; it cannot be compared selectively to the faster later candidate.
All paired component rounds remain, including larger differences in either
direction.

The candidate's nine-round full-task gate also fails: tiny-task median overhead
is 5.11% versus matching direct, with 2.13 µs stack setup. The separate paired
diagnostic reports 5.24% and 5.35% startup overhead, with 2.25 µs setup. Other
synchronous cases and external direct comparisons pass for this candidate;
those results do not override the failed tiny-task criterion.

The pointer-comparison candidate was **rejected** because its component benefit
was not established and the execution gate still failed. Final source restores
the original upgrade-based lookup. The new regression tests and component
profiler are retained, along with baseline/candidate worker files, copied sources
and every measurement under `target/fiber-cache`. No rerun after restoration is
presented as a new performance pass. Further optimization should target measured
lifecycle cost rather than assuming reference-count operations dominate it.

The restored final source passes debug/dist with 515 copied runtime tests,
two ordinary-library smoke tests and two doctests, plus all-target/all-feature
Clippy, Rust 1.85 compilation, feature-disabled compilation, formatting, locked
metadata and 52 Python tests. Production runtime source and root lockfile remain
unchanged; full production workspace/CLI checks were not repeated.

## Ordinary-layout lifecycle component follow-up

`native_lifecycle.rs` adds diagnostic batches to the copied ordinary library.
The production runtime and core prototype algorithms are unchanged. Sixteen
phases cover parent ownership, checked ticket lookup/checkout, output health,
current-handle restoration, inline caller frames, callable guards and complete
create/start/close paths. The ordinary-library smoke test runs every phase and
checks restored current-handle state, unchanged held-handle status, closed final
slots, exact borrowed-call counts, zero transfers, root-only admission and scope
reclamation. The generated module remains confined to the copied feature build.
Preparation tests cover both LF and CRLF injection.

`lifecycle_profile.py` rotates phase order across nine rounds, preserves every
raw observation and freezes the worker hash. Each phase runs 8,192 operations
per batch, with five warmups and 51 retained observations. The profile uses the
same 896-byte Runtime layout and fixed 2 MiB host thread as the ordinary worker.
Callable/session/stack setup is outside timing. Held handles for lookup/checkout
are created before timing and closed afterward; no running actor is skipped.
The metadata phase synthetically marks newly created metadata completed without
executing a task. New-close instead follows normal unstarted cancellation.

Native macOS 27.0.1 ARM64, Rust 1.99.1 diagnostic medians:

| Operation | ns per operation |
| --- | ---: |
| Empty dispatch/control | 0.94 |
| Parent ownership | 2.42 |
| Checked ticket validation | 3.69 |
| Ownership and ticket validation | 5.47 |
| New-entry checkout and lease return | 4.39 |
| Output health check | 2.79 |
| Current-handle guard | 3.15 |
| Inline caller-frame save/restore | 14.95 |
| Warm callable cache lookup | 4.04 |
| Dependency-free proof guard | 3.41 |
| Direct invocation | 40.71 |
| Proof invocation with caller isolation/restoration | 58.51 |
| Guarded proof invocation | 59.73 |
| Create/close modeled completed metadata | 26.92 |
| Create/close an unstarted handle | 35.43 |
| Full create/start/close | 95.15 |

Round-paired differences put full minus direct at 54.45 ns, proof invocation
minus direct at 17.78 ns, and full minus guarded proof invocation at 35.46 ns.
These differences are diagnostic estimates, not an additive attribution: phases
have different dispatch branches, inlining and included assertions; batched calls
amortize the outer invocation paid on every task by the acceptance benchmark.
The nine full-path process medians range from 95.02 to 95.39 ns. Lookup/control
phases have larger relative variation. No before/after speedup is established by
comparing these numbers with older workers or layouts.

The next investigation should inspect caller-frame restoration and admission /
metadata lifecycle code before selecting a focused candidate. Keep ownership,
generation, output-health, cancellation and unwind checks. The cache result from
the preceding experiment remains rejected. No full-task timing or setup gate was
rerun because no core algorithm changed; acceptance remains stopped at the last
failed report. No production integration follows from component timing.

The copied package passes 515 runtime tests in debug and dist, three ordinary
binary smoke tests and two doctests in each profile; all-target/all-feature
Clippy, Rust 1.85 checks, formatting and 56 Python tests pass. Source hashes
confirm production runtime and core prototype algorithms are unchanged. The root
workspace/CLI checks were not repeated. Evidence, raw observations, preserved
worker, source receipts and commands are under `target/fiber-lifecycle-profile`.
The available host is macOS 27, not the macOS 15 release baseline; Linux and
Windows remain pending. Nothing was committed or published.

Reproduce after preparing, validating and freezing a new ordinary-layout worker:

```sh
python3 -B benchmarks/fibers/world/lifecycle_profile.py --worker WORKER --output NEW_COMPONENTS.json --rounds 9
```

## Ordinary classes control

The subsequent [ordinary-layout candidate](native-layout.md) matches the public
control's 896-byte Runtime and preserves the stopped review decision: tiny-task
overhead is 6.27% against matching direct, with 2.30 µs stack setup. It retains
all older test-layout and bridge observations rather than treating a layout
change as an automatic performance pass.

Nine rounds with the **unchanged preserved workers** reproduce the classes direct
regression: candidate direct is 7.34% slower than preserved direct. Candidate
coroutine is 1.33% slower than preserved direct and 5.78% faster than candidate
direct. These are diagnostic ratios, not a throughput improvement claim.

Adding a sampling hold to both builds, plus the component profiler to the
candidate, changes that result: candidate direct is 1.44% slower than the rebuilt
reference direct, and coroutine is 1.78% slower. The same fixture, runtime source,
native compiler and optimized build settings are used. Native samples of these
rebuilt controls show the same broad evaluation, assignment, binding/property
lookup and string-comparison work. The seven inspected hot functions retain the
same instruction counts and instruction shapes after omitting addresses and
immediates; that comparison does not establish semantic or dynamic-count equality.

This demonstrates sensitivity to the diagnostic build. Code/data/stack layout
is a plausible cause; the precise hardware/compiler mechanism is **unresolved**.
The instrumented result cannot clear the reproducible failure in the original
worker. Keep both reports. A useful next control is a dedicated ordinary worker
whose benchmark entry/callback and layout remain stable when experimental tests
are added, followed by the same preserved-worker comparisons. Do not tune padding
or pick a favorable rebuild to obtain a pass.

## Reproduce

Build and validate before timing, with the native target and macOS deployment
setting required by AGENTS.md. Preserve executable hashes and source snapshots.
The new ignored diagnostic test is compiled into the copied runtime package;
the production workspace has no profiling or fiber feature added.

```sh
python3 -B benchmarks/fibers/world/profile.py handles --worker DIAGNOSTIC_WORKER --output NEW_COMPONENTS.json --rounds 9
python3 -B benchmarks/fibers/world/profile.py classes --worker CANDIDATE_WORKER --reference PRESERVED_WORKER --output NEW_CLASSES.json --rounds 9
python3 -B benchmarks/fibers/world/sample_profile.py --worker DIAGNOSTIC_WORKER --mode full --directory NEW_SAMPLE_DIRECTORY
python3 -B benchmarks/fibers/world/sample_profile.py --worker DIAGNOSTIC_WORKER --mode classes_direct --directory NEW_CLASSES_SAMPLE_DIRECTORY
```

Output paths must be new. Do not overlap benchmarks with builds/tests or stack
sampling. `sample_profile.py` is macOS-only and may need sandbox permission to
inspect its child. It samples a ten-second hold after warmup for three seconds,
checks successful worker completion, and retains the raw sample and manifest.
Classes sampling additionally requires a worker with the optional
`SCRIPTA_WORLD_PROFILE_SECONDS` hold. Ordinary timing explicitly sets that hold
to zero. Native sampling is diagnostic and cannot supply acceptance timings.

Local evidence is under `target/fiber-profile`, including the original-worker
confirmation, separate diagnostic builds, component observations, instrumented
controls, native samples and disassembly inspection. No samples are discarded;
the initial sandbox-denied sample attempt is retained alongside successful
approved captures. macOS 15 baseline, Linux and Windows remain unvalidated.
