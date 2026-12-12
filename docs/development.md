# Development

The experimental [native extension ABI](native-extensions.md) has one scoped
unsafe exception in `scr-extension-ffi`. Its tests compile a separate Rust cdylib
using rustc and exercise it through the runtime. The safe `scr-extension-host`
crate owns manifests/settings. Focused validation on the native host uses:

```sh
cargo test -p scr-extension-ffi -p scr-extension-host --locked --target TARGET
cargo test -p scr-cli --test native_extensions --test global_config --test package_extensions --locked --target TARGET
cargo test -p scr-cli --test web_server native_extensions --locked --target TARGET
```

Set MACOSX_DEPLOYMENT_TARGET=15.0 on macOS. The CLI integration compiles the Rust
greeting cdylib and verifies LF/CRLF schemas, metadata-only commands, installation
requirements, descriptor mismatch, settings and immutable worker snapshots.
Socket tests use loopback only. Check the shipped native-greeting.scripta example
with fmt/check/run under its explicit fixture INI. These checks do not establish
native release support.

Use the pinned toolchain selected in `rust-toolchain.toml`. All crates inherit
edition 2024 and a minimum Rust version of 1.89. From the workspace root:

```sh
cargo fmt --all
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo run -p scr-cli -- run examples/variables.scripta
cargo run -p scr-cli -- check examples/hello.scripta
cargo run -p scr-cli -- fmt --check examples/hello.scripta
```

The primary command is `scripta`; Cargo also builds `scr` for compatibility.
Use `.scripta` for source files (`.scta` shorthand and legacy `.scr` also work).
Scripts start directly with code. The benchmark driver accepts `--scripta` and
legacy `--scr`; the separate playground launcher retains its `--scr` protocol.

