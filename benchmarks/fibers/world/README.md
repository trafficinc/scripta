# Deferred world transfer on real coroutine stacks

This isolated ownership experiment runs the real interpreter on corosensei
0.3.4 stacks. Ordinary solitary tasks keep their language world at the same
Runtime address. A supported suspension transfers the owned world to a mailbox;
another task can then install it at a distinct Runtime address. A queued peer
also requires a handoff when the current task completes. With no peer admitted,
the root retains its world after completion, including after an earlier yield.

The production runtime has no fiber API, coroutine dependency or fiber feature.
Its `ScriptOutput::check()` policy-health hook lets borrowed adapters observe
cancellation/failure without writing or flushing; custom writers default to a
successful check. The
preparation script copies scr-runtime's Rust sources into a private Cargo test
package under target and appends one test-module hook. Every original byte and
the copied hashes are recorded; LF/CRLF preservation has explicit byte tests.
The hook adds these experimental sources inside the existing private ownership
probe, giving access to real runtime storage without publishing an experimental
interface. The generated package and its corosensei dev-dependency have a separate
lockfile. Both the copied crate and this package forbid unsafe code; only the
already reviewed upstream coroutine implementation supplies stack switching.

## Ownership and bounds

Only one task owns the world at a time. Suspended stacks retain exclusive borrows
of their own Runtime handles, which hold placeholder worlds while parked. Every
RefCell guard ends before suspension. Native callbacks retain no arena references
across transfer. Their script arguments/results are owned Values.

A bounded registry owns each parked task's scope cursor. The running collector
sees its own roots plus every parked cursor's active and temporary scope roots.
The idle mailbox also traces all parked roots. Tasks may resume in arbitrary
order; they do not need nested last-in-first-out scheduling. Tickets have checked
generations, admission is limited to 1–64 tasks, and aggregate tracing roots are
limited to 16,384. Admission failure precedes stack allocation. Stack size is
1 MiB; logical scope/value limits and these bounds are not a host heap cap.
The 64-task fixture retains exactly 129 live scopes (globals plus a parameter
scope and body scope per task), returning to one after completion or cancellation.

Globals, classes, callable/native identity, services and cleanup belong to the
world. Frames, source, private/readonly rights and evaluation buffers belong to
each execution. Instruction progress is cumulative across switches; output has
one shared emitted-byte ceiling. Task invocation supplies a scope-owned
`ScriptOutput` policy through the runtime's crate-private invocation helper.
Native generated/remaining byte hints read the current shared counter, including
writes made while their task was suspended. Cancellation and writer failure are
shared too; swallowing a failed native write cannot turn completion into success.
Ordinary public host invocation retains its per-invocation budget. The scoped
host adapter below adopts an existing parent output policy at an idle boundary;
active-script nesting and stdlib resource-policy validation remain required
before a public scope API or production integration.
World teardown closes native resources after tasks have
returned or unwound, including if the host omits explicit restoration. Weak native
callback captures avoid a mailbox/global-function reference cycle. Cancellation
and fatal failures retain the runtime's existing cleanup/finally policies.

Only the probe's explicit native suspension boundary is supported. Suspension
outside its coroutine output adapter or during module initialization returns a
typed error. There is no arbitrary native/FFI suspension, scheduler, timer, public
task syntax or HTTP/database adapter. Owned coroutine closures capture boxed
runtimes because corosensei limits transferred closure payloads to 1 KiB.

## Manually controlled fiber lifecycle

The isolated `lifecycle.rs` layer gives a scoped host controller checked `start`,
`resume`, `throw`, `cancel` and `status` operations. `scope` borrows a distinct
Runtime, an admission permit and a prepared stack. It rejects closed/stale permits
and overlapping fiber ownership before constructing the coroutine. An outer lease
outlives the coroutine, including if the controller forgets its Fiber wrapper.
Only owned Values cross the suspension boundary. This is a private experimental
Rust interface; it adds no script-visible class, syntax or production dependency.

| Current status | Accepted operation | Resulting status |
| --- | --- | --- |
| New | start | Suspended, Completed, Failed, Exited(code), Interrupted |
| Suspended | resume(value), throw(message) | Suspended, Completed, Failed, Exited(code), Interrupted |
| New or Suspended | cancel | Cancelled |
| Any terminal status | none | Explicit LifecycleError with operation and status |

