# Experimental manually controlled fibers

The `scr-runtime` Cargo feature `experimental-fibers` enables an opt-in embedding
API. It is disabled by default and is not a stable language or native-extension
ABI commitment. Ordinary Runtime execution and CLI execution without an explicit opt-in do not
register fibers. There is no scheduler, event loop, timer, async HTTP or database
backend in this feature.

The manually controlled core is implemented and available for opt-in trials.
Lifecycle, suspension, cancellation, resource cleanup and performance limits are
covered by the [public suspension benchmarks](../benchmarks/fibers/suspension.md).
Tiny tasks retain measurable control overhead; this experimental status does not
mean production performance acceptance or native support on unvalidated platforms.

A host calls `Runtime::execute_with_fibers(program, options, output)` for a cached
AST, or `Runtime::execute_source_with_fibers(source, options, output)` for parsed
source with diagnostics. Both return `Result<ExecutionOutcome, RuntimeError>`.
The source method uses ContextOptions.script_path for the entry filename and
include base. The runtime must be idle. Other native modules may already be
registered through the public registration API; the Fiber namespace must be free.
Nested execution groups on the same runtime are refused.

`FiberOptions { max_fibers }` accepts 1 through 63 handles, excluding the parent;
the default is 16. New, suspended and completed handles consume capacity until
closed. The execution prepares bounded metadata and one 2 MiB stack per configured
handle. This reserves address space, not an equivalent amount of resident memory;
it is not a host heap cap. Parked tracing roots have a separate 16,384-slot bound.
These are current experimental limits, not a scaling guarantee.

Prepared runtimes are inert storage with no host snapshot or capabilities. The
caller's shared world supplies context, permissions, limits, identity and streams
before execution. Supplied runtime options no longer cause an unused default host
context to be constructed. Ordinary default construction still captures the host
context once; live fibers keep the caller's context and its mutations across yields.

## Command-line trials

Build the CLI with its separate `experimental-fibers` Cargo feature, then opt in
before the source path on each invocation. On the available native macOS ARM64
host:

```sh
MACOSX_DEPLOYMENT_TARGET=15.0 cargo build -p scr-cli --release --features experimental-fibers --locked --target aarch64-apple-darwin
target/aarch64-apple-darwin/release/scripta run --experimental-fibers examples/fibers/lifecycle.scripta
target/aarch64-apple-darwin/release/scripta check --experimental-fibers examples/fibers/lifecycle.scripta
```

Use the repository's native target on other hosts; other native platforms remain
pending validation. Normal builds keep the feature disabled and report a usage
error if the opt-in is requested. Compiling the feature alone does not register
fibers for ordinary runs. The compatible `scr` command supports the same option.
`run --experimental-fibers -` reads source through EOF from stdin and leaves the
script input stream empty, as ordinary stdin execution does. Relative includes
use the entry directory, or the current directory for stdin. The CLI uses default
FiberOptions (16 handles), preserving configured execution/output limits and
cancellation handling. A child exit retains its process exit code.

The flag is supported only by named `run` and `check`, before the source path.
Use `run --experimental-fibers -- <path>` for a literal dash-prefixed filename.
After the source path, `--experimental-fibers` belongs to the script. Duplicate
interpreter flags are rejected. `fmt` needs no fiber option because formatting
only parses source. Neither test workers, web workers nor playground runs enable
fibers automatically.

`check --experimental-fibers` registers inert signatures from the same definitions
used by execution. It checks known argument types/arity without allocating fiber
stacks, executing callbacks, loading configured libraries or evaluating includes.
Embedders can use `scr_runtime::fibers::register_signatures` on a separate checking
runtime; its callbacks deliberately fail if executed and cannot replace the
execution driver.

Examples cover [lifecycle](../examples/fibers/lifecycle.scripta),
[errors](../examples/fibers/errors.scripta) and
[cancellation](../examples/fibers/cancellation.scripta). The
[CLI benchmark](../benchmarks/fibers/cli/README.md) includes process startup and
setup/teardown, unlike the earlier in-process task timing below.