Native bare constants are covered by `scr-runtime --test constants` and
`scr-cli --test constants`. Their fixtures require host registration; run them
through those tests. Formatter coverage includes explicit LF and CRLF inputs.
Extensions must register identical constants for execution, checking and workers;
see [constant registration](writing-extensions.md#register-constants).

Run format, lint, and test checks on each platform being validated. See the
[CLI reference](../README.md#cli-reference) for commands and exit codes, the
[language specification](language-spec.md) for evaluation and error semantics,
and [platform compatibility](compatibility.md) for supported targets.

Interface contracts and composition are covered in
`crates/scr-cli/tests/interfaces.rs`, including module identity, signature failures,
field assignment, and tracing of interface-typed object cycles. Run the
self-contained `examples/interfaces.scripta` to exercise interchangeable notifiers
with private readonly dependencies, stacked decorators and a recording test double.
Its assertions cover rejected input before delivery, collection snapshot isolation,
typed dependency failures and failed external replacement. The `release_examples`
test `every_example_parses_and_simple_examples_run_without_external_runtimes`
executes it and checks its output without external services.

Named constructor arguments and braced data initialization are covered by
`crates/scr-runtime/tests/construction.rs` and `crates/scr-cli/tests/construction.rs`.
Coverage includes evaluation order, defaults, required fields, private/readonly
access, imported types, failed destinations, value-byte boundaries and cancellation.
Run `examples/construction.scripta` through CLI `fmt --check`, `check`, and `run`;
`release_examples` also executes its assertions without external services.

Switch parsing and recovery are covered in `scr-parser` statement tests. The
`switch` integration targets in `scr-runtime` and `scr-cli` cover strict equality,
single subject evaluation, label side effects, block scopes, nested control flow,
finally cleanup, budgets, cancellation, checking and LF/CRLF formatting. Run
`examples/switch.scripta` for grouped command values and a default arm.

Scalar constants are covered by parser statement tests and the `constants`
integration targets in `scr-runtime` and `scr-cli`. They exercise lexical capture,
module isolation, duplicate names, failed initialization, strict operators, value
limits, cancellation and LF/CRLF formatting. Run `examples/constants.scripta` for
derived constants and access from a function.

Dynamic members are covered by parser tests and the `dynamic_members` integration
targets in `scr-runtime` and `scr-cli`. They check evaluation order, changing names
at one call site, bound receivers, native policies, failed writes, byte limits,
static diagnostics and LF/CRLF formatting. `examples/dynamic-members.scripta`
demonstrates an allowlisted operation. The separate `benchmarks/dynamic_members`
suite compares direct, fixed-name and alternating-name dispatch without updating
the standard PHP/Python comparison tables.

The `private_fields` integration targets in `scr-runtime` and `scr-cli` exercise
literal/dynamic reads and writes, lexical closure access, module identity,
exception ancestry, callback isolation, collection, denied writes and LF/CRLF
diagnostics. `examples/private-fields.scripta` demonstrates encapsulated state.
Private-field classes use ordinary method evaluation so scalar plans cannot bypass
access checks. Validate locally; running the repository's CI pipeline is a separate
maintainer action.

The `readonly_fields` integration targets cover constructor injection, one-time
initialization, defaults, dynamic/collection writes, inherited exception constructors,
helper/callback/include isolation, escaped failed instances, exact/plus-one value
limits, cancellation, fatal limits and LF/CRLF diagnostics. The runnable
`examples/readonly-fields.scripta` keeps a dependency fixed while allowing its
object state to change. Readonly classes also use ordinary method evaluation.

`crates/scr-cli/tests/exceptions.rs` also checks classes, interpolation, and
structured errors together: method throws, ancestor catches, explicit causes,
rethrow identity and traces, failed assignments, and module source locations after
garbage collection. The combined cases exercise LF and CRLF source; the formatter
case also executes the formatted output.

Language and command-line integration tests live in `crates/scr-cli/tests` so
Cargo discovers them in this virtual workspace. Shared source fixtures live in
the root `tests/fixtures` directory. Root `tests/language` and `tests/integration`
directories describe test ownership and future organization; they are not
automatically discovered by Cargo.

Use the [standard-library reference](standard-library.md) for native APIs and
resource policies, and [Writing built-in extensions](writing-extensions.md) for
crate registration and CLI wiring. SQLite is enabled by default; see
[building with SQLite](sqlite.md#building-with-sqlite) for source requirements.
MySQL is opt-in through `--features mysql`; see [database connector builds and
discovery](database-connectors.md#building-and-identifying-mysql-support). Check
`version --verbose` for compiled versions/capabilities. CLI, embedding, checking,
test and web workers share registration in crates/scr-cli/src/extensions.rs.

cURL is also opt-in through `--features curl`; see [cURL builds and APIs](curl.md).
It uses the pinned Rust `curl` wrapper for safe easy/multi bindings and `url` for
HTTP/HTTPS target and redirect validation. The new lockfile dependencies are curl,
curl-sys, libz-sys, openssl-probe, openssl-sys and Windows schannel; platform TLS
libraries/build prerequisites vary by host. They are absent from default CLI
builds. `scr-ext-curl` tests use local socket/TLS fixtures and may need sandbox
approval. Run default and all-feature configurations sequentially, since CLI tests
share executable paths. Native cURL library and bundled-source notices must be
audited before distributing a cURL-enabled archive.

Batch wrapper tests are in `scr-ext-curl --test curl batch_`; they cover admission,
input ordering, response compatibility, exact/plus-one aggregate limits, retries,
publication races, policy denial and cancellation. The existing stdlib HTTP suites
also protect shared retry/response/download helpers. New examples are
`examples/http-batch.scripta` and `examples/http-download-batch.scripta`.
The extension now uses scr-stdlib as a normal dependency to share those policies;
default CLI dependencies remain unchanged. tempfile is an existing test-only
dependency, with no new package version pins.
PostgreSQL is optional through `--features postgres`; its [driver guide](postgres.md)
describes isolated SCRAM/TLS fixture tests and the common contract run under both drivers.
Test PostgreSQL-only source builds alongside the default/minimal/all-feature variants.
Add runnable examples and focused tests when behavior changes.

Native package requirements are covered by `crates/scr-cli/tests/package_extensions.rs`
and the manifest validator's unit tests. Test default, no-default-feature, MySQL-only
and all-feature builds. The explicit cross-binary test requires a MySQL-enabled
executable in SCR_EXTENSION_COMPATIBLE_BINARY and a minimal executable in
SCR_EXTENSION_INCOMPATIBLE_BINARY; run the ignored
native_requirements_are_revalidated_when_an_installed_project_moves_to_another_binary
test after building those variants. It uses disposable local projects, not a
running database. Never count that test as passed merely because a normal run
ignored it. See [package requirements](packages.md#native-extension-requirements).

Execution-scoped native resource coverage lives in
`crates/scr-runtime/tests/native_cleanup.rs` and
`crates/scr-stdlib/tests/temporary.rs`. The latter spawns its own Rust test
executable as a lock fixture, with pipe handshakes for cross-process shared and
exclusive contention; no public server or Python installation is needed. Tests
cover fatal/ordinary cleanup, retained and foreign aliases, filesystem replacement
refusal, permission failures with retry, cancellation while waiting, and the
64-resource boundary. Logical handle byte boundaries are unit-tested in
`crates/scr-stdlib/src/temporary.rs`. Execute
`examples/temporary-resources.scripta` with a controlled existing parent directory
when reviewing this API.

Cleanup failure history and teardown observers are tested in
`crates/scr-runtime/tests/native_cleanup.rs`. Worker teardown-only failure coverage
is in `crates/scr-web/src/worker.rs`; the `native_cleanup_failure` test in
`crates/scr-cli/tests/web_server.rs` verifies retirement for buffered and streamed
responses, preservation of replacement paths, ordinary-error reuse and recovery
with a different worker PID. These checks use local processes and HTTP fixtures.
For changes to cleanup tracking, benchmark optimized fresh-runtime setup/execute/
drop with `execution_state_bench`, and compare persistent-worker HTTP latency and
throughput before/after using identical local workloads. Include a resource-using
request and the failure/replacement path when either is affected. Alternate paired
builds, verify response contents, retain raw samples outside public assets, and
report variability rather than inferring an overhead guarantee from a single run.

Supervised temporary-path coverage is in `crates/scr-web/src/uploads.rs` and
`crates/scr-stdlib/tests/temporary.rs`: exact/plus-one host and request handle
limits, failed allocation rollback, policy denial before delegation, replaced
paths, retained failed-cleanup reservations and retry after access restoration.
The `supervisor_removes_script_temporaries` CLI web test force-kills a local worker
after it publishes owned paths and verifies cleanup, symlink-target preservation
and replacement-worker recovery. `supervised_temporary_slots` covers repeated
explicit close. Benchmark healthy requests separately from temporary-file and
multi-handle workloads: each supervised allocation adds a worker/parent exchange
and a retained identity handle. Retain a baseline from before this change so that
its cost is not conflated with cleanup-failure retirement.

Resource-lifetime regressions cover retained session callables and host-guard
expiry in `crates/scr-stdlib/tests/web_sessions.rs`, saved Web/cookie functions in
`tests/web.rs`, and transferred file/CSV callables in `tests/streams.rs` and
`tests/data_handling.rs` (test paths relative to scr-stdlib). The input-scope unit
test in `src/streams.rs` retains 256 closed aliases while checking bounded tracking
and reader destruction. Reused-runtime cancellation tests reap 16 successive
children in `tests/process.rs`; `crates/scr-db/src/tests.rs` checks 64 unpublished
cancelled connections against backend drop counts. SDK tests in
`crates/scr-extension-ffi/src/sdk_tests.rs` cover last-alias destructor failure
before registered cleanup. Existing foreign-handle, request-upload expiry and
native teardown cases remain part of the inventory.
The legacy SQLite registration checks transferred constructor/query/execute/close
callables in `crates/scr-ext-sqlite/tests/sqlite.rs` as well as foreign handles.
Benchmark healthy Web/session requests, input-stream churn, line/CSV reads and
native-resource create/close when changing these paths. Keep default and all-feature
test runs sequential when sharing a target directory: building one feature variant
can replace the CLI executable while another suite is still using it.

Persistent-record interruption tests live in the session backend's unit tests in
`crates/scr-stdlib/src/web_sessions.rs`. They inject cancellation before staging,
after the header, between payload chunks and before publication; partial-write
and rename failures verify preservation and staging cleanup. A child-process
fixture pauses at six prepublication boundaries or immediately after publication;
the parent terminates it and checks complete records, released stable locks and
reclamation through the existing maintenance path. This fixture is test-only.
`crates/scr-stdlib/tests/web_sessions.rs` covers truncated/malformed records and
concurrent commits. Package unit tests in `crates/scr-cli/src/packages.rs` inject
errors at sixteen setup/copy/publication/commit/cleanup boundaries across initial
and replacement installs and original lock presence/absence. They terminate child
installers at those boundaries, interrupt rollback at ten further boundaries,
and recover repeatedly, including after partial cleanup. Unrecognized recovery
directories are preserved. Assertions preserve complete old/new trees, exact LF/CRLF
metadata, lease exclusion/reuse with retained duplicate descriptors, and unrelated
destinations. They also cover
malformed/truncated/unsupported journals, exact/plus-one bounds, readonly/symlink
and hard-link rejection, changed metadata, partial detached cleanup, and recovery
before add/remove edits. Test hooks compile out of production. Existing CLI package
and extension-requirement integration suites exercise install/update/remove and
read-only validation. These are process-interruption tests, not actual power cuts.
Benchmark optimized install/update/remove plus package execution/list after changes;
use paired builds, local sources and verified resulting graphs.



Session rotation tests additionally inject failures at ten journal/record/removal
boundaries and terminate children at those ten boundaries plus five recovery
boundaries. They verify replay, old-ID revocation, preserved later updates/revocation,
released leases, failed-assignment behavior, exact/plus-one journal limits,
malformed/truncated intents, denied destinations and cancellable recovery waits.
Test hooks compile only in unit-test builds. Benchmark healthy requests, session
creation, repeated commits, rotation and larger payloads after changing these paths;
use matching optimized binaries and validate cookies/counters during measurements.

Bounded interruption campaigns cover 70 explicit setup/loop/callback checkpoints,
repeated three times in one runtime, in `crates/scr-stdlib/tests/binary_streams.rs`.
They assert native-wrapper release, temporary-path cleanup, lock/stream quota
reuse, failed-assignment preservation and unchanged denied capabilities. Stream
unit tests in `src/streams.rs` (relative to scr-stdlib) interrupt a reader after
progress 64 times and real loopback TCP reads/writes at completion 16 times each,
retaining closed aliases and requiring peer EOF. The socket completion trigger
is thread-local and compiled only in unit tests. Child cancellation coverage in
`tests/process.rs` reaps 16 consecutive processes before runtime recovery.

Reservation hooks in `crates/scr-stdlib/src/collections/callbacks/tests.rs` sweep
actual vector-growth points in six map/filter/sort paths with partial callback
results. Native SDK tests in `crates/scr-extension-ffi/src/sdk_tests.rs` sweep
pending-wrapper growth repeatedly and check exactly-once destruction of both
accepted and rejected state. These thread-local hooks synthesize a returned
`TryReserveError` using a capacity-overflow request; they do not exhaust the
allocator or instrument every allocation. They are compiled out of production.
`crates/scr-runtime/tests/native_cleanup.rs` combines repeated fatal cancellation
with cleanup failure, preserving spans/traces, bypassed finally and sticky history.
Benchmark file read/write chunks, transport I/O and native create/close after
changing their production paths; test-only fault hooks need no production timing.

Sanitizer campaigns use an installed nightly compiler with `rust-src`, a separate
target directory, explicit native target and unchanged dependency locks. Keep the
pinned development compiler and minimum Rust version unchanged. For a local ARM
macOS runtime campaign, use an optimized test build with debug information and
frame pointers; instrumented unoptimized evaluator frames can overflow the normal
test-thread stack before the script recursion guard is reached. Optimization does
not change the guard or test assertions. Start without a `RUST_MIN_STACK` override:

```sh
sanitizer_root=$(mktemp -d "${TMPDIR:-/tmp}/scripta-asan.XXXXXX")
env -u RUST_MIN_STACK \
  MACOSX_DEPLOYMENT_TARGET=15.0 \
  CARGO_TARGET_DIR="$sanitizer_root" \
  CARGO_BUILD_JOBS=2 \
  CARGO_PROFILE_DEV_OPT_LEVEL=1 CARGO_PROFILE_TEST_OPT_LEVEL=1 \
  RUSTFLAGS='-Zsanitizer=address -Cforce-frame-pointers=yes -Cdebuginfo=2' \
  RUSTDOCFLAGS='-Zsanitizer=address -Cforce-frame-pointers=yes -Cdebuginfo=2' \
  ASAN_OPTIONS='detect_leaks=1:detect_stack_use_after_return=1:abort_on_error=1' \
  cargo +nightly -Zbuild-std=std,panic_unwind test -p scr-runtime --lib \
  --locked --target aarch64-apple-darwin -- --test-threads=2
```

Use `--offline` after dependencies are cached. This command covers runtime unit
tests, not every native fixture. For FFI validation, instrument the host, SDK
libraries and independent ABI fixtures with the same compiler/sanitizer. Nested
Cargo builds must inherit standard-library rebuilding, and directly invoked
`rustc` does not consume `RUSTFLAGS`; its sanitizer and matching standard-library
arguments must be supplied explicitly. Nightly artifact layouts and metadata
formats can change, so record actual fixture compile arguments.

Keep clean and deliberately faulty outside-repository detector controls, original
failed logs, compiler/host details, flags and ignored counts. On ARM macOS,
LeakSanitizer may report native thread/TLS allocations while a process-lifetime
signal thread remains alive, including before interpreter execution. Compare live
checks before and after repeated runtimes with no-thread and joined-thread
controls before attributing growth to Scripta. Do not remove cancellation handlers
or broadly suppress allocator/thread stacks to obtain a clean report. Record
address-only CLI checks separately from leak-enabled checks. Sanitizer builds are
test artifacts; their timing does not establish production performance or native
release support. See the [Rust sanitizer guide](https://doc.rust-lang.org/unstable-book/compiler-flags/sanitizer.html)
and [Clang AddressSanitizer guide](https://clang.llvm.org/docs/AddressSanitizer.html).

Full-URL behavior is covered by `crates/scr-stdlib/tests/full_url.rs`, alongside
the retained component/query/form tests in `tests/url.rs`. Native exact byte budgets
and cancellation checks live in `src/full_url.rs`; paths here are relative to
`crates/scr-stdlib`. Coverage includes IDNA, IPv4/IPv6, default/nondefault ports,
opaque and file URLs, credentials, encoded delimiters, duplicate queries,
reference resolution, sharing, and unchanged HTTP permission/credential policy.
`examples/url-handling.scripta` is a pure controlled-input review example.

Archive regression tests are in `crates/scr-stdlib/tests/archives.rs`. They use
local byte fixtures for traversal, duplicates, link/special types, forged ZIP
catalogs and sizes, TAR termination, gzip metadata and expansion bombs. Unit tests
in `src/archives.rs` (relative to scr-stdlib) cover exact logical output budgets,
cancellation after partial extraction and identity-checked rollback. The shared
filesystem/collection tests remain relevant. Execute the self-cleaning
`examples/archives.scripta` to validate file composition and both extraction paths.
Archive support uses the already locked ZIP/TAR/flate2 libraries with minimal
features; release packaging keeps its explicit stored-ZIP settings.

Configuration tests are in `crates/scr-stdlib/tests/configuration.rs`, with exact
logical output budgets and cancellation cases in `src/config.rs`. Explicit LF
and CRLF strings cover TOML/YAML/INI conversion, Unicode and literal strings;
malformed input, duplicate definitions, unsupported dates/tags/aliases, nesting,
value counts and numeric overflow preserve failed-assignment destinations.
`examples/configuration.scripta` exercises all formats without external inputs.
TOML reuses the locked parser. YAML uses yaml-rust2 event tokens with the encoding
feature disabled, never its alias-expanding document loader.

Date/duration tests are in `crates/scr-stdlib/tests/date_operations.rs`; native
cancellation and exact scalar-budget tests are in `src/date_operations.rs`.
They cover month-end/leap-day clamping, negative/pre-epoch arithmetic, DST gaps
and overlaps, non-hour transitions, skipped dates, duration syntax/precision,
and exact signed integer/timestamp/input limits. Existing timezone and logging
regressions remain in `tests/system_date_log.rs`. The controlled
`examples/date-arithmetic.scripta` requires no network or host timezone setting.

Interactive process regressions extend `crates/scr-stdlib/tests/process.rs`,
using the same portable child fixture for responses before EOF, large simultaneous
stdout/stderr plus input, closed/foreign handles, early exit, cancellation,
timeouts, limits and tree cleanup. Native queue/read budget, worker-permit and
spool cleanup checks live in `src/process/interactive.rs`. The CLI example test
executes `examples/process-interactive.scripta` against the controlled
`tests/fixtures/process-interactive.scripta` child; no shell, public endpoint or
external scripting runtime is required.

HTTP convenience integration tests are in `crates/scr-stdlib/tests/http_conveniences.rs`;
unit tests for cookie storage/budgets, multipart allocation/cancellation and retry
policy live under `src/http/`. Fixtures bind localhost only and verify binary
multipart framing, cookie path/origin scope, credential stripping, retry ceilings,
Retry-After, cancellation/deadlines, verified TLS and download cleanup. Existing
JSON/HTTP and binary-stream tests cover default behavior and non-replayable source
rules. `examples/http-conveniences.scripta` runs without network arguments and is
also executed against a controlled server by the CLI example suite.

Callback collection behavior is covered in
`crates/scr-stdlib/tests/collection_callbacks.rs`: callable reuse/captures,
list/map ordering, strict predicates/keys/comparators, stable sort ties,
reentrancy/shared-object effects, typed errors/traces, exits, fatal limits,
exact output/key-cache budgets, depth and partial-output cleanup. Existing
`collections` integration and unit tests remain required. The controlled
`examples/collection-callbacks.scripta` contrasts a comprehension, fixed-purpose
sum, eager callbacks and key/comparator sorting.

`cargo bench -p scr-stdlib --bench collections --locked --offline --target TARGET`
prints CSV observations for fixed-purpose helpers plus callbacks, comprehensions,
foreach loops, scalar/growing reduction and record sorting. Use the native target
and deployment settings from AGENTS.md. Parsing, registration and fixture setup
are outside timers; argument copies, execution checks, calls, result assignment
and normal execute cleanup remain inside. Callback cases alternate traversal
order, use two warmups/nine measured samples, and assert complete result equality
outside timing. These observations have no test timing thresholds and do not
establish startup or cross-platform performance.

For matched Node/PHP/Python callback workloads and separate startup timing, see the
[callback comparison](../benchmarks/callbacks/README.md). Its driver retains raw
repeated samples and verifies complete outputs, including stable ties and typed
map keys.
For optimization review, preserve before/after optimized binaries and use the
[before/after benchmark driver](../benchmarks/callbacks/owned_arguments.py), which
alternates frozen builds and also checks startup and existing CLI workloads.
Use --source to include additional implementation files in its source hashes.

## Local disk cleanup

From the workspace root, preview removable build outputs and Python caches:

```sh
python3 scripts/clean_local.py
python3 scripts/clean_local.py --apply
```

Requires Python 3.9+ and Git. The default targets only `target/` and `__pycache__/`
directories under the project's source, scripts, benchmarks, tests, examples,
and playground directories. Removing `target/` also removes locally built
executables; the next Cargo build regenerates them and takes longer. Global Cargo
caches, toolchains, and custom target directories outside `target/` are preserved.
Stop builds, tests, benchmark runs, and other writers before applying cleanup.

Optional categories require explicit flags; preview them before applying:

```sh
python3 scripts/clean_local.py --dist --benchmark-results --temp
python3 scripts/clean_local.py --dist --benchmark-results --temp --apply
```

`--dist` includes local release packages and validation evidence in `dist/`.
`--benchmark-results` includes local measurement records in `benchmarks/results/`;
it preserves benchmark fixtures, comparison work, and `benchmarks/evidence/`.
`--temp` includes the entire `.temp/` directory, including experimental source
copies, benchmark evidence and validation records. It is preserved by default;
`--temp` can also be used on its own to preview that category alongside default
build outputs. The usual safety checks still apply: nested Git metadata or linked
content stops cleanup rather than being removed.
Back up any records you want to retain before selecting these categories.

The script locates the repository relative to itself, previews by default, and
checks all candidates before deletion. It refuses candidates containing tracked
files, nested Git metadata, symlinks, junctions, or special filesystem entries.
Sources, documentation, manifests, lockfiles, credentials, installed `.scripta/`
dependencies, and other untracked work outside these generated directories are
preserved. Size estimates sum file lengths; hard links, sparse files, compression,
and filesystem allocation can change the actual space recovered. Exit codes are
`0` for a successful preview/cleanup and `1` for failure. Failed cleanup can leave
earlier candidates removed; deletion is not rolled back. Do not run concurrently
with changes to the repository or cleanup directories.

Run the disposable-repository safety tests with:

```sh
python3 -B -m unittest discover -s scripts -p 'test_clean_local.py'
```

## Dependency security checks

Install `cargo-audit` outside the repository and audit the locked dependency graph:

```sh
cargo install cargo-audit --locked
cargo audit
```

Audit findings include optional backends and development dependencies. Trace an
affected package with `cargo tree --workspace --all-features -i PACKAGE` and inspect
enabled features before assessing exposure. Update the introducing dependency and
intentional version pins as needed, retain the minimum compiler requirement, and
run focused tests followed by the full dependency-change checks above. Reaudit the
final lockfile; a successful compilation does not establish that advisories are fixed.

Review informational warnings too, without blanket ignores. Calendar primitives
and RFC date parsing use the maintained time crate; Jiff supplies bundled timezone
rules. The language's strftime adapter retains its established directives and UTC
range, checked against frozen outputs in tests/fixtures/date-format-compatibility.json.
MySQL uses native-tls with certificate and hostname verification, avoiding the
unmaintained PEM parser in its Rustls feature. SMTP and PostgreSQL continue to use
rustls-pki-types through Rustls. Dependency changes must preserve these checks.

## Local secrets and personal information scan

Install [Gitleaks](https://github.com/gitleaks/gitleaks) outside this repository
(`brew install gitleaks` on macOS), then run:

```sh
python3 scripts/scan_sensitive.py
```

The wrapper requires Python 3.9+ and Gitleaks 8.25+ (tested with 8.30.1).
Use `--gitleaks /path/to/gitleaks` or `GITLEAKS_BIN` for a custom installation.
If Gitleaks is absent from `PATH`, the wrapper also checks the ignored
`.security-tools/gitleaks` (`gitleaks.exe` on Windows). Do not commit the binary.
It runs locally, without uploading source or findings. The default scans current
files, including untracked and Git-ignored files such as `.env`, and patch history
on all local Git refs. Use `--scope files` or `--scope history` for one scan, or
`--root /path/to/project` to scan another Scripta project using these rules.

`.gitleaks.toml` extends the built-in secret rules with email address, labeled
phone number, and US Social Security number patterns. Personal-information matches
need human review: public contact information, licenses, examples, and test data
can match. Names, postal addresses, other countries' IDs, and arbitrary passwords
are not comprehensively detected. This is pattern scanning, not a security audit.
Gitleaks' built-in exclusions still apply; generated `target`, `dist`, local
scanner/report directories, `.scripta`, `.venv`, and Python caches are also excluded.
Symlinks are not followed, archives are not unpacked, and unreachable/deleted Git
objects and remote refs that have not been fetched are outside this scan.
Inline `gitleaks:allow` comments and local fingerprint ignore files do not suppress
this wrapper's results. No source fixtures are explicitly exempted.

The ignored `.security-reports/findings.json` contains only rule IDs, relative file
paths, line numbers, scan scopes, and commit hashes, plus scanner version and scopes.
Matched values, source lines, commit messages, and author identities are omitted.
Exit codes: `0` no findings, `1` potential findings to review, `2` scan failure.
Failed scans leave any earlier report unchanged; do not mistake it for fresh results.
Keep any optional local executable downloads under the ignored `.security-tools/`
directory; neither executables nor reports belong in Git. The script never downloads
or installs tools automatically.

Run the scanner regression tests with the executable installed:

```sh
python3 -m unittest discover -s scripts -p 'test_scan_sensitive.py'
```

## Native candidate builds

The manually dispatched **Build release candidate** workflow runs independent
native validation on Linux x86-64 (Ubuntu 22.04), macOS ARM64 (macOS 15), and
Windows x86-64 (Windows Server 2022). Each platform runs three parallel test jobs:
debug (default, all features, minimal SQLite registration, formatting, Python
tooling tests and Clippy), dist-default (default features and minimal SQLite
registration), and dist-all-features. All native test and packaging jobs have
120-minute timeouts. Cold optimized test linking can still take considerable
time. Parallel jobs reduce elapsed build time but can increase total runner minutes.

Each platform's packaging job starts only after its three test jobs pass.
Each packaging job checks phase identity, revision, compiler, native target, epoch,
required commands and test results against their logs. It copies the reports and
logs into the native package evidence, then performs the usual standard SQLite-enabled build,
dependency inspection, archive verification, extracted-package smoke, checksums
and identical-input repack checks. Assembly still requires all three platforms;
publication accepts both the complete parallel job set and successful historical
build layouts. No test suite or production optimization setting is omitted.

Cargo registry downloads, Git dependencies and compiled `target/` outputs are
cached separately by OS, architecture, target, phase, lockfile, manifests, pinned
toolchain and Cargo configuration, with a source-revision suffix. Compatible
earlier revisions can seed a build; Cargo still checks freshness and all tests
run again. Packaging can restore the default dist job's cache. Cache saves are
attempted after failed checks too, but skipped when a job is canceled or times out
to avoid archiving outputs still being modified by compiler processes.
Cache eviction or misses cause compilation, never a validation bypass. Native
evidence and packages are artifacts, not cache entries. Step durations are recorded
in `validation.json` and printed in the job log.

Local validation remains a complete sequential run by default:

```sh
python3 scripts/validate_native.py --target TARGET --output dist/native-validation/local
```

The workflow uses `--phase debug`, `--phase dist-default` and
`--phase dist-all-features` to produce separate reports. `--phase package --inputs
DIRECTORY` requires a directory containing those three artifact directories. Use
a fresh output directory for each invocation to preserve earlier evidence.

## Python tooling tests

Run the Python tooling's regression tests without building Rust or accessing
GitHub:

```sh
python3 -m unittest discover -s scripts -p 'test_*.py'
```

Text-editing tests use explicit LF/CRLF bytes and cover rollback and Git checkout
rules with `core.autocrlf=true`. Build inputs stay LF while byte-exact fixtures
and upstream notices retain their original bytes. Local success does not establish
correctness on other platforms; see the native validation guidance in
[AGENTS.md](../AGENTS.md#native-platforms-and-releases).

## Formatter and diagnostic tooling

`scripta fmt [--check] <file>` and `scripta fmt <file> --check` share the public
`scr_cli::formatter::format(source)` implementation. Formatting uses four spaces
per indentation level, puts each statement on its own line, normalizes operator/
comma spacing, and indents unbraced bodies without adding braces. Original token
spellings (including every string literal), comments, and BOM/shebang are preserved.
Whitespace outside literals/comments uses LF and one
final newline; existing blank-line runs are normalized. Interior multiline comment
and string bytes are retained exactly. Unsupported/malformed scripts are rejected
without any write. The formatted output is re-lexed to verify identical token kinds
and values before it can be saved. The file writer atomically replaces the
canonical target, preserving permissions and a symlink used to address that target.
`--check` never writes; a difference produces E0502 and exit 1.

Git attributes keep `.scripta`, `.scta`, and legacy `.scr` source files at LF
on every platform, including Windows checkouts with `core.autocrlf=true`.
Formatter snapshots and benchmark fixtures override text conversion to preserve
their exact mixed newline bytes.

`check` also rejects duplicate direct function declarations in one lexical body,
including anonymous functions inside expressions/defaults, and repeated parameter
names. Signature ordering is checked by the parser. Default expressions are not
evaluated by `check`. The formatter traverses anonymous bodies and defaults and
keeps a function literal's closing brace attached to its expression punctuation.
Known entry-file interface contracts are checked without executing code; `E0311`
identifies the first mismatch per contract. Imported identities and unresolved
ancestry remain runtime checks. See [interface contracts](objects.md#interfaces-and-composition).
Calls through local interface types use declared method signatures for `E0310`
argument and arity diagnostics, and propagate annotated returns and bound method
signatures. Unknown or additional methods remain runtime checks.
Separate lexical
blocks may declare the same name. Declarations on mutually exclusive/dynamic paths
are not exhaustively analyzed, nor are required files loaded. This is a declaration
and syntax check, not complete static type checking of a dynamically typed language.

| Diagnostic code | Category |
| --- | --- |
| E0001 | CLI usage (exit 2) |
| E0002 | Host file/stream setup I/O (exit 1) |
| E0101 | Lexical/tag/unsupported operator errors |
| E0201 | Syntax and invalid control flow |
| E0202 | Reserved (formerly rejected `==` and `!=`; now strict equality aliases) |
| E0204 | Parser nesting/expression complexity limit |
| E0301 | Duplicate function declaration in one body |
| E0302 | Duplicate function parameter |
| E0310 | Statically known type mismatch |
| E0311 | Statically known interface contract mismatch |
| E0401 | Runtime/native failure, with stack trace |
| E0501 | Formatter token-verification failure (no write) |
| E0502 | Source needs formatting in `fmt --check` |
| E0601 | Package command, manifest, resolution, or installation failure |

Lexical, syntax, declaration, formatter, and runtime failures exit 1. Success is 0;
explicit script `exit(code)` remains unchanged; cooperative interruption is 130.
Codes are stable categories; exact diagnostic prose is not a machine-readable API.
Excerpts use Unicode scalar columns, a tab rendered as one space, logical LF/CRLF/CR
lines, and a caret at EOF for missing tokens. Included syntax failures preserve
lexical/syntax codes and hints, distinct from runtime failures.

The parser bounds recursive syntax nesting at 64 and an expression at 256 syntax
nodes, reporting E0204 before recursive parsing or AST cleanup can exhaust the host
stack. Large expressions should use intermediate variables. These are parser
resource limits, independent of the runtime's call/include depth limit.

Formatter snapshots live in `crates/scr-cli/tests/snapshots/formatter`; they cover
comments, unbraced control flow, loops, Unicode, BOM/shebangs, and CRLF literal
content. Tests compare execution before/after formatting and check
idempotence and no-write behavior. Snapshot bytes are exempt from Git newline
conversion. Proptest exercises 512 arbitrary-Unicode and token-noise cases per
parser property and 256 generated valid formatter cases. To reproduce a failure,
use Proptest's printed seed/regression case; its default regression files remain
supported. Targeted malformed cases include 10,000-level nesting and operator
chains. These checks run as part of the Cargo test suite; they improve robustness
without claiming exhaustive proof over all resource inputs.

## Coverage-guided fuzzing

The standalone [fuzz package](../fuzz/README.md) adds a cargo-fuzz `lexer_parser`
target alongside the existing Proptest checks. It exercises UTF-8 lexing,
recovering program parsing, expression parsing, and truncated token streams with
span/position invariants. It never executes scripts or registers host capabilities.
The package has its own dependency graph and lockfile; libFuzzer is not linked
into normal interpreter or release builds.

Follow the fuzz README for nightly/C++ setup, bounded runs, seed replay, artifact
reproduction, and adding regressions. Track reviewed inputs in `fuzz/seeds/`;
generated corpus, artifacts, coverage, and build outputs stay ignored. Use the
native target and macOS deployment setting from this guide. Fuzz validation on
one host does not establish release support for other platforms.


Library unit fixtures that spawn child processes share the test-only
`DESCRIPTOR_LIFECYCLE_TEST` guard with descriptor-close/lock probes. A forked
child can otherwise keep a duplicate file description and lock alive briefly,
even when descriptors are marked close-on-exec. Keep the close assertions
strict and isolate the fixtures. Process cwd fixtures canonicalize their
reported paths so Windows short paths and extended-length paths compare by
directory identity rather than spelling.

## Benchmarks and runtime safety

The [performance table](performance.md) summarizes the PHP/Python/Scripta
comparison. Its [methodology](../benchmarks/comparison/README.md) describes
workloads, output checks, measurement, and regeneration of both published tables.
Run regression tests before timing, avoid concurrent builds/tests, and save a
new evidence file for each run.


The [benchmark guide](../benchmarks/README.md) also covers the Bash comparison,
interpreter stages, collection helpers, memory lifecycle, tracing collector, and
HTTP workloads. Benchmark timings are observations, not CI performance thresholds.

Runtime limits and redaction are documented in the
[standard-library reference](standard-library.md#distribution-and-resource-behavior);
collector roots and resource ownership are described in
[architecture](architecture.md#runtime-ownership).

## Release package outputs

Release archives contain the interpreter, compatible command and legal notices;
SQLite is compiled in. Runtime dependencies are checked natively before publication.
Docs, examples, playground files and validation metadata stay outside the archive.
Dependency notices include license files from crate roots and immediate
`LICENSES`/`licenses` directories. Directory entries are flattened with a
`LICENSES-` prefix, preserving their bytes; missing license texts still fail
packaging and require reviewed supplemental notices.
The archive builder writes `.package.json`, checksums and smoke records beside the
archive for local verification. Smoke probes are generated in a temporary extracted
directory, never shipped to users.

`scripts/publish_release.py` stages only the three platform archives and SHA256SUMS.
It retains native records, logs and the release manifest in a separate sibling
`<output>-validation` directory. Native Actions build artifacts retain these
internal files for later verification; GitHub Releases receive only the four files
in `assets`. No validation-evidence ZIP is built or published.

Saved-build publishing revalidates the records and archive contents before creating
a release. Manual promotion additionally needs `--validation PATH` pointing to the
retained local validation directory for the source candidate. Missing/expired
records require a new validated build; checksums alone cannot replace native checks.

## Mail and global configuration checks

Machine settings are optional; ordinary scripts and existing project/package
semantics require no scripta.ini. Use `scripta config` or a leading
`--config=/absolute/path/scripta.ini config` to inspect sanitized settings without
email/network submission. See the [schema and platform paths](configuration.md).
Do not place credentials in config examples, fixtures or diagnostics.

Focused checks use an executable local Python sendmail fixture and disposable
loopback SMTP/TLS servers, with independent MIME parsing. They never send real
email. Native process/socket fixtures may require sandbox approval. Use your native
TARGET and MACOSX_DEPLOYMENT_TARGET=15.0 on macOS:

```sh
cargo test -p scr-stdlib --lib mail --locked --target TARGET
cargo test -p scr-stdlib --test mail_smtp --test configuration --locked --target TARGET
cargo test -p scr-cli --test global_config --locked --target TARGET
cargo test -p scr-cli --test web_server mail_snapshot --locked --target TARGET
```

Keep name filters separate from other integration targets: a `mail` name filter
can select zero tests in configuration/mail_smtp. For cross-crate/dependency work,
follow with full default and all-feature workspace tests sequentially, formatting
and all-target/all-feature Clippy. Check Rust 1.89 too: dependency metadata alone
has not reliably rejected newer syntax in upstream SMTP releases.

mail-builder 0.4.4, mail-send 0.5.0 and smtp-proto 0.1.6 retain the tested
SMTP protocol behavior. The workspace minimum is Rust 1.89 to support patched
DNS, archive and SQLite dependencies. Authentication, DKIM, pooling
and builder features on mail-send are disabled. mail-builder writes incrementally
through std::io::Write, allowing actual encoding cancellation and bounds. TLS uses
existing Rustls/ring plus Tokio-Rustls, rustls-pki-types PEM parsing and WebPKI roots.
Hickory provides
cancellable DNS rather than a detached blocking resolver; email_address validates
bare addresses. mailparse is test-only independent MIME verification. Existing
third-party pins are retained. Future upgrades must rerun SMTP correctness, TLS,
uncertain-submission/no-retry, cancellation and MSRV checks.

The mail example is preview-only without `--send`. Normal example validation must
never activate a real relay. For submission checks, use only the fake sendmail
program or a disposable loopback relay and a selected temporary INI. A successful
submission is service acceptance, not durable queue or inbox-delivery evidence.
Native Windows/Linux validation remains separate from tests on macOS.

## Native SDK and resource checks

For step-by-step Ubuntu/Bash and Windows/PowerShell procedures, prerequisites and
results to retain, see [native extension validation](native-extension-validation.md).

ABI version 2 adds execution-scoped resources and the Rust authoring SDK. Focused
native checks (MACOSX_DEPLOYMENT_TARGET=15.0 on macOS) are:

```sh
cargo test -p scr-extension-ffi -p scr-extension-host --locked --target TARGET
cargo test -p scr-cli --test native_extensions --test global_config --test package_extensions --locked --target TARGET
cargo test -p scr-cli --test web_server native_ --locked --target TARGET
```

SDK examples compile as separate cdylibs via Cargo with the selected native target;
raw ABI fixtures continue using rustc. Tests cover incremental binary hashing,
resource aliases and closed state, spoofed/foreign handles, exact/plus-one payload,
count and metadata ceilings, failed assignment, panic rollback, cancellation in
native loops, fatal execution limits, destructor failures and runtime teardown.
Run native-greeting.scripta and native-digest.scripta through fmt --check, check and
run with explicit disposable INIs. Rebuild version-1 prototype libraries; don't
change historical validation records. No new registry dependency pins are needed:
sha2 and serde_json are reused for examples/tests.

## Experimental core fibers

The optional runtime feature and API are described in
[experimental fibers](experimental-fibers.md). Start with native
`cargo test -p scr-runtime --features experimental-fibers --locked --target TARGET`;
then follow AGENTS.md's full default/all-feature tests and all-target/all-feature
Clippy for feature/dependency/API changes. Set MACOSX_DEPLOYMENT_TARGET=15.0 on
macOS. The examples `experimental_fibers` and `fiber_api_bench` require this feature;
the latter is a diagnostic timing tool, not an acceptance test. Production
scheduler/I/O work is separate. Preserve historical failed benchmark receipts and
record any accepted experimental deviation explicitly. The default runtime/CLI
must keep the coroutine dependency disabled. Rebuild the native CLI after runtime
integration changes; do not commit or publish without authorization.

The [public suspension benchmark](../benchmarks/fibers/suspension.md) extends
`fiber_api_bench` with separate execution, preparation and cleanup measurements.
Run its RSS and native profiling probes separately from timing, using frozen
release workers. Benchmark-only edits need affected example tests/lints;
runtime, feature, dependency or API changes still require the full checks above.

For CLI trials, additionally enable the `scr-cli` feature `experimental-fibers`
and run `cargo test -p scr-cli --features experimental-fibers --test fibers
--locked --target TARGET`. Validate examples with ordinary `fmt --check`, then
fiber-aware `check --experimental-fibers` and `run --experimental-fibers`.
Default and all-feature workspace validation must run sequentially: the commands
produce CLI binaries at the same target paths. Freeze the ordinary release binary
before building the experimental one for [CLI timing](../benchmarks/fibers/cli/README.md).