`start` uses the arguments supplied at construction. `resume` supplies the result
of the pending suspension expression. `throw` injects the probe's catchable
ProbeError at that expression; its static-string payload is a prototype limit,
not a proposed public exception API. A failed assignment preserves its previous
value. An Event returns either a suspended Value or the original InvocationResult;
errors retain kinds, diagnostics and traces, and exits remain distinct from errors.
Status never substitutes for delivery of the original result.

The controller holds exclusive mutable access while a fiber runs, preventing
recursive resume through this interface. Host panics propagate and leave status
Poisoned if caught outside the fiber; the fiber cannot resume again. Explicit
cancellation and scope exit unwind the stack and restore world ownership before
the Runtime, stack or permit can be reused. This performs host RAII and releases
parked roots; it does not promise script finally execution under forced unwinding.
Cancelling one fiber leaves peers and their GC roots intact. Global interruption
is reported separately as Interrupted and retains the existing scope-wide policy.

The coroutine benchmark mode now drives this checked interface, including lease
acquisition/release and terminal teardown inside task timing. Compare with a
preserved pre-lifecycle worker using the existing reference controls. Allocation
and priming remain separately measured against the approved setup budget.

The native macOS 27.0.1 ARM64 lifecycle comparison (Rust 1.99.1, five rounds)
measured at most 1.23% median coroutine overhead against the same-build direct
control across eight synchronous cases, and at most 1.16% against the preserved
pre-lifecycle direct control. Stack setup measured 2.23 microseconds median.
All medians stayed within the 5% execution and 10-microsecond setup budgets.
Nine lifecycle regressions pass alongside the existing copied-runtime tests:
461 passing tests in both debug and dist, with two manual benchmarks ignored.
Clippy, Rust 1.85 all-target compilation, formatting and 27 Python tests pass.
Raw observations and source/executable receipts are retained under
`target/fiber-lifecycle`. Formatting the final module declarations produced an
executable byte-identical to the measured one. The existing 8/64-stack group
measurements remain lower-level ownership controls; they do not measure the new
checked controller at that scale. No production integration or platform support
claim follows from this isolated gate.

## Borrowing a host execution and its output

The private `parent.rs` adapter consumes a prepared root permit and borrows its
owning Runtime and an existing `ExecutionOutput`. It requires an idle global
cursor, no active frames/modules or lexical access grants, the matching world
identity, only the root admitted, and a healthy output policy. It does not reset prior instruction or
output charges. Entry from an active native/script call remains unsupported.

A local bridge lends the same output policy to the root and every admitted peer.
Native byte hints include output emitted before scope entry and by peers.
Writes, partial host failures, flush failures and cancellation retain the original
ExecutionOutput policy; failures remain visible to the parent after scope exit.
Suspension checks policy health but does not flush the host stream. The bridge
ends its short RefCell borrow before yielding. Script-driven explicit flushes
still reach the host writer. No fiber owns a fresh output quota or buffer.

The controller explicitly creates and drives peers. Admission is bounded before
allocating the peer Runtime. An idle root releases its world when a peer is
admitted, allowing a peer to run first or after a completed solitary root. This
does not require a scheduler. Bridge lifetimes prevent borrowed peers from
escaping the enclosing callback. The enclosing guard restores the world and
closes admission on success and host unwinding, after coroutine scopes unwind
even forgotten Fiber wrappers. Resource cleanup stays with the restored parent
Runtime; completing a child does not close resources needed by its peers.

`run.py --parent` measures prepared root fibers with this adopted policy against
direct invocation using the same existing ExecutionOutput. Scope entry, prior
prefix output, registration and stack preparation are outside task timing; the
checked per-fiber lease, stack entry, invocation, return and teardown are inside.
Stack allocation/priming keeps its separate 10-microsecond budget. Reference
workers use the same scripts through the earlier ordinary direct/coroutine paths;
their per-invocation accounting differs from the adopted cumulative policy.
Reports retain both same-policy and preserved direct controls. Existing group
controls do not measure this parent adapter at scale. The ordinary driver remains
a separate regression gate for the earlier isolated output path.