## Script API

The execution driver temporarily registers these functions through the native API:

| Function | Result and behavior |
| --- | --- |
| `Fiber::create(target: callable): Fiber` | Create an unstarted handle owned by this execution and runtime. Foreign-runtime callables are refused. |
| `Fiber::start(handle: Fiber, arguments: list): list` | Start once, passing the list as positional arguments. Return `["suspended", value]` or `["completed", value]`. |
| `Fiber::resume(handle: Fiber, value: any): list` | Resume a suspended handle; `value` becomes the result of its suspend call. Return the same tagged event shape. |
| `Fiber::suspend(value: any): any` | Yield from a running child to the parent; return its next resume value. Refused in the parent or during module initialization. |
| `Fiber::status(handle: Fiber): string` | Read `new`, `running`, `suspended`, `completed`, `failed`, `exited`, `interrupted`, `cancelled` or `poisoned`. A closed/expired handle is an error. |
| `Fiber::cancel(handle: Fiber): null` | Cancel a New or Suspended handle, forcing host RAII unwind. The cancelled handle still consumes capacity until closed. |
| `Fiber::close(handle: Fiber): null` | Cancel if necessary, release admission and invalidate the handle. Repeated close and reuse of stale handles are errors. |

The handle also exposes a read-only `status` property. Property failures follow
the normal native-object `PropertyError` convention; use the status function for
`FiberStateError` diagnostics. Handles cannot be manufactured from integers.
Only the parent controls create/start/resume/cancel/close; child-driven nested
control is refused. Status reads are observational. All control calls are strict
about argument counts/types and preserve source spans and failed assignments.

Invalid lifecycle/ownership operations raise `FiberStateError`; admission, stack
allocation and parked-root limits raise `FiberLimitError`. Argument mismatches
raise `TypeError`. A child's error propagates through start/resume with its
original kind/span/trace; it is not converted to false or a warning. Script exit
and fatal cancellation/limits retain their existing control behavior, including
`exit 0` as an explicit exit outcome. No exception injection operation is exposed.

The host execution boundary cancels all remaining fibers before native execution
cleanup, even if globals retain handles. It then removes the temporary bindings.
Retained handles expire at that boundary and cannot be used by a later execution;
retained Fiber native callables also fail after the scope ends. Cancellation and
fatal limits may bypass script finally, while Rust-owned frames/resources unwind.
Host/writer panics unwind children and restore world ownership. A host panic does
not promise a resumable script continuation.

## Example

This script body runs inside the embedding API above:

```scripta
function task($n) {
    $reply = Fiber::suspend($n);
    return $n + $reply;
}
$fiber = Fiber::create(task);
$first = Fiber::start($fiber, [7]); // ["suspended", 7]
$last = Fiber::resume($fiber, 35);  // ["completed", 42]
Fiber::close($fiber);
```

A runnable host example asserts those results:

```sh
MACOSX_DEPLOYMENT_TARGET=15.0 cargo run -p scr-runtime --example experimental_fibers --features experimental-fibers --locked --target aarch64-apple-darwin
```

Use the repository's native target on other hosts; this command is not native
Linux/Windows validation. No special language syntax or implicit scheduling is
introduced. Strings remain UTF-8 and ordinary type/error rules apply.

## Boundaries and evidence

An existing entry file is supported, including circular-include detection across
fibers. Module initialization cannot control or suspend fibers. Function/module
source and private/readonly grants stay isolated. Parent diagnostic ancestry is
captured at start; it is not refreshed on every resume. Native reentrant Rust
callbacks must honor normal borrowing/RAII rules across deliberate suspension.
This does not authorize arbitrary suspension through native-extension/foreign
ABI frames, or establish interoperability with every standard-library resource.
Cancellation requires stack unwinding; workspace profiles retain `panic = "unwind"`.
The configured recursion boundary is tested on owned stacks. Arbitrary native
callback stack usage and recovery from stack overflow are not established.

