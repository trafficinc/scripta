# Development

## Setup and validation

Work from the workspace root with `rust-toolchain.toml` (edition 2024, minimum
Rust 1.89). Use [AGENTS.md](../AGENTS.md#validation) for the required checks and
native `TARGET`; set `MACOSX_DEPLOYMENT_TARGET=15.0` on macOS. Build/test/lint
validation needs explicit native targets and `--locked`; the short examples below
show command forms:

```sh
cargo fmt --all
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo run -p scr-cli -- run examples/variables.scripta
cargo run -p scr-cli -- check examples/hello.scripta
cargo run -p scr-cli -- fmt --check examples/hello.scripta
```

Use `scripta` and `.scripta` for new work; `scr`, `.scta` and `.scr` remain
compatible. New scripts need no opening tag. See the [CLI reference](../README.md#cli-reference),
[language specification](language-spec.md), [standard library](standard-library.md)
and [platform compatibility](compatibility.md).

Start with affected tests. Cross-crate, public API, dependency or feature changes
also require formatting, full default/all-feature tests and all-target/all-feature
Clippy. Check Rust 1.89 after dependency changes. Use `--offline` for cached
artifacts, not an intentional first fetch. Run default and all-feature tests
**sequentially** when sharing a target directory: one build can overwrite the CLI
executable another suite is using.

Use disposable local fixtures and loopback services; process/socket tests may need
sandbox approval. Preserve assertions and platform guards. Validate changed
`.scripta` examples with `fmt --check`, `check` and controlled `run`; syntax checks
alone do not execute code. Record revision, compiler, native OS/architecture,
commands, failures and ignored tests. Local success is not evidence for another
platform or a native release.

## Test map

Cargo discovers integration tests under each crate's `tests/`. Root `tests/fixtures/`
holds shared inputs; root `tests/language/` and `tests/integration/` are organizational,
not automatically discovered targets. Unit tests live beside implementation.

| Area | Focused coverage and references |
| --- | --- |
| Language semantics | `scr-runtime` and `scr-cli` integration targets: `constants`, `construction`, `switch`, `dynamic_members`, `private_fields`, `readonly_fields`, `interfaces`, `exceptions`. Parser tests cover syntax/recovery; CLI tests cover checking, formatting and diagnostics. |
| Runnable language examples | Matching files in `examples/`; `release_examples` executes self-contained examples. Native constant fixtures need their test host registration; see [constant registration](writing-extensions.md#register-constants). |
| Data APIs | `scr-stdlib` targets `full_url`, `url`, `archives`, `configuration`, `date_operations`, `system_date_log`, `collection_callbacks`, `collections`; corresponding source modules test budgets and cancellation. |
| Host I/O | `scr-stdlib` targets `process`, `binary_streams`, `streams`, `data_handling`, `http_conveniences`, plus unit tests in `src/process/interactive.rs` and `src/http/`. |
| Cleanup and ownership | `scr-runtime/tests/native_cleanup.rs`; `scr-stdlib/tests/temporary.rs`, `web_sessions.rs`, `web.rs`; `scr-web/src/worker.rs`, `uploads.rs`; CLI `web_server` and `packages`. |
| Database ownership | `scr-db/src/tests.rs`, `scr-ext-sqlite/tests/sqlite.rs`, and backend-specific tests. Live external-service fixtures remain separate. |
| Native ABI/SDK | `scr-extension-ffi` and `scr-extension-host`; CLI `native_extensions`, `package_extensions`, `global_config`, `web_server`. See [native extension validation](native-extension-validation.md). |

Resource changes need exact/plus-one limits, cancellation, alias/closed-state
checks, failed-assignment preservation and unchanged denied destinations.
Text-processing changes need explicit LF/CRLF byte fixtures; preserve `.gitattributes`
exceptions and upstream notice bytes.

### Optional backends and package requirements

SQLite is default-enabled. MySQL, PostgreSQL and cURL use `--features mysql`,
`--features postgres` and `--features curl`; consult [SQLite](sqlite.md#building-with-sqlite),
[database connectors](database-connectors.md), [PostgreSQL](postgres.md) and [cURL](curl.md).
CLI execution, checking, embedding, test and web workers share
`crates/scr-cli/src/extensions.rs`; inspect compiled versions/capabilities with
`version --verbose`. New behavior needs focused tests and runnable examples.

Test default, minimal, backend-only and all-feature configurations where affected.
For package requirements, the ignored cross-binary test
`native_requirements_are_revalidated_when_an_installed_project_moves_to_another_binary`
needs MySQL-enabled and minimal executables in `SCR_EXTENSION_COMPATIBLE_BINARY`
and `SCR_EXTENSION_INCOMPATIBLE_BINARY`. It uses local projects, not a database;
an ignored run is not a pass. See [package requirements](packages.md#native-extension-requirements).

cURL tests use local socket/TLS fixtures; `--test curl batch_` covers batch admission,
ordering, retry/budget boundaries and publication. Keep shared stdlib HTTP tests.
Audit native libraries and bundled-source notices before distributing a cURL build.

### Interruption and cleanup

Keep cleanup failures sticky through teardown and test worker retirement/recovery.
Supervised Temp tests cover ownership before publication, quota reservation/retry,
worker death and replaced-path preservation. Session and transferred-callable tests
cover originating-runtime authority and host-guard lifetime independently of aliases.

Session backend unit tests (`scr-stdlib/src/web_sessions.rs`) inject staged-write,
publication, rotation and replay failures and kill child writers. Assert complete
records, revoked IDs, preserved later updates, released locks and reclaimable
staging. Package backend tests (`scr-cli/src/packages.rs`) interrupt installation,
rollback and cleanup; preserve exact LF/CRLF metadata, lock absence and unrelated
recovery directories. These establish bounded process-interruption cases, not
power-loss durability.

CLI package Git fixtures use child-specific PATH/TMPDIR and local fake executables.
They kill the CLI during clone/index work and verify descendant shutdown, temporary
cleanup, output/protocol limits, credential redaction, parent-path compatibility
and replaced-root preservation. Keep Unix fixtures guarded; helper/OS death is a
separate boundary. See [package recovery and supervision](packages.md#install-and-update).

Stream/process tests cover interruption after I/O progress, peer EOF, descriptor
release, quota reuse and subsequent execution. Collection callback and SDK unit
hooks inject vector-reservation failures and verify exactly-once state destruction.
These test-only hooks synthesize `TryReserveError`; they do not exhaust the real
allocator or cover every allocation.

Library child-process fixtures share the test-only `DESCRIPTOR_LIFECYCLE_TEST`
guard with descriptor-close/lock probes: fork can retain a description briefly
until exec. Keep close assertions strict and isolate fixtures. Compare process cwd
by canonical directory identity, not Windows short/extended path spelling.

### Sanitizers

Use an installed nightly with `rust-src`, a separate target directory and unchanged
locks; retain the pinned compiler/MSRV. Optimized instrumented evaluator frames
avoid premature host-stack overflow without changing recursion guards. Start
without a `RUST_MIN_STACK` override:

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

This covers runtime unit tests. For FFI, instrument the host, SDK libraries and
independent ABI fixtures with the same compiler/sanitizer. Nested Cargo builds
must rebuild std; direct `rustc` needs explicit sanitizer and matching std arguments
because it does not consume `RUSTFLAGS`. Use `--offline` after caching dependencies.

Retain compiler/host details, arguments, original failures, ignored counts and
clean/deliberately faulty detector controls outside the repo. On ARM macOS, compare
thread/TLS LeakSanitizer reports before and after repeated runtimes with no-thread
and joined-thread controls. Do not remove cancellation handlers or broadly suppress
stacks to obtain a pass. Report address-only and leak-enabled checks separately;
sanitizer timing is not production performance or release evidence. References:
[Rust sanitizers](https://doc.rust-lang.org/unstable-book/compiler-flags/sanitizer.html),
[AddressSanitizer](https://clang.llvm.org/docs/AddressSanitizer.html).

## Local disk cleanup

Requires Python 3.9+ and Git. Stop builds, tests, benchmarks and other writers;
preview before deleting:

```sh
python3 scripts/clean_local.py
python3 scripts/clean_local.py --apply
```

Defaults remove only project `target/` and `__pycache__/` trees under source/tooling
folders. Global Cargo caches, toolchains and custom target directories are retained.
Removing build outputs makes the next build slower. Optional categories are explicit:

```sh
python3 scripts/clean_local.py --dist --benchmark-results --temp
python3 scripts/clean_local.py --dist --benchmark-results --temp --apply
```

`--dist` includes release/validation evidence; `--benchmark-results` selects
`benchmarks/results/` but preserves fixtures and `benchmarks/evidence/`; `--temp`
selects all `.temp/`, including experimental source copies and evidence. Back up
records first. All three categories are preserved by default.

The script locates its repository, validates candidates before deletion and refuses
tracked files, nested Git metadata, links/junctions and special entries. Other
source, config, credentials, `.scripta/` dependencies and untracked work are retained.
Size estimates are logical file lengths, not guaranteed recovered disk space.
Exit codes: 0 success, 1 failure; deletion is not rolled back after partial failure.
Safety tests use disposable repositories:

```sh
python3 -B -m unittest discover -s scripts -p 'test_clean_local.py'
```

## Dependency security checks

Install the scanner outside the repository and audit the locked graph:

```sh
cargo install cargo-audit --locked
cargo audit
```

Include optional/dev dependencies; trace exposure with
`cargo tree --workspace --all-features -i PACKAGE`. Review informational findings
without blanket ignores, update introducing dependencies/pins intentionally,
preserve MSRV and TLS verification, run dependency-change checks, then reaudit.
Compilation alone does not establish an advisory fix. Keep the frozen
`tests/fixtures/date-format-compatibility.json` contract and backend-specific TLS
checks; see [architecture](architecture.md#calendar-and-mysql-tls-backends).

## Local secrets and personal information scan

Install Gitleaks outside Git, then run the local wrapper:

```sh
python3 scripts/scan_sensitive.py
```

Requires Python 3.9+ and Gitleaks 8.25+ (tested with 8.30.1). Select the executable
with `--gitleaks`/`GITLEAKS_BIN`; ignored `.security-tools/gitleaks` is a fallback.
The script never downloads tools or uploads source/findings.

Defaults scan current tracked/untracked/ignored files and patch history on all
local Git refs. Use `--scope files`, `--scope history` or `--root PATH` as needed.
Generated outputs/caches and built-in exclusions apply; links, archives, unfetched
refs and unreachable/deleted objects are not scanned. Inline allow comments and
local fingerprint ignores do not suppress wrapper findings; no source fixtures
are explicitly exempted.

Rules add email, labeled phone and US SSN patterns to built-in secrets. Human
review is required; public/example data can match, and names, addresses, other
national IDs and arbitrary passwords are not comprehensively detected.
`.security-reports/findings.json` stores redacted rule/path/line/scope/commit and
scanner metadata, never matched values, source, author identities or messages.
Exit codes: 0 clear, 1 findings, 2 failure. Failure preserves the previous report;
do not treat it as fresh. Keep executables/reports ignored. Regression tests:

```sh
python3 -m unittest discover -s scripts -p 'test_scan_sensitive.py'
```

## Native candidate builds

The manually dispatched [Build release candidate](../.github/workflows/native-validation.yml)
workflow validates Ubuntu 22.04 x86-64, macOS 15 ARM64 and Windows Server 2022
x86-64. Per platform, three parallel 120-minute test jobs run debug
(default/all/minimal SQLite, formatting, Python and Clippy), dist-default
(default/minimal SQLite) and dist-all-features checks. Packaging waits for all three.

Packaging verifies phase identity, revision, compiler, target, epoch and logged
results, then checks dependencies, archives, extracted-package smoke, checksums
and identical-input repacks. Assembly requires all three platforms. Caches are
separated by platform/target/phase, lock/manifests/toolchain/config and revision;
cache reuse never skips checks. Failed checks may save caches; canceled/timed-out
jobs do not. Reports/logs are artifacts, not caches; `validation.json` records timings.

Local full validation is sequential:

```sh
python3 scripts/validate_native.py --target TARGET --output dist/native-validation/local
```

Split runs use `--phase debug`, `dist-default`, `dist-all-features`, then
`--phase package --inputs DIRECTORY` with all three phase artifacts. Use a fresh
output directory to preserve receipts. See [native validation](native-extension-validation.md)
and [release evidence requirements](../AGENTS.md#native-platforms-and-releases).

## Python tooling tests

Run without building Rust or accessing GitHub:

```sh
python3 -m unittest discover -s scripts -p 'test_*.py'
```

Fixtures cover LF/CRLF, rollback and `core.autocrlf=true`; build inputs remain LF,
while byte-exact fixtures/notices retain their bytes. Platform evidence remains
separate; see [AGENTS.md](../AGENTS.md#native-platforms-and-releases).

## Formatter and diagnostic tooling

`scripta fmt [--check] <file>` and `scripta fmt <file> --check` share
`scr_cli::formatter::format(source)`. It preserves tokens, literals, comments,
BOM/shebang and interior multiline bytes; normalizes external whitespace to four
spaces/LF/final newline; rejects malformed input without writes; and re-lexes to
verify token identity before atomic replacement. Permissions and an addressing
symlink are preserved. `--check` never writes; differences produce E0502/exit 1.
Source extensions stay LF through Git attributes; snapshots/benchmark fixtures
retain byte-exact newline exceptions.

`check` validates syntax, declaration/signature ordering and definite known types
and interface contracts without evaluating defaults or loading modules. Duplicate
functions in one lexical body and repeated parameters are rejected; separate
blocks can reuse names. Imported identities, unresolved ancestry and dynamic paths
remain runtime decisions. See [interface contracts](objects.md#interfaces-and-composition).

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

Success is 0; language/formatter/runtime failures exit 1; explicit `exit(code)` is
preserved; cooperative interruption is 130. Codes are stable categories, prose is
not a machine API. Excerpts use Unicode scalar columns, one-space tabs, logical
LF/CRLF/CR lines and EOF carets. Included syntax failures retain their codes/hints.
Parser limits are 64 nesting levels and 256 expression nodes (E0204), independent
of runtime call/include limits; split large expressions into intermediate values.

Formatter snapshots in `crates/scr-cli/tests/snapshots/formatter` verify execution
before/after, idempotence and no-write failures. Proptest runs Unicode/token noise
and generated formatter cases; replay printed seeds/regressions. Deep nesting and
operator-chain cases improve robustness without proving all inputs safe.

## Coverage-guided fuzzing

The separate [fuzz package](../fuzz/README.md) provides `lexer_parser` for lexing,
recovering/expression parsing and truncated-token span invariants. It executes no
scripts or host capabilities and is absent from interpreter/release dependencies.
Follow its README for nightly/C++ setup, bounded runs, seed/artifact replay and
regressions. Reviewed seeds live in `fuzz/seeds/`; generated corpus, artifacts,
coverage and builds remain ignored. Use native targets/deployment settings;
results do not establish other-platform release support.

## Benchmarks and runtime safety

Use the [benchmark guide](../benchmarks/README.md), [comparison methodology](../benchmarks/comparison/README.md)
and [published performance table](performance.md). Run tests before timing; avoid
concurrent builds/tests; freeze matched optimized binaries; alternate paired runs;
verify complete outputs; retain raw samples outside public assets. Report variability,
not an overhead guarantee or CI threshold. Test-only instrumentation needs no
production timing when behavior is unchanged.

Choose workloads affected by the change: runtime setup/execute/drop
(`execution_state_bench`), healthy/resource-using HTTP, Temp/session/rotation,
stream churn, file/copy/TCP work, native-resource lifecycle, package mutations and
Git/cache/local operations. Measure failure/replacement paths separately.

`cargo bench -p scr-stdlib --bench collections --locked --offline --target TARGET`
emits checked CSV observations with setup outside timers and execution/copy/
cleanup inside. See [callback comparisons](../benchmarks/callbacks/README.md) and
the [before/after driver](../benchmarks/callbacks/owned_arguments.py); retain startup,
stable ties, typed keys and source hashes (`--source`) when reviewing optimizations.
Resource limits/redaction are in the [standard library](standard-library.md#distribution-and-resource-behavior);
ownership is in [architecture](architecture.md#runtime-ownership).

## Release package outputs

Public releases contain exactly three SQLite-enabled platform archives and
`SHA256SUMS`. Archives contain the interpreter, compatibility command, required
runtime dependencies and legal notices; docs/examples/playground/evidence stay out.
Notices preserve upstream bytes, flatten immediate `LICENSES`/`licenses` entries
with `LICENSES-`, and fail on missing text without reviewed supplements.
`.package.json`, smoke probes, logs and validation records are local/internal only;
smoke probes run in a temporary extracted directory.

`scripts/publish_release.py` stages public files separately from the sibling
`<output>-validation` records. No evidence ZIP is published. Saved builds are
revalidated; manual promotion needs `--validation PATH` for the source candidate.
Missing/expired evidence needs a new native build; checksums cannot replace it.
Commit/publish only when authorized.

## Mail and global configuration checks

Machine `scripta.ini` is optional and independent of projects. Inspect sanitized
settings with `scripta config` or `--config=/absolute/path/scripta.ini config`;
see [configuration](configuration.md). Never place credentials in fixtures/diagnostics.
Tests use a fake Python sendmail and disposable loopback SMTP/TLS with independent
MIME parsing, never real email. Focused commands:

```sh
cargo test -p scr-stdlib --lib mail --locked --target TARGET
cargo test -p scr-stdlib --test mail_smtp --test configuration --locked --target TARGET
cargo test -p scr-cli --test global_config --locked --target TARGET
cargo test -p scr-cli --test web_server mail_snapshot --locked --target TARGET
```

Keep name filters separate from integration targets: `mail` can select zero tests
in `configuration`/`mail_smtp`. Cross-crate/dependency changes still require full
checks and Rust 1.89; dependency metadata alone may miss newer upstream syntax.
Preserve cancellable DNS, verified TLS, encoding limits and uncertain-submission/
no-retry behavior on upgrades. The example is preview-only without `--send`;
submission tests need fake programs or relays and disposable INIs. Service acceptance
is not durable queue or inbox-delivery evidence; other native platforms are separate.

## Native SDK and resource checks

The [ABI guide](native-extensions.md) separates safe manifests/settings in
`scr-extension-host` from trusted loading/FFI in `scr-extension-ffi`, the sole
scoped unsafe exception. Core native registration/worker checks:

```sh
cargo test -p scr-extension-ffi -p scr-extension-host --locked --target TARGET
cargo test -p scr-cli --test native_extensions --test global_config --test package_extensions --locked --target TARGET
cargo test -p scr-cli --test web_server native_extensions --locked --target TARGET
```

ABI 2/SDK resource checks also select all native worker cases:

```sh
cargo test -p scr-extension-ffi -p scr-extension-host --locked --target TARGET
cargo test -p scr-cli --test native_extensions --test global_config --test package_extensions --locked --target TARGET
cargo test -p scr-cli --test web_server native_ --locked --target TARGET
```

Use [native extension validation](native-extension-validation.md) for platform
procedures and evidence. SDK fixtures build separate Cargo cdylibs; raw ABI
fixtures use rustc. Test aliases, origin/closed state, exact/plus-one payload/count/
metadata limits, failed assignment, panic rollback, native-loop cancellation,
fatal limits and destructor/teardown failure. All registration paths need matching
signatures/constants. Run native greeting/digest examples through `fmt --check`,
`check`, `run` with disposable explicit INIs. Rebuild ABI-1 prototypes without
rewriting historical receipts. Native library/notices checks remain required for releases.

## Experimental core fibers

See [experimental fibers](experimental-fibers.md). Start with native
`cargo test -p scr-runtime --features experimental-fibers --locked --target TARGET`,
then run the full checks for runtime/feature/dependency/API changes. Keep the
coroutine dependency disabled by default. CLI trials also need the `scr-cli`
feature and `cargo test -p scr-cli --features experimental-fibers --test fibers
--locked --target TARGET`.

Validate examples with ordinary `fmt --check`, then fiber-aware
`check --experimental-fibers` and `run --experimental-fibers`. Benchmark-only
edits need affected tests/lints; production scheduler/I/O work remains separate.
Preserve failed receipts and document accepted deviations. Freeze ordinary release
workers before building experimental ones; run RSS/profiling separately from timing.
See [suspension measurements](../benchmarks/fibers/suspension.md) and
[CLI timing](../benchmarks/fibers/cli/README.md).