On native macOS 27.0.1 ARM64 with Rust 1.99.1, the five-round parent-output run
measured at most 3.61% median overhead against the same-policy direct control,
and at most 1.33% against the preserved ordinary direct control. Setup measured
2.45 microseconds median per stack. All case medians stayed within budget; one
native output-hint round measured 5.09%, and remains in the raw report. The
separate ordinary-path comparison also passed, with at most 2.21% coroutine
median overhead against its preserved direct control. Variability and negative
ratios do not establish a speedup. Reports and preserved inputs are under
`target/fiber-parent`. Twelve parent-scope regressions cover inherited budgets,
native hints before allocation, writer/cancellation failures, admission, identity,
peer entry order and unwind cleanup. These remain isolated host-scope results;
active-script nesting and production integration are not enabled.

## Entering from an active caller

`parent::active` parks the active native caller's cursor in the bounded registry
and lends its owned world to distinct prepared child Runtime addresses. Caller
frames and private/readonly grants stay at the caller's address. Children copy
diagnostic ancestry and class-resolution depth, use the original native call span,
and receive no caller lexical grants. Parent locals, temporary roots, shared
objects and callable identity remain visible to collection while children run.
On scope exit, the parent regains its exact cursor and cumulative instruction
progress, without running world cleanup for a child.

The boundary borrows the existing output through `ScriptOutput::check()` and the
same short-lived output bridge as the idle-host adapter. No writer borrow crosses
suspension. Entry during module initialization, with a foreign/busy world or with
pre-existing child admissions is refused. The parent occupies one admission slot;
all remaining children must fit the existing total capacity of 1–64. This is one
scoped active-parent entry, not recursively nested active scopes on the same
prepared registry. Children may resume in arbitrary order. A host panic propagates,
restores world ownership and discards the poisoned prepared child; the paused
script is not resumed after a host panic.

`run.py --active` measures the complete native boundary against ordinary reentrant
invocation of the same callable and arguments. Task timing includes scope entry
and exit, parent parking/restoration, admission, ancestry copying, prepared stack
entry, checked child invocation and teardown. Every task checks the exact result
and four world transfers even with no explicit yield. Explicit yields add two
transfers each. Prepared Runtime/stack allocation and priming stay outside task
timing and are measured separately. This gate must pass before moving into
standard-library interoperability; it does not change the agreed 5% execution
and 10-microsecond setup budgets.

The native macOS 27.0.1 ARM64 run with Rust 1.99.1 **fails this active-parent
gate**: the tiny task's five-round median overhead is 105.08% against ordinary
reentrant invocation. The other seven synchronous workload medians remain below
2.5%, and stack allocation/priming is 2.28 microseconds median. Four unconditional
world transfers and boundary bookkeeping dominate the tiny task. The earlier
ordinary fiber path still passes its 5% gate, and the separate production
interpreter before/after comparison passes after adding the output-health hook.
Raw reports and preserved sources/executables are under `target/fiber-active`.
No timing observations were discarded. Active-parent fibers remain experimental;
standard-library interoperability is pending behind this failed gate. The next
design must defer world transfer on the no-suspension path while retaining these
ownership, limit and diagnostic checks. The execution budget is not relaxed.

## Scoped no-suspension fast path

`parent::loan` temporarily reborrows the paused caller's Runtime for one scoped
child. Rust keeps the caller inaccessible for the coroutine's entire scope.
The guard saves lookup position, frame depth, source and lexical/readonly grants;
it clears the grants for child entry and restores the caller before returning.
Original caller roots and diagnostic frames stay in place. Admission still
charges both caller and child, validates identity/closed state and refuses module
initialization. Completed child calls defer global collection to the parent,
matching ordinary reentrant invocation, and check shared output failure before
delivering success. A short-lived RefCell borrow delegates the existing output
policy; none survives suspension.