The current callable proof accepts only bounded, global, receiver-free functions
with conservatively non-suspending expressions/control flow. Named ordinary native
bindings are checked again at start; rebinding selects an owned coroutine.
List/map index reads are eligible when both operands pass the same bounded proof;
indexing itself has no script or native property callbacks. A suspending or
unknown call in either operand still requires an owned stack.
Unknown/dynamic calls, captures and methods use owned stacks. Output uses the
parent's cumulative byte/health/cancellation policy via bounded synchronous proxy
messages; no writer borrow crosses suspension. Logical limits are shared rather
than reset per fiber.

The user accepted proceeding with experimental integration despite historical
5–6% tiny-task prototype overhead. Historical failed 5% receipts remain failed;
this is permission for opt-in experimentation, not a silent threshold change or
production performance acceptance. The 10 µs stack-setup review budget remains
recorded; earlier timing used 1 MiB stacks, while this API uses 2 MiB. Its public
handle/event envelopes must be measured separately from the private prototype.
The [local HTTP experiment](../benchmarks/fibers/world/http-experiment.md) demonstrates
I/O overlap using a separate polling adapter; its results do not establish this
API's HTTP/TLS/database performance. Default-path checks, stack-boundary tests and
native macOS evidence do not establish Linux/Windows release support.


## First public API timing

The release `fiber_api_bench` example measures the complete public script sequence
(create, start, event extraction and close), with a matching direct function and
a direct call inside an enabled execution group as controls. A prepared group
surrounds the batches; setup/registration/teardown are outside these task timers
and recorded separately as aggregate outside-batch time. Three rotated process
rounds retain 21 observations after three warmups, using 512 tiny tasks or eight
CPU tasks per batch. The same frozen worker runs all modes, without concurrent
builds/tests. This is a diagnostic, not a replacement acceptance protocol.

On the available macOS 27 ARM64 host with Rust 1.99.1:

| Task | Direct ns | Enabled group, direct ns | Public fiber sequence ns |
| --- | ---: | ---: | ---: |
| Return 42 | 131.59 | 130.37 | 1,141.11 |
| Sum 0 through 9,999 | 243,708.38 | 243,776.00 | 244,729.13 |

These are medians of process medians. The tiny sequence adds about 1 µs and its
median round-paired ratio is 8.62x direct. This includes native dispatch, handle
and event allocations, validation and script-wrapper work omitted by the old
private-lifecycle timing; it is not a new 5–6% measurement. CPU differences are
small/noisy: the paired ratio is 0.995 while the ratio of displayed medians is
1.004. Neither establishes a CPU speedup or a precise overhead bound. Both tasks
are non-suspending and eligible for the proven inline path; these are not
context-switch timings. A larger workload can amortize the approximately 1 µs
surface cost, but the tiny public sequence does not pass the 5% threshold.

Current code passed native workspace default/all-feature tests (1,604 / 1,629),
all-target/all-feature Clippy, 614 runtime dist tests, Rust 1.85 checks, collection
checks and 60 Python tests. The host example and rebuilt SQLite-enabled native
CLI/compatibility command pass smoke checks. Existing ignored/manual tests remain
ignored. The current API is available for opt-in embedding trials; production
promotion remains a separate decision. The later explicit CLI opt-in does not
change these historical measurements. Evidence, raw measurements,
frozen worker/code hashes and commands are under local
`target/fiber-experimental-api/`. Nothing was committed or published.


The later CLI process measurements include startup/setup/cleanup. On the available
native macOS host, median paired fiber/default overhead was about 6% for 32 CPU
tasks, 7% for 64 local file reads and 34% for 128 small JSON tasks; opted-in startup
added roughly 0.4 ms to process medians. These synchronous workloads did not speed
up. See the [complete controls and limitations](../benchmarks/fibers/cli/README.md#native-macos-arm64-observation)
for raw-report locations and validation. This leaves the historical performance
gates unchanged and does not advance production scheduling or async I/O.
