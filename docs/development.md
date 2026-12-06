# Development

Use the pinned toolchain selected in `rust-toolchain.toml`. All crates inherit
edition 2024 and a minimum Rust version of 1.85. From the workspace root:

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

Permission foundation checks live in `scr-permissions` (pure policy matching,
deny/ceiling precedence, selected-peer and identity descriptors, bounded rules,
shared revocation, stale grants and failed-closed state) and runtime `permissions`
integration tests (legacy migration, resource bridge, exceptions/spans/traces and
failed assignments). Run `cargo test -p scr-permissions --locked --target TARGET`
and `cargo test -p scr-runtime --test permissions --locked --target TARGET` first.
Use the platform environment and native TARGET specified in AGENTS.md. These tests
perform no network/filesystem operations to establish resource identities; they
are not native adapter race/containment validation. The new crate has no external
dependencies and must continue to compile with Rust 1.85.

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

The manually dispatched **Build release candidate** workflow keeps Linux x86-64
and macOS ARM64 native validation independent. Windows Server 2022 runs three
parallel test jobs: debug (default, all features, minimal SQLite registration,
formatting, Python tooling tests and Clippy), dist-default (default features and
minimal SQLite registration), and dist-all-features. Windows test and packaging
jobs have 120-minute timeouts; Linux/macOS retain 60-minute timeouts. Cold optimized
test linking can still take considerable time on Windows. Parallel jobs reduce
elapsed build time but can increase total runner minutes.

Windows packaging starts only after all three test jobs pass. It checks phase
identity, revision, compiler, native target, epoch, required commands and test
results against their logs. It copies the reports and logs into the native
package evidence, then performs the usual standard SQLite-enabled build,
dependency inspection, archive verification, extracted-package smoke, checksums
and identical-input repack checks. Assembly still requires all three platforms;
publication accepts both the complete parallel job set and successful historical
build layouts. No test suite or production optimization setting is omitted.