A child that never suspends performs zero world transfers. Supported suspension
uses the existing owned-world mailbox and parked cursor roots. Cancellation,
forgotten wrappers and host/controller panic truncate child frames/roots, discard
spare child scratch after unwind and retain the caller's original frames and
rights. A completed loan with a parked sibling returns the world to the mailbox;
the outer scope restores the caller after the sibling finishes. The mixed test
uses a lower-level sibling with no output; shared-output multi-handle controllers
remain covered by the earlier adapter. The eager active-parent API remains
available and its failing historical evidence is preserved.

This is a **scoped** fast path. It does not allow a child to remain suspended
after the native caller resumes. A persistent PHP-style Fiber handle still needs
independent execution ownership, or a conservative eligibility rule that uses
borrowing only for a proven non-suspending call. Optimistic borrowing cannot be
treated as that proof. The follow-up below tests persistent handles privately;
no production fiber API is enabled.

The existing single-child active-parent regressions now run through the loan
path; the non-LIFO multiple-handle test retains the eager adapter. Five additional
regressions cover zero transfers after a prior yield, unstarted/started cancellation,
forgotten wrappers, constructor grants, scope reclamation, controller panic,
swallowed writer failure and a finished root with a still-parked sibling.

`run.py --loan` compares the complete loan boundary against same-build direct
reentrant invocation. With --reference, it rotates preserved `active_direct` and
`active_coroutine` controls; the latter measures the earlier eager candidate.
The report records those actual worker modes. Admission, caller isolation and
restoration, checked stack lifecycle and output finalization are inside task
timing. Runtime/stack preparation stays outside, with stack allocation/priming
still measured separately. Synchronous cases assert zero transfers; explicit
yields assert two transfers per yield.

On native macOS 27.0.1 ARM64 with Rust 1.99.1, all eight five-round case medians
passed the provisional 5% execution gate. Maximum same-build median overhead was
4.13% (startup), and maximum against the preserved direct control was 2.16%.
The startup task used about half the time of the preserved eager coroutine path.
Stack setup measured 2.48 microseconds median. Individual rounds varied: startup
had a 5.21% round and calls ranged from about -10.5% to +13.2%. No samples were
removed; the criterion remains the agreed median, and these results do not prove
a speedup or production performance. The separate ordinary-path comparison also
passed. Raw reports and source/executable snapshots are under `target/fiber-loan`.

## Persistent handles and conservative borrowing

The private `select::persistent` follow-up lets the parent continue between
separate native calls to create, start, resume, cancel and close a handle.
Potentially suspending or unknown callables own distinct Runtime/coroutine
handles. Every explicit suspension restores the parent's world before returning;
parked children retain roots and can resume in arbitrary order. New and completed
handles retain admission until closed. Closing retires the generation, so stale
handles cannot operate on a reused slot. Fixed-capacity metadata and stack pools
are prepared with the session; admission never allocates an extra stack.

Only a conservatively proven non-suspending user callable borrows the parent
inline, without a coroutine stack. The bounded scan accepts global, receiver-free
functions with simple expressions/control flow and literal output. Named native
calls require the ordinary non-reentrant native ABI; each retained native binding
is rechecked before start. Rebinding invalidates the proof and selects independent
ownership. User/dynamic calls, methods, captured environments, module loading and
unknown syntax select ownership. Defaults are scanned too. Limits are 128
parameters, 2,048 scanned nodes, depth 64, 16 native dependencies and 256 bytes
per dependency name; cancellation is checked during scanning. This relies on the
existing trusted native registration contract, not analysis of native machine code.
The bounded cache retains at most 64 callable decisions per session.

An owned child proxies output to the parent's existing policy while the parent
script is paused. Bounded write chunks, health checks and explicit flush commands
are serviced synchronously during start/resume; this is not a scheduler or event
loop. Byte hints refresh after parent writes. Output failure remains sticky even
when script catches the child error. World ownership stays with the child during
output service, and no writer or RefCell borrow survives script suspension.
The session execution driver unwinds all remaining children before native resource
cleanup. Cancellation performs host RAII, with the existing fatal/finally policy.

Twenty added regressions cover proof selection/rebinding and persistent lifecycle,
parent progress, non-LIFO resume, shared objects and UTF-8 output, exact instruction
limits, capacity/generation reuse, readonly isolation, diagnostic ancestry, exits,
cancellation, cleanup and host/writer panic.

