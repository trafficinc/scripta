# Development

## Setup and validation

Use the workspace root, pinned `rust-toolchain.toml`, edition 2024 and Rust 1.89
minimum. Follow [AGENTS.md](../AGENTS.md#validation) for the complete checks and
native `TARGET`; set `MACOSX_DEPLOYMENT_TARGET=15.0` on macOS. The examples below
show command forms; validation needs explicit native targets and `--locked`:

```sh
cargo fmt --all
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
cargo run -p scr-cli -- run examples/variables.scripta
cargo run -p scr-cli -- check examples/hello.scripta
cargo run -p scr-cli -- fmt --check examples/hello.scripta
```

Use `scripta` and `.scripta` for new, tag-free scripts; `scr`, `.scta` and `.scr`
remain compatible. The benchmark driver accepts `--scripta`/legacy `--scr`; the
playground launcher retains `--scr`. References: [CLI](../README.md#cli-reference),
[language](language-spec.md), [standard library](standard-library.md),
[extension registration](writing-extensions.md) and [platform support](compatibility.md).

Start with affected tests. Cross-crate, public API, dependency and feature changes
also need formatting, full default/all-feature tests and all-target/all-feature
Clippy. Check MSRV after dependency upgrades. Use `--offline` for cached dependencies.
Run default and all-feature suites **sequentially** with a shared target directory:
building one can replace the CLI executable used by another.

Use disposable local fixtures and loopback services; process/socket tests may need
sandbox approval. Preserve assertions and platform guards. Run changed examples
through `fmt --check`, `check` and controlled `run`; syntax checks do not execute
code. Record revision, compiler, native host, commands, failures and ignored tests.
One platform's results do not establish another's or release support.

## Finding tests

Integration targets live under each crate's `tests/`; unit tests live beside code.
Root `tests/fixtures/` holds shared inputs. Root `tests/language/` and
`tests/integration/` are organizational, not Cargo-discovered targets.

| Area | Test locations |
| --- | --- |
| Language, objects and checking | `scr-runtime`/`scr-cli` targets `constants`, `construction`, `switch`, `dynamic_members`, `private_fields`, `readonly_fields`, `interfaces`, `exceptions`; parser tests cover syntax/recovery. |
| Examples | `scr-cli --test release_examples` executes self-contained examples. Native constants need fixture registration; see [constant registration](writing-extensions.md#register-constants). |
| Data APIs | `scr-stdlib` targets `full_url`, `url`, `archives`, `configuration`, `date_operations`, `system_date_log`, `collections`, `collection_callbacks`, plus corresponding source modules. |
| Host I/O | `scr-stdlib` targets `process`, `binary_streams`, `streams`, `data_handling`, `http_conveniences`; unit fixtures in `src/process/interactive.rs` and `src/http/`. |
| Ownership/cleanup | `scr-runtime/tests/native_cleanup.rs`; stdlib `temporary`, `web_sessions`, `web`; `scr-web/src/worker.rs`, `uploads.rs`; CLI `web_server`, `packages`. |
| Database handles | `scr-db/src/tests.rs`, `scr-ext-sqlite/tests/sqlite.rs` and backend suites; live external-service tests remain separate. |
| Native ABI/SDK | `scr-extension-ffi`, `scr-extension-host`; CLI `native_extensions`, `package_extensions`, `global_config`, `web_server`. |

Resource changes need exact/plus-one limits, cancellation, alias/closed-state checks,
failed-assignment preservation and unchanged destinations on failure. Text changes
need explicit LF/CRLF fixtures; preserve `.gitattributes` exceptions and notice bytes.

SQLite is default; MySQL/PostgreSQL/cURL use `--features mysql`, `postgres`, `curl`.
See [SQLite builds](sqlite.md#building-with-sqlite), [database connectors](database-connectors.md),
[PostgreSQL](postgres.md) and [cURL](curl.md). Registration is shared through
`crates/scr-cli/src/extensions.rs`; inspect capabilities with `version --verbose`.
Test affected default/minimal/backend-only/all-feature configurations. cURL batch
checks use `--test curl batch_`; retain shared HTTP tests and native library/notices audits.

The ignored cross-binary package test
`native_requirements_are_revalidated_when_an_installed_project_moves_to_another_binary`
requires MySQL-enabled/minimal executables in `SCR_EXTENSION_COMPATIBLE_BINARY`
and `SCR_EXTENSION_INCOMPATIBLE_BINARY`. It uses local projects, not a database;
an ignored run is not a pass. See [package requirements](packages.md#native-extension-requirements).

### Interruption and resource safety

Cleanup tests cover sticky teardown failure, worker retirement/replacement,
retained/foreign aliases, permission retry and quota reuse. Supervised Temp fixtures
kill workers after path publication and verify identity-based cleanup and preserved
replacement/symlink targets. Session/callable tests separate host-guard authority
from saved references; process/database/SDK tests verify release and subsequent reuse.

Session backend unit tests in `scr-stdlib/src/web_sessions.rs` interrupt staging,
rotation and recovery; check complete records, revocation, preserved later updates,
stable locks and abandoned staging reclamation. Package unit tests in
`scr-cli/src/packages.rs` interrupt installation, rollback and cleanup; preserve
exact metadata/absence, complete trees and unrelated recovery directories. These
are process-interruption tests, not power-cut evidence.

Stream tests interrupt after I/O progress, verify closure/peer EOF and preserve
failed destinations. Callback/SDK reservation hooks check partial-result cleanup
and exactly-once destruction; they synthesize `TryReserveError`, not real allocator
exhaustion, and compile out of production.

Library child fixtures share the test-only `DESCRIPTOR_LIFECYCLE_TEST` guard with
descriptor-close/lock probes: fork can briefly retain a description until exec.
Hold the guard for the entire fixture lifetime, including child teardown and
post-exit lock assertions. This includes session/Temp interruption fixtures and
sendmail fixtures that spawn through the process backend. Keep assertions strict
and fixtures isolated. Compare cwd by canonical identity,
not Windows short/extended path spelling. Benchmark affected production paths;
test-only hooks need no production timing.

### Sanitizers

Use an installed nightly with `rust-src`, unchanged locks and a separate target
directory; retain the pinned compiler/MSRV. Optimized instrumented frames avoid
premature host-stack overflow without changing recursion guards. Start without
`RUST_MIN_STACK`:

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

This covers runtime units, not every native fixture. FFI checks must instrument the
host, SDK and independent ABI fixtures together. Nested Cargo builds must rebuild
std; direct `rustc` needs explicit sanitizer/matching-std arguments because it does
not consume `RUSTFLAGS`. Use `--offline` after caching dependencies.

Retain original failures, arguments, compiler/host details, ignored counts and
clean/deliberately faulty controls outside the repo. Compare macOS thread/TLS leak
reports before/after runtimes with no-thread/joined-thread controls. Never remove
cancellation handlers or broadly suppress stacks to obtain a pass. Report
address-only and leak-enabled checks separately; sanitizer timing is not production
or release evidence. Guides: [Rust](https://doc.rust-lang.org/unstable-book/compiler-flags/sanitizer.html),
[AddressSanitizer](https://clang.llvm.org/docs/AddressSanitizer.html).

## Local disk cleanup

Requires Python 3.9+ and Git. Stop builds/tests/benchmarks and other writers first;
preview before deleting:

```sh
python3 scripts/clean_local.py
python3 scripts/clean_local.py --apply
```

Defaults select project `target/` and source/tooling `__pycache__/` directories,
preserving global Cargo caches, toolchains and custom targets. Rebuilding removed
executables costs time. Optional categories need explicit flags:

```sh
python3 scripts/clean_local.py --dist --benchmark-results --temp
python3 scripts/clean_local.py --dist --benchmark-results --temp --apply
```

`--dist` includes package/validation evidence; `--benchmark-results` selects
`benchmarks/results/`, preserving fixtures and `benchmarks/evidence/`; `--temp`
selects all `.temp/`, including experimental source/evidence. Back up records first.
These categories are preserved by default.

Candidates are checked before deletion. Tracked files, nested Git metadata,
links/junctions and special entries are refused. Other sources, configs, credentials,
installed `.scripta/` and untracked work are retained. Sizes are logical estimates,
not guaranteed recovered disk space. Exit 0 means success, 1 failure; partial
deletion is not rolled back. Safety tests use disposable repositories:

```sh
python3 -B -m unittest discover -s scripts -p 'test_clean_local.py'
```

## Dependency security checks

Install the auditor outside the repository and scan the locked graph:

```sh
cargo install cargo-audit --locked
cargo audit
```

Include optional/dev dependencies; trace findings with
`cargo tree --workspace --all-features -i PACKAGE`. Review informational warnings
without blanket ignores. Update introducing dependencies/pins intentionally,
preserve MSRV/TLS checks, run dependency-change validation, then reaudit. Successful
compilation does not establish an advisory fix. Preserve frozen date-format outputs
in `tests/fixtures/date-format-compatibility.json` and backend certificate/hostname
verification; see [backend design](architecture.md#calendar-and-mysql-tls-backends).

## Local secrets and personal information scan

Install Gitleaks outside Git, then run locally:

```sh
python3 scripts/scan_sensitive.py
```

Requires Python 3.9+ and Gitleaks 8.25+ (tested with 8.30.1). Select it through
`--gitleaks`/`GITLEAKS_BIN` or ignored `.security-tools/gitleaks`. No tools are
automatically downloaded and no source/findings are uploaded.

Defaults scan current tracked/untracked/ignored files and patch history on local
refs. Use `--scope files`, `--scope history` or `--root PATH`. Generated caches,
built-in exclusions, archives, links, unfetched refs and unreachable/deleted objects
are outside the scan. Inline allow comments and local fingerprint ignores do not
suppress wrapper findings; no source fixtures are explicitly exempted.

Added email/labeled-phone/US-SSN rules need human review: public/example data may
match. Names, addresses, other national IDs and arbitrary passwords are not fully
detected. `.security-reports/findings.json` stores only redacted rule/path/line/
scope/commit and scanner metadata, never values, source, identities or messages.
Exit codes: 0 clear, 1 findings, 2 failure. Failure leaves the previous report;
do not treat it as fresh. Keep executables/reports ignored. Regression tests:

```sh
python3 -m unittest discover -s scripts -p 'test_scan_sensitive.py'
```

## Native candidate builds

The manually dispatched [Build release candidate](../.github/workflows/native-validation.yml)
workflow validates Ubuntu 22.04 x86-64, macOS 15 ARM64 and Windows Server 2022
x86-64. Per platform, three parallel 120-minute jobs run debug
(default/all/minimal SQLite, formatting, Python and Clippy), dist-default
(default/minimal SQLite) and dist-all-features checks. Packaging waits for all three.

Packaging verifies phase/revision/compiler/target/epoch and logged results, then
checks dependencies, archives, extracted smoke, checksums and identical-input
repacks. Assembly requires all platforms. Platform/target/phase/lock/manifests/
toolchain/config/revision caches never skip checks. Failed checks may save caches;
canceled/timed-out jobs do not. Evidence is an artifact, not a cache;
`validation.json` records timings.

Local full validation is sequential:

```sh
python3 scripts/validate_native.py --target TARGET --output dist/native-validation/local
```

Split runs use `--phase debug`, `dist-default`, `dist-all-features`, then
`--phase package --inputs DIRECTORY` with those three artifacts. Use fresh output
directories to retain receipts. See [native validation](native-extension-validation.md)
and [release requirements](../AGENTS.md#native-platforms-and-releases).

## Python tooling tests

Run without building Rust or accessing GitHub:

```sh
python3 -m unittest discover -s scripts -p 'test_*.py'
```

Fixtures cover LF/CRLF, rollback and `core.autocrlf=true`. Build inputs remain LF;
byte-exact fixtures/notices retain original bytes. Platform evidence stays separate.

## Formatter and diagnostic tooling

`scripta fmt [--check] <file>` and `scripta fmt <file> --check` share
`scr_cli::formatter::format(source)`. It preserves tokens/literals/comments and
BOM/shebang, normalizes external whitespace to four-space indentation/LF/final
newline, re-lexes for token identity, then atomically replaces the canonical file
while preserving permissions and an addressing symlink. Multiline interior bytes
remain exact. Malformed input never writes; `--check` differences give E0502/exit 1.
Git attributes retain source LF and byte-exact snapshot exceptions.

`check` validates syntax, declarations, signature ordering and definite known
interface/types without evaluating defaults or loading modules. Duplicate functions
in one lexical body and repeated parameters fail; separate blocks can reuse names.
Imported identities, unresolved ancestry and dynamic paths remain runtime decisions.
See [interfaces](objects.md#interfaces-and-composition).

| Diagnostic code | Category |
| --- | --- |
| E0001 | CLI usage (exit 2) |
| E0002 | Host file/stream setup I/O (exit 1) |
| E0101 | Lexical/tag/unsupported operator errors |
| E0201 | Syntax and invalid control flow |
| E0202 | Reserved; `==`/`!=` are strict equality aliases |
| E0204 | Parser nesting/expression complexity limit |
| E0301 | Duplicate function declaration in one body |
| E0302 | Duplicate parameter |
| E0310 | Statically known type mismatch |
| E0311 | Statically known interface contract mismatch |
| E0401 | Runtime/native failure with trace |
| E0501 | Formatter token-verification failure; no write |
| E0502 | Source needs formatting in check mode |
| E0601 | Package/manifest/resolution/installation failure |

Success is 0; language/formatter/runtime failures exit 1; explicit `exit(code)`
remains; cooperative interruption is 130. Codes are stable categories, prose is
not a machine API. Excerpts use Unicode scalar columns, one-space tabs, LF/CRLF/CR
lines and EOF carets. Included syntax errors retain lexical/syntax codes and hints.
Parser limits are 64 nesting levels/256 expression nodes (E0204), independent of
runtime call/include limits; split large expressions into intermediate values.

Snapshots in `crates/scr-cli/tests/snapshots/formatter` test execution equivalence,
idempotence and no-write failures. Proptest covers Unicode/token noise/generated
formatting; replay its printed seeds/regressions. Deep nesting/operator-chain
cases improve robustness without proving every input safe.

## Coverage-guided fuzzing

The separate [fuzz package](../fuzz/README.md) supplies `lexer_parser` for lexing,
recovering/expression parsing and truncated-token span invariants. It executes no
scripts/capabilities and is absent from normal/release dependencies. Follow its
README for nightly/C++ setup, bounded runs, seed replay and artifact reproduction.
Reviewed inputs live in `fuzz/seeds/`; generated corpus/artifacts/coverage/builds
stay ignored. Use native targets/deployment settings; results are platform-specific.

## Benchmarks and runtime safety

Use the [benchmark guide](../benchmarks/README.md), [comparison methodology](../benchmarks/comparison/README.md)
and [performance table](performance.md). Test before timing; avoid concurrent
builds/tests; freeze matched optimized binaries; alternate paired runs; check full
outputs; retain raw evidence outside public assets. Report variability, not an
overhead guarantee or CI threshold. Test-only hooks need no production timing.

Measure affected paths: runtime setup/execute/drop (`execution_state_bench`),
healthy/resource-using HTTP, Temp/session/rotation, stream/file/copy/TCP work,
native lifecycle and package operations. Keep failure/replacement paths separate.

`cargo bench -p scr-stdlib --bench collections --locked --offline --target TARGET`
emits checked CSV observations: setup is outside timers; copies, calls, execution
and cleanup are inside. See [callback comparisons](../benchmarks/callbacks/README.md)
and the [before/after driver](../benchmarks/callbacks/owned_arguments.py); include
startup, stable ties, typed keys and source hashes (`--source`). Resource policies:
[standard library](standard-library.md#distribution-and-resource-behavior);
[ownership](architecture.md#runtime-ownership).

## Release package outputs

Exactly three SQLite-enabled platform archives and `SHA256SUMS` are public.
Archives contain the interpreter, compatible command, required runtime dependencies
and legal notices; docs/examples/playground/evidence stay out. Notices preserve
upstream bytes, flatten immediate `LICENSES`/`licenses` entries with `LICENSES-`,
and fail on missing text without reviewed supplements. `.package.json`, smoke
probes and logs stay local/internal; smoke runs in temporary extracted directories.

`scripts/publish_release.py` stages assets separately from sibling
`<output>-validation` records. No evidence ZIP is published. Saved builds are
revalidated; manual promotion needs `--validation PATH` for the source candidate.
Missing/expired evidence requires a new native build; checksums cannot replace it.
Commit/publish only when authorized.

## Mail and global configuration checks

Optional `scripta.ini` is independent of project/package manifests. Inspect sanitized
settings with `scripta config` or `--config=/absolute/path/scripta.ini config`;
see [configuration](configuration.md). Never put credentials in fixtures/diagnostics.
Tests use fake Python sendmail and disposable loopback SMTP/TLS with independent
MIME parsing, never real email:

```sh
cargo test -p scr-stdlib --lib mail --locked --target TARGET
cargo test -p scr-stdlib --test mail_smtp --test configuration --locked --target TARGET
cargo test -p scr-cli --test global_config --locked --target TARGET
cargo test -p scr-cli --test web_server mail_snapshot --locked --target TARGET
```

Keep name filters separate from integration targets: `mail` may select zero tests
in `configuration`/`mail_smtp`. Dependency changes need full checks and Rust 1.89;
upstream metadata alone may miss newer syntax. Preserve cancellable DNS, verified
TLS, encoding limits and uncertain-submission/no-retry behavior. The example is
preview-only without `--send`; submission tests need fake relays/programs and
explicit disposable INIs. Acceptance is not durable queue/inbox-delivery evidence.

## Native SDK and resource checks

The [experimental ABI](native-extensions.md) separates safe manifests/settings in
`scr-extension-host` from trusted loading/FFI in `scr-extension-ffi`, the sole
scoped unsafe exception. Focused registration/worker checks:

```sh
cargo test -p scr-extension-ffi -p scr-extension-host --locked --target TARGET
cargo test -p scr-cli --test native_extensions --test global_config --test package_extensions --locked --target TARGET
cargo test -p scr-cli --test web_server native_extensions --locked --target TARGET
```

ABI-2/SDK resource checks also select all native worker cases:

```sh
cargo test -p scr-extension-ffi -p scr-extension-host --locked --target TARGET
cargo test -p scr-cli --test native_extensions --test global_config --test package_extensions --locked --target TARGET
cargo test -p scr-cli --test web_server native_ --locked --target TARGET
```

Use [native validation](native-extension-validation.md) for platform procedures.
SDK fixtures build separate Cargo cdylibs; raw ABI fixtures use rustc. Cover aliases,
origin/closed state, exact/plus-one payload/count/metadata, failed assignment,
panic rollback, native-loop cancellation, fatal limits and destructor/teardown
failure. Register matching signatures/constants everywhere. Run greeting/digest
examples through fmt/check/run with explicit disposable INIs. Rebuild ABI-1
prototypes without rewriting historical receipts; releases still need native
library/notices checks.

## Experimental core fibers

See [experimental fibers](experimental-fibers.md). Start with native
`cargo test -p scr-runtime --features experimental-fibers --locked --target TARGET`,
then full checks for runtime/feature/dependency/API changes. Keep the coroutine
dependency disabled by default. CLI trials need the `scr-cli` feature and
`cargo test -p scr-cli --features experimental-fibers --test fibers --locked --target TARGET`.

Validate examples with ordinary `fmt --check`, then fiber-aware
`check --experimental-fibers`/`run --experimental-fibers`. Benchmark-only edits
need affected tests/lints; production scheduler/I/O is separate. Preserve failed
receipts and accepted deviations. Freeze ordinary release workers before building
experimental ones; profile RSS separately from timing. See [suspension](../benchmarks/fibers/suspension.md)
and [CLI timing](../benchmarks/fibers/cli/README.md).