Cargo registry downloads, Git dependencies and compiled `target/` outputs are
cached separately by OS, architecture, target, phase, lockfile, manifests, pinned
toolchain and Cargo configuration, with a source-revision suffix. Compatible
earlier revisions can seed a build; Cargo still checks freshness and all tests
run again. Packaging can restore the default dist job's cache. Cache saves are
attempted after failed checks too; cancellation or timeout may interrupt saving.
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
[architecture](architecture.md#execution-hot-paths-and-limits).

## Release package outputs

Release archives contain the interpreter, compatible command and legal notices;
SQLite is compiled in. Runtime dependencies are checked natively before publication.
Docs, examples, playground files and validation metadata stay outside the archive.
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

## Permission configuration

This is an incremental implementation: no-option execution still uses legacy
permissive automation. Explicit allow/deny options or `--policy` install a policy,
but native resource mediation is incomplete, so this build must not be treated as
securely restricted execution. Script permission functions and parent-owned
terminal prompts are available. `--no-prompt` disables host prompting and never
reads approvals from stdin; by itself it keeps legacy behavior.

Permission options precede the source path, or all existing test/serve options:

```sh
scripta run --allow-read --deny-write --no-prompt app.scripta
scripta --policy=./scripta.toml app.scripta
scripta test --allow-read --no-prompt --list
scripta serve --policy=./scripta.toml app.scripta --check-config
scripta run -A app.scripta
scripta run --deny-read app.scripta --allow-read -- --policy=script-data
```

Everything after a run source path is preserved as script arguments, including
permission-looking flags and `--`. `run -- <path>` handles dash-prefixed paths.
Stdin source (`run [permissions] -`), shorthand paths and legacy `scr` use the same
prefix boundary. For test/serve, put permission flags immediately after the command,
before paths and command-specific options. Playground's external companion does
not support policy transport and rejects permission prefixes before launching.
Check, format and package commands are host operations and reject these flags.

`--allow-<category>` grants the whole category; `--deny-<category>` denies it.
Read/write/net/env/run/db accept comma-separated lists with `=`, while sys/ffi
accept no list. Empty elements, unknown categories and duplicate singleton options
are errors. FFI grants are unsupported. Scoped run rules require a reviewed launch
identity adapter and fail before evaluation. Named db grants require a matching
trusted connection registry binding in the selected policy. Broad run also explicitly
opts into shell execution. Child programs retain OS authority; these flags do not
provide an OS sandbox. Web worker process and listener bans remain effective even
under `-A`.

Only an explicitly selected `--policy=<file>` grants authority. A discovered
`scripta.toml`, including dependency manifests, is structurally validated without
applying its permissions. Invalid applicable manifests still abort preflight.
A selected policy is a regular UTF-8 TOML file, at most 1 MiB, read once for
authority through an opened handle. Missing/unreadable/oversized/malformed files
abort; there is no permissive fallback, including with `-A`. Separate package
integrity reads never apply grants. Same-inode edits and adversarial ancestor
replacement are not yet covered by native filesystem enforcement.

```toml
[permissions]
enabled = true
read = true
write = false
env = ["API_KEY"]
ffi = false

[permissions.deny]
env = ["PRIVATE_KEY"]
```

`enabled` defaults to true. Missing categories have no grants; a category set to
false is an explicit denial. The deny subtable accepts booleans or supported
resource lists; false there adds no denial. Unknown keys, obsolete `all`, empty
lists and wrong value types fail validation. Rules are bounded to 1,024 entries,
16 KiB per resource, and 1 MiB aggregate resource bytes, including merged CLI rules.
No resource values or TOML source excerpts are included in configuration errors.

Explicitly selected `[permissions] enabled=false` and `-A`/`--allow-all` select
unrestricted mode within immutable host ceilings. Either conflicts with selective
allow/deny entries from any source, even `read=false`. CLI grants otherwise union
with selected policy grants; denies from either source always win, in any order.
`--no-prompt` remains compatible with either mode. Trust is not remembered.

CLI-relative resource paths use invocation cwd; policy-relative paths use the
selected file's parent directory. Existing files are exact scopes and existing
directories are trees. A missing path is exact unless it ends with a directory
separator. Descriptors use canonical existing ancestors and reject unsupported
paths; no destination is created while compiling them. Windows canonical path
scopes currently fail closed pending native adapters. Network descriptors reuse
URL/IDNA normalization without making DNS queries or opening connections.
Scoped Unix regular-file operations and named environment access use the adapters
described below. Other resource-free checks require whole-category authority and
fail closed for partial grants. The network, process and database adapter
limitations below remain part of the effective policy contract.

Test cases and web requests receive compiled, bounded startup data before script
initialization. Policy files are not reopened for authority by workers. Each
independent case/request has its own execution state. Parent/worker prompting and
reductions use per-execution control. Focused configuration checks are in CLI unit
`permissions`, integration `permissions`, and the web startup policy test.


### Scoped filesystem and environment adapters

On Unix, regular-file reads/writes/appends, byte equivalents, size/modified queries,
line readers, CSV readers, local includes and file logging support read/write scopes.
They use directories pinned during host setup and safe rustix descriptor-relative
opens. Script-driven path access does not use ambient canonicalize/check/open.
Parents must already exist. Directory components and the final file are opened
without following symlinks; only regular files are accepted. Scoped paths must be
absolute after cwd/source resolution, without `..`. Use native canonical spellings
for grants and paths; scoped symlink aliases are rejected rather than followed.
Each independent runtime retains its pinned directory objects. Replacing a root
pathname cannot retarget those handles. CLI startup packets carry directory
(device,inode) identities; replacement between selection and worker installation
aborts setup. Changing an explicitly granted filename's regular contents remains
allowed by namespace authority; this is not content immutability/provenance.

Native adapters add conservative ASCII case matching to scoped denies, including
revocations and ceiling denies. Thus a different capitalization cannot bypass a
deny on case-insensitive volumes. This can deny extra spellings on case-sensitive
volumes. Non-ASCII path comparisons in a category with scoped path denies are not
proved equivalent and fail closed. Unicode filenames remain supported where no
such deny is present. Windows scoped files remain unavailable pending a reviewed
native reparse/name-equivalence adapter; broad existing automation is unchanged.

Directory enumeration/traversal/create/remove, exists/canonical/change-directory,
copy/move/delete, atomic replacement, archive extraction, temporary files/locks, binary file
streams, HTTP download publication and upload save/move still require whole-category
authority. Partial grants do not fall back to their ambient implementations. These
operations require additional safe traversal/publication primitives before scope
support can be enabled. Existing host filesystem-root policies on those legacy
paths retain their documented non-adversarial limitations. No complete OS sandbox
or general adversarial containment claim is made.

`Env::get/has/set/remove` and `RuntimeContext::env` check the actual variable name.
`Env::all` returns only currently authorized entries, bounds names/values/map slots
before copying, and never decodes unauthorized values. A disabled legacy environment
host switch still rejects enumeration. Existing broad native environment access
retains its original OS-string behavior. Scoped Windows names currently support
ASCII case equivalence; non-ASCII equivalence fails closed. Environment mutations
remain local to the runtime snapshot. Child inheritance filters this snapshot by
current env-name grants; per-call overrides also require that name grant.

Checked files recheck shared manager authority at each chunk. File/Csv buffered
readers check before exposing cached bytes; close/drop only releases ownership.
Cancellation and limits remain independent of authority. Host-approved dynamic path grants
prepare additional pinned roots without replacing existing identities; externally
added grants whose roots were not acquired still fail closed. Host root acquisition
is implemented; revocations take effect on held descriptors. Trusted Rust hosts
can prepare a new execution with `PermissionConfig::from_manager`/`with_manager`.

Scoped includes select a local namespace without probing existence or falling
back to the package resolver. Bare dependency-name resolution requires whole-category
read authority until a safe scoped resolver exists; explicit local paths retain
the checked include path. This prevents denied filename existence from influencing
package-resolution diagnostics. Missing authorized local files retain ModuleNotFoundError.


### Network, process and database adapters

Outbound HTTP (including streaming, retries, cookies and optional cURL), connected
TCP and connected UDP check the requested endpoint and actual selected numeric
peer. Names use URL/IDNA normalization; a name grant does not bypass explicit IP
denies. A hostname must be authorized before DNS; an IP-only grant does not allow
arbitrary name resolution. Intent checks conservatively use the unspecified
IPv4 peer: denying 0.0.0.0 also rejects hostname lookup. DNS is a host resolver operation, not an independent
script-visible DNS API. DNS waits consume the operation deadline and check
cancellation/reductions. At most eight host resolver threads may remain active;
a timed-out libc lookup retains its slot until it finishes, then releases it.
Resolver results are limited to sixteen peers. Each redirect is checked before
the next connection.
HTTP keeps the original Host/TLS server name, disables proxies and pooling, and
checks authority while transmitting, reading and exposing buffered bodies. Custom
Host overrides are unavailable with partial net authority. cURL pins numeric
connections and retries only connection failures against remaining approved peers
within the original deadline. PostgreSQL similarly uses approved numeric sockets
and the original normalized TLS name. This is endpoint authority, not URL-path
access control or a substitute for verified TLS. Existing limits remain in force.

Scoped bind/listen/accept and unconnected/bound UDP operations remain unavailable;
they require whole net authority. Connected handles recheck at use; owned close is
allowed after revocation. Scoped executable launch remains unavailable pending a
reviewed native executable-identity primitive. Broad run permits trusted commands;
it does not confine their own filesystem/network effects. Child environments
include only granted names; ungranted names and unauthorized overrides do not
reach the child. Windows additionally forwards SystemRoot/WINDIR for native
bootstrap. Bare-program lookup can use the host PATH internally without exporting
PATH to a child lacking its env grant. Shell execution retains its separate host
opt-in. Owned process cleanup can kill/reap after revocation. Handle polling uses
run; unrelated PID inspection (including `Process::exists` for a non-self PID)
requires sys. Self PID and platform/architecture constants remain harmless.

Trusted selected policies may define immutable connections:

```toml
[permissions]
db = ["inventory"]
[permissions.connections.inventory]
dsn = "sqlite::memory:"
# user = "..."
# password = "..."
[permissions.connections.inventory.options]
busyTimeoutMs = 1000
```

Only an explicitly selected policy supplies this registry. Discovered project or
package metadata never binds names. Names are strict lowercase identifiers under
the DB resource grammar. The registry is bounded and credentials are redacted
from Debug/diagnostics. Relative SQLite paths and tlsCaFile options are resolved
against the selected file's parent before worker startup. Embedders provide
`ContextOptions.database_bindings`; their paths resolve against runtime cwd.
`Sqlite::openNamed(name)` and `Db::connectNamed(name)` take only a name: scripts
cannot replace the DSN, credentials or connection options. Raw open/connect needs
whole db authority. Network databases additionally require net, and custom CA
files additionally require checked read authority. Revocation is checked on
connection/statement use and during cooperative worker/progress checkpoints.

Named in-memory SQLite works without filesystem/net grants. File SQLite needs
whole db/read (and write when writable) authority: scoped file databases are
rejected before opening until a native VFS can mediate journals/WAL and every
SQLite open. No SQL parser infers table/statement roles. MySQL's opaque client
resolver currently requires whole net authority; partial net grants fail before
its native connection. PostgreSQL supports scoped net through its wire adapter.
Owned close/drop still releases database resources after revocation. Already
admitted kernel/native operations may finish; checks cannot undo sent packets or
committed SQL. Parent reductions propagate to active workers over their execution
control channels and take effect at checkpoints after receipt.


### Permission prompt workflow

Foreground run installs the trusted terminal service only after policy startup.
Interactive stdin and stderr plus a controlling terminal are required. Answers
come from /dev/tty or the Windows console, not the script's input stream. No-option
execution still uses legacy automation; an explicit permission prefix selects a
policy. `--no-prompt` disables terminal installation. Programmatic embedders use
an injected PermissionPrompt service; arbitrary script/request data is never a
service. Test/web workers forward requests to that parent service; workers never
read approval from script pipes or HTTP input. `--no-prompt` also disables parent
approval for workers. Forking an execution drops its host prompt service; the host
explicitly installs each new execution control service.

For example, run [permissions.scripta](../examples/permissions.scripta) with
`scripta run --allow-sys --no-prompt examples/permissions.scripta`: its ungranted env request
returns false without reading a response. During the legacy-default migration,
--no-prompt alone disables prompts without selecting a restricted policy; a
selected policy or allow/deny rule supplies that authority selection.
`--allow-env=SCRIPTA_EXAMPLE_CONFIG`
permits the name without revealing its value. Revocation then makes its check
false; no request can self-grant or override that reduction. Use the
[API reference](standard-library.md#permission-inspection-and-requests) for scope
normalization, list schema, ceilings, terminal bounds and cancellation behavior.

Validation uses deterministic injected host services and bounded local pseudo-
terminal fixtures. No normal test waits for a human. Native Windows console and
cross-process prompting need their own platform/phase evidence; macOS PTY success
does not establish Windows support.


### Permission audit and migration

Auditing is opt-in and leaves the selected authority unchanged:

```sh
scripta run --audit-permissions=json --allow-sys --no-prompt examples/permissions.scripta
scripta run --audit-permissions=text --policy=examples/permissions-policy.toml --no-prompt examples/permissions.scripta
scripta run --audit-permissions=json --audit-permissions-output=permissions-audit.jsonl --policy=examples/permissions-policy.toml --no-prompt examples/permissions.scripta
```

Put these options before the source path and before test/serve options. The default
destination is parent stderr, separate from script stdout, test JSON reports and
HTTP responses. Stderr can also contain ordinary diagnostics and script error
output; use a dedicated new file when consuming only audit records as JSONL.
`--audit-permissions-output=<new-file>` requires auditing, creates
a new file exclusively, and refuses existing files, symlinks and `-` (stdout).
Unix files are created with mode `0600` subject to the host umask. Select a trusted
parent directory; this setup path does not claim adversarial ancestor containment.
No policy file or script value can enable audit output or select its destination.

Text emits one escaped/fixed-label line per observed permission check. JSON emits
one object per line, schema version 1, with fields `version`, `event` (permission),
`execution`, `sequence`, `category`, `operation`, `allowed`, `source`,
`resource_kind`, `resource_id`. Sequence is command-wide and starts at 1; execution
is foreground or an opaque parent execution ID for each worker case/request.
Resource IDs are opaque 64-bit descriptor fingerprints (JSON integers, text hex),
with null/all for category-only checks. Endpoint scope requests hash the descriptor
without DNS; connected network checks also include the approved peer. Raw paths,
names, addresses, executable identity tokens, arguments, DSNs, credentials,
environment values and source text are omitted. Fingerprints are correlation hints
within a build/host, may collide, and are neither authorization nor secret hashes.
Custom operation labels become native; only fixed labels enter diagnostic output.

Sources distinguish effective policy, missing authority, explicit denies, immutable
ceilings, host switches, revocation, unsupported/unavailable state, host requests,
and reductions. The operation label identifies explicit script requests. An allow records a capability decision, not proof
that native I/O completed successfully. Predicates (`permission_check`, list/mode,
allows_legacy/allows_resource) remain free of audit I/O. Filtered enumeration and
owned cleanup need not emit individual records. Audit therefore observes actual
mediated admissions and explicit requests/reductions, not all possible effects.
A denied first operation cannot expose code never reached. Auditing never learns,
writes or grants a policy automatically; review scopes manually using source and
the adapter matrix. Never derive permission flags from fingerprint values.

The parent serializes and flushes records with hard limits: at most 4096 records,
1 MiB of audit records total and 1024 bytes per record per invocation, shared by all test cases or
web requests. Audit-disabled execution does not install a sink. Worker records use
the authenticated control channel and wait for the parent write acknowledgement;
workers cannot open an audit destination. Write/flush failure or exhausted limits
returns AuditError and makes the CLI exit unsuccessfully even if script catches it.
Web failures signal supervisor shutdown; control failure interrupts affected
workers. Writes can fail after partial output, and already admitted native I/O,
approved grants or revocations are not rolled back. Arbitrarily blocking host
writers are not a bounded-time service; use ordinary local diagnostic destinations.

Migration steps for the current incremental build:

1. Run controlled workloads with explicit allow/deny scopes and --no-prompt; use
   optional audit to inspect reached checks. Missing policy/default execution is
   still legacy automation in this phase. Restricted defaults have not shipped.
2. Select [permissions-policy.toml](../examples/permissions-policy.toml) explicitly
   for the named environment example. Discovered package/dependency configuration
   never grants authority. Relative policy paths resolve from that policy's directory.
3. Use -A/--allow-all or explicitly select
   [permissions-unrestricted.toml](../examples/permissions-unrestricted.toml) only
   when the application should have broad authority. Both retain immutable host
   ceilings, web worker bans, TLS, ownership, limits and native API rules. They
   conflict with selective allow/deny entries; bad selected policy is still fatal.
4. Catch PermissionError for recoverable denials and preserve failed assignments;
   do not retry by self-granting. FFI grants remain unsupported without a reviewed
   foreign loader. Native feature availability and unsupported scoped adapters
   remain separate from permission_check results.

Rust hosts should replace direct mutation of the removed PermissionConfig.allowed
field with checked allow_legacy/deny_legacy/clear_legacy switches and an explicit
PermissionManager policy installed through from_manager. A switch alone grants no
manager authority. deny_all disables both host switches and sensitive grants;
legacy_automation explicitly requests the temporary permissive migration behavior.
Default still selects that migration behavior today; do not depend on it for a
future restricted-default host. with_manager is trusted startup setup and must
preserve the immutable ceiling; fork creates independent execution state, while
clones and effectful native jobs share their originating manager.

CLI worker startup is host-compiled, private and versioned; internal worker commands
are not stable embedding interfaces. Use scr-web's documented trusted startup and
execution-control hooks. Startup drops prompt services; each worker execution gets
a parent control lifetime, and dynamic grants do not survive into another case or
request. Native audit handlers are explicit trusted host services; clones/forks
retain the diagnostic sink, so embedders must attach an appropriate execution
label/service for independent executions. The CLI attaches fresh remote services.
Legacy automation keeps process.shell disabled unless a host opts in. Whole run
CLI grants and explicit unrestricted selection opt into the shell switch; scoped
run is still unavailable. Shell permission does not bypass process/native rules or
environment filtering; subprocesses and arbitrary native code are not OS-sandboxed.