This remains an isolated prototype with important restrictions. Only the parent
controls handles; child-driven nested fiber operations are refused. Diagnostic
ancestry is captured at start, rather than refreshed at each resume. The private
session execution driver is required for teardown ordering. Operations reject any
active module marker, including the marker used for an entry file, so these tests
use cached programs without a file path. CLI file execution and stdlib resource
integration are not established. Probe event lists and handles are experimental
test bindings, not a proposed public Scripta API.

`run.py --select` times handle creation, start, every resume, release, dependency
guards and execution ownership. Callable analysis and bounded pool preparation
are outside timing; script-visible handle/event envelope allocations are not timed.
The eight synchronous cases retain the 5% gate, while one/100-yield cases report
their additional work separately. Proven cases assert zero world transfers;
owned cases assert four transfers per start/resume. Preserved reference modes
are `loan_direct` and `loan_coroutine`. The ordinary driver separately checks the
earlier coroutine path. Neither driver measures persistent-handle scaling or RSS.

On native macOS 27.0.1 ARM64 with Rust 1.99.1, the first five-round persistent run
failed at 10.05% median tiny-task overhead. Preallocating metadata and removing
per-handle ownership allocations reduced it to **6.49%**, still above the agreed
5% threshold. Other same-build synchronous case medians stayed within 5%; setup
was **2.53 microseconds** median per stack. The preserved direct comparison also
flagged startup and the classes direct control. All observations and both workers
are retained under `target/fiber-select`; no samples were discarded. These failed
results block advancing this design into production integration. Scheduler, timers,
event-loop and I/O work remain deferred.

The separate ordinary-path run kept all same-build medians within 5%, but its
classes direct control was 6.58% slower than the preserved direct worker, so
that report also remains stopped for review. Copied-library debug and dist each
passed 508 tests, with two manual benchmarks ignored. All-target/all-feature
Clippy, Rust 1.85 all-target compilation, formatting, locked metadata and 32
Python tests passed. Production runtime source bytes match the previous gate;
full workspace validation and the native CLI build were not repeated here.
These results establish neither production performance nor other native platforms.

The [diagnostic profiling follow-up](profiling.md) separates admission, handle
metadata, callable guards and caller restoration. It reproduces the original
classes control failure and records the sensitivity of that result to a sampling
build. A focused close-validation reuse then measures 6.01% tiny-task overhead,
still above 5%, while its ordinary-path comparison passes. These results keep
production integration stopped. A subsequent inline-restoration change removes
two redundant world transfers per inline call with parked peers, but its tiny-task
median remains over budget at 5.89%. Borrowing identities for validation then
measures 4.47% initially and 5.20% in a larger unchanged-worker confirmation;
both runs fail the preserved-direct comparison. The follow-up records these
results and mixed component timings without promoting the failed gate.

The [ordinary-layout candidate benchmark](native-layout.md) then matches the
frozen public control's runtime layout. Its nine-round tiny-task overhead remains
above budget at 6.27%; production integration stays stopped.

## Build and review

Use the pinned compiler from the repository root and the native target from
AGENTS.md. On macOS set MACOSX_DEPLOYMENT_TARGET=15.0 for every Cargo command.
Preparation refuses to overwrite any existing output directory.

```sh
python3 -B benchmarks/fibers/world/prepare.py
cargo test --manifest-path target/fiber-world/Cargo.toml --lib --locked --offline --target TARGET deferred_probe
cargo test --manifest-path target/fiber-world/Cargo.toml --lib --release --no-run --message-format=json --locked --offline --target TARGET
```

Preserve the scr_runtime unit-test executable reported in Cargo's JSON, the
experimental sources, and the preparation receipt before further builds:

```sh
python3 -B benchmarks/fibers/world/run.py --worker PATH_TO_PRESERVED_EXECUTABLE --output NEW_REPORT.json
```

For a fresh runtime copy use prepare.py --output target/fiber-world-next, then
build that manifest and pass --prepared target/fiber-world-next to run.py.
Preserved source snapshots can be selected with prepare.py --runtime-source and
--probe-dir. Output directories must be direct children of target so the copied
runtime's existing fixture paths remain valid. Keep old evidence intact.

Run the copied package's full library tests in debug and dist, all-target and
all-feature Clippy, Rust 1.85 all-target compilation, formatting and the Python
report tests. Root-workspace production validation is a separate requirement
before any integration. These copied-source tests cannot establish a production
feature or release-platform support.

## Measurements

The driver uses five rounds with 51 observations after five warmups per process.
Mode/case order rotates. Parsing, registration, the prepared world and stack
allocation are outside task timing. Every task's exact answer is checked.

| Mode | Timed work |
| --- | --- |
| direct | Existing public Runtime invocation over an ordinary host stream |
| wrapper | Invocation through the ordinary synchronous task wrapper |
| coroutine | Prepared stack entry, invocation, return and scoped coroutine teardown |
| eager | Previous test-only ownership transfer on every task, as a diagnostic control |

The 5% median review threshold applies independently to wrapper and coroutine
execution for startup, arithmetic, calls, closures, classes, exceptions, output
and native output-hint workloads.
Synchronous cases assert zero world transfers. The explicit one-yield and
100-yield cases report added time per yield separately; they do not compare
different work against the synchronous 5% budget. A separate process allocates
and primes batches of eight stacks, retaining them until timing stops, and
checks the 10-microsecond median per-stack setup budget. Stack freeing is excluded.

Additional 8/64-task controls time first entry to suspension, collection with all
stacks parked, shuffled resumption/completion, and forced cancellation. Runtime,
coroutine and stack preparation are outside those group timings. These report
scaling costs, not a queued-task synchronous-throughput acceptance result. RSS
and long-duration retention remain unmeasured in this gate.

On the available native macOS 27.0.1 ARM64 host with Rust 1.99.1, the updated
five-round run measured 2.30% median startup overhead for prepared coroutines,
1.78% for the synchronous wrapper, and 2.37 microseconds median stack setup.
All synchronous case medians passed 5%. One-task explicit yield/resume added
about 0.33–0.38 microseconds per yield. With 64 parked stacks, resumption/completion
averaged about 6.3 microseconds per task, idle collection about 6.5 microseconds
per group, and forced cancellation about 4.3 milliseconds per group. These latter
costs include interpreter cleanup/tracing work and must inform scheduler design.
Small negative ratios do not establish speedups. Initial and updated raw reports
are retained separately under target/fiber-world; no timing outliers were removed.

The shared-output follow-up adds output-heavy and native hint/write workloads.
Its reference compiles the preserved pre-refactor runtime/probe with the same
instrumented benchmark source. Use --reference and --reference-report to rotate
reference direct/coroutine controls alongside the candidate. The reference receipt
must match the executable hash. Review both same-build overhead and complete task
time against the preserved direct control; a slower direct path cannot hide a
regression. Reports under target/shared-output retain all raw observations,
instrumented reference inputs and the ordinary interpreter before/after control.
On the same native host, the shared-accounting comparison stayed within 5% for
all eight task cases, including output and native hint/write loops; the largest
coroutine median against the preserved direct control was about 1.2%, with
2.07 microseconds median stack setup. The ordinary fresh-runtime sweep initially
flagged startup at 6.0%; its retained nine-round confirmation measured 0.51%
median with every round below 5%. The initial variability remains unexplained
and both reports are retained. These are provisional local results.

This is provisional evidence from a copied cfg(test) runtime layout. The macOS 15
baseline and native Linux/Windows validation remain pending. It establishes no
I/O throughput improvement or production-layout performance. Active-parent
integration, stdlib policies and production ownership remain before exposing an
API. Scheduler, timers, event-loop and HTTP/database work are deferred. Any
future scheduler belongs above the core primitives and requires its own gate.


## Local HTTP throughput experiment

The later [local HTTP experiment](http-experiment.md) uses the private ordinary
library prototype with a loopback-only nonblocking adapter and explicit polling
driver. It compares synchronous calls, blocking calls inside fibers and actual
overlapping HTTP requests, plus CPU work. It is separate from production APIs
and the existing execution/setup gates. The earlier statements deferring I/O
refer to core/production integration; this bounded experiment does not implement
a production scheduler, event loop, HTTP or database backend.
