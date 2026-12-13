# Architecture

Scripta is a synchronous AST interpreter written in safe Rust:
**source → tokens → AST → evaluation**. Parsing completes before execution.
The non-executing checker combines native signatures and local declarations for
definite type/interface errors; imported identities and unresolved ancestry remain
runtime decisions. Checking never loads modules.

## Crate boundaries

| Crate | Responsibility |
| --- | --- |
| `scr-diagnostics` | Source spans and diagnostics |
| `scr-ast` | Syntax structures |
| `scr-lexer` | Tokenization |
| `scr-parser` | Parsing, syntax checks and recovery |
| `scr-runtime` | Evaluation, values, scopes, objects and native interfaces |
| `scr-stdlib` | Automation APIs and host policies |
| `scr-db` | Shared database API and runtime-owned handles |
| `scr-ext-sqlite` | SQLite backend |
| `scr-ext-mysql` | MySQL backend |
| `scr-ext-postgres` | PostgreSQL backend |
| `scr-ext-curl` | Optional blocking and concurrent libcurl transfers |
| `scr-extension-host` | Native manifests, typed settings and host composition |
| `scr-extension-ffi` | Trusted library loading and the scoped unsafe ABI boundary |
| `scr-web` | HTTP supervisor and interpreter workers |
| `scr-cli` | Commands, formatting, packages and worker entry points |
| `scr-release` | Distribution packaging and verification |

The runtime depends on syntax crates; stdlib/database backends register through
the public [native interface](writing-extensions.md). `scripta` and legacy `scr`
share one CLI entry point. Host filesystem, network and database backends stay
outside `scr-runtime`.

## Runtime ownership

A runtime owns scopes, identity, script storage and inline `ExecutionState`
bookkeeping: frames, scratch operands/arguments, lexical/readonly access,
instruction progress and source/module traversal. Ordinary evaluation exclusively
borrows it. The environment arena's `ScopeCursor` tracks the current lexical
position and caller/receiver roots.

Functions retain lexical scopes and runtime identity. Collections have value
semantics with shared storage and independent snapshots on mutation; objects and
callables have identity. Tracing reclaims unreachable captured scopes and script
object cycles. Active calls, module caches and host-retained values remain roots;
opaque native cycles need host cleanup.

Native scalar/byte constants occupy a separate immutable runtime registry without
collector roots. Lexical scalar constants occupy scope stores, commit only after
successful restricted evaluation, and survive through captured/module roots.
Bare names resolve constants/functions; `$` names resolve variables. Native
constant/function names cannot collide; the checker reads types without extension
execution. Scope recycling clears lexical constants.

## Execution hot paths and limits

Host invocation shares a crate-private path for frames, dispatch, output finishing
and collection. Public `Runtime::invoke` retains per-invocation `ExecutionOutput`;
internal callers may supply another `ScriptOutput`. Successful finalization checks
cancellation/sticky writer failure before collection. Borrowed `ScriptOutput::check()`
queries health without output/flushing or a new budget. Its default succeeds;
`ExecutionOutput` reports cancellation/sticky failure, with cancellation first.

Specialized plans retain ordinary validation and fall back to AST evaluation when
unsupported. Semantics shared with [language-spec.md](language-spec.md) include:

- Dynamic members have a separate AST form; receiver/name evaluate once. Assignment
  places retain names so RHS callbacks cannot redirect a pending write.
- Weak nominal class identity controls private access. Calls restore lexical access;
  natives, includes and defaults do not inherit caller privileges. Fields check
  their declaring owner before reads/writes.
- Boxed construction metadata bounds ordinary expression size. Named arguments map
  fixed positions before source-order evaluation; normal binding supplies defaults.
  Braced initializers validate shape/access, skip supplied defaults and grant no
  constructor rights.
- Readonly initialization uses a weak receiver identity scoped to `new`'s constructor.
  Nested calls restore rights; ordinary calls/includes/defaults clear them. Storage
  presence marks successful initialization. Callable metadata carries no rights.
- Private/readonly classes use ordinary methods; public mutable classes may use
  scalar plans. Weak metadata adds no class cycles or collector roots.
- Switch retains one subject, uses strict equality and an implicit block for the
  first matching arm; it consumes break and propagates continue. All arms are
  checked/formatted, with AST fallback where needed.

## Native resource ownership

Cleanup callbacks run in reverse order after normal completion, cancellation and
fatal limits, and retry at
runtime teardown without script evaluation. Lazily allocated
`Runtime::execution_cleanup_status()` observers outlive runtime drop without
retaining resources; failure history stays sticky despite successful retries.
Native destructor failures remain recorded until registered cleanup observes them.

Configured ABI-2 resources use runtime-owned `ExtensionResource` wrappers and weak
registries. Aliases share closed state; pending invocation handles roll back if
unreturned. Identity, closed state, payload and live-wrapper ceilings precede native
access. Fallible pending-vector reservation happens before accepting caller state;
rejected state remains caller-owned. SDK callbacks provide panic boundaries and
scoped borrows inside the FFI crate.

The last host `session::Session` guard ends session authority independently of saved
callables. Session/Web/cookie and file/CSV constructors/readers enforce their
originating runtime; capability-free line/CSV close and explicitly host-owned
stream/database lifetimes remain supported. Input registries prune closed aliases.
Binary/socket operations recheck cancellation after progress and close state when
an undelivered result is rejected; external effects are not rolled back.

## Extensions and packages

The [experimental native ABI](native-extensions.md) separates safe manifest/settings
validation from trusted loading/foreign calls: `scr-extension-ffi` is the sole
scoped unsafe-code exception. Optional schema-2 `scripta.ini` explicitly enables
libraries. Checking/inspection use manifest signatures without loading; execution
matches loaded descriptors and registers independent per-runtime state.

One CLI registrar supplies execution, checking, embedding, tests and web workers.
Supervisors capture resolved metadata, library hashes and immutable settings;
workers verify before loading once per process. Web startup probes registration
before Ready; each request gets a fresh runtime. Recycling/watch generations reuse
snapshots; native binary/config changes need restart. Package preflight uses the
same compiled/configured discovery catalog.

SQLite is default; MySQL/PostgreSQL and [cURL](curl.md) are optional. cURL's bounded
multi driver serves blocking/concurrent transfers with runtime-local state and
no script callbacks. Redirect validation, retained-buffer accounting and cleanup
stay outside the runtime/std HTTP backend. Batch wrappers preserve input order and
reuse stdlib response/retry/filesystem policy; downloads publish after checks,
not as a filesystem transaction. Custom hosts pass matching policies to registrars.
The shared filesystem policy supports denied directory roots for host-private
storage, overriding allowed roots across standard-library I/O and module loading.
These checks assume trusted directory trees; native extensions retain host access.
Discovery itself is metadata-only; see [database connectors](database-connectors.md).

[Packages](packages.md) validate native requirements at install and execution,
without installing drivers. Host-independent locks and module policies compose
filesystem/package/watch restrictions. Mutation holds a persistent OS lease and
recovers a bounded private journal of fixed paths and hashed metadata before
manifest edits: rollback before the
commit marker, retain the new installation afterward. Finished transactions detach
before cleanup, retaining ownership evidence and refusing unknown nonempty state.
Shared validation leases explicitly unlock on drop, including with inherited file
descriptors; reads reject pending recovery without fetching/repair. Legacy sentinels
need owner verification. Leases do not pin an application's lifetime or make copied
graphs power-loss durable; [package operations](packages.md#install-and-update)
define the limits and recovery procedure.

CLI Git work lazily uses a separate temporary-root owner and persistent group/job
executor. Pipe disconnect triggers signalling before reaping, then identity-checked
cleanup; normal completion requires acknowledgement. Frames/output are bounded;
replaced roots are preserved. Embedding remains direct, with no guessed worker
support in arbitrary executables. Unix helpers use a private per-user registry in
the configured temporary parent. CLI and executor acquire independent worker leases;
startup reclaims abandoned Ready/confirmed-cleanup generations. Unconfirmed Git
writers, changed identities and incomplete preparation remain for diagnosis.

`filesystem::temporary_recovery` separates owner and worker leases, writer exposure
and confirmed shutdown. Unix managed directories persist device/inode identities
plus a private witness hard-linked to an internal marker; inode identity alone
cannot authorize deletion. Explicit managed cleanup preserves replacements and keeps
the marker until ordinary contents are gone. A final marker-unlink/rmdir interruption
retains the ambiguous empty directory. Detached controls support retirement replay.
Script Temp allocation remains separate; embedders supply trusted storage and
supervision for untracked children. This is not an arbitrary temporary-directory scan.
Immediate handoff can combine identity and writer exposure in one publication;
unchanged cleanup retries and empty retirement passes avoid persistence writes.

## Web request hosting

`scripta serve` combines an asynchronous supervisor and bounded worker pool.
Workers cache parsed entry scripts and create fresh request runtimes; the supervisor
owns admission, deadlines, workers and request files. Cleanup failure at startup or
request teardown retires the worker before response completion/reuse; the supervisor
reaps and replaces it. Unmoved uploads are removed at request completion; saved
uploads remain application-owned. Forced host death may leave temporary files;
there is no durable upload-recovery mode or startup sweep. See [hosting](web-servers.md).

Supervised Temp allocation records filesystem identity before replying and retains
job ownership until a dead worker is stopped. Failed cleanup keeps bounded
reservations for retry. Script capability/root checks remain in stdlib; upload
staging is separate. Embedders keep `scr_web::run_worker` or opt into
`run_worker_with_temporary_allocator` plus
`scr_stdlib::register_with_temporary_allocator`. No runtime filesystem backend or
arbitrary recovery scan is introduced.

Session writes use same-directory staging, bounded cancellation checks and stable
lock files separate from replaced data. Publication has no trailing cancellation
check implying rollback. Rotation reserves a lock without data, then publishes a
versioned journal containing both IDs and the replacement. This is the commit
decision: later failures close the guard/release leases, and store admission
recovers before granting leases. Replay validates policy/data, preserves an already
published replacement (including later revocation), and revokes the old ID.
Contended records release the store lock before cancellable retry to avoid deadlock.
Rotation syncs Unix directories; Windows covers process interruption without that
sync. Ordinary records have no general power-loss promise. Shared stores require
journal-aware processes; see [sessions](standard-library.md#sessions).

## Machine settings and mail submission

Optional `scripta.ini` uses the shared strict visitor for schema 1/2 and typed,
immutable settings, independently of project manifests. Mail settings grant no
permissions; schema-2 load entries authorize native code. Embedders supply explicit
host settings; stdlib receives `StdlibOptions.mail`, with no config/MIME/submission
backend in the runtime. Test requests serialize settings; web workers validate a
private snapshot before Ready and never rediscover INI/CA paths. Updates need restart.

Mail encoding uses a bounded cancellation-aware Write sink. SMTP stages distinguish
known rejection from uncertain submission; cancellable DNS/TCP/verified Rustls run
in one current-thread Tokio invocation, without pools or detached submission.
Nested Tokio callers are rejected. Unix sendmail uses existing group/job, capture,
deadline and joined-monitor lifecycle. No shell, message-controlled headers,
durable queue or automatic retry is added. See [configuration](configuration.md)
and [Mail::send](standard-library.md#mail-submission).

## Calendar and MySQL TLS backends

`time` supplies calendar/RFC parsing; Jiff supplies bundled zones/discovery. A bounded
strftime adapter preserves directives and wider UTC ranges with frozen fixtures,
preflight budgets and cancellation. MySQL uses native-tls (system TLS on macOS/
Windows, OpenSSL on Linux), verified certificates/hostnames, TLS 1.2 minimum and
bounded private CA snapshots. SMTP/PostgreSQL/HTTP retain Rustls. Validation remains
native-platform-specific.

## Experimental fibers

The opt-in [fiber API](experimental-fibers.md) serializes world ownership: only the
running runtime owns script data/services; parked cursors remain collector roots.
Separate runtimes and 2 MiB coroutine stacks retain child evaluation state, with
no arena references/RefCell guards across suspension. Proven non-suspending calls
may run inline with caller-state isolation. Empty carrier/prepared runtimes receive
context, capabilities, identity, limits and streams only on world attachment;
preparation avoids repeated environment/cwd snapshots. Ordinary construction
captures host context once; supplied options initialize fields directly.

Execution and teardown are inseparable: validate parent ownership/generations,
unwind children before native cleanup, then remove bindings. Children inherit
entry ancestry for include-cycle checks; active module initialization cannot
control/suspend fibers. Lifecycle is parent-driven, with no scheduler/timers or
production I/O adapter; the CLI needs both build feature and explicit opt-in.

Pinned corosensei 0.3.4 (MIT/Apache-2.0, upstream MSRV 1.59) provides safe stack
switching/unwinding over platform unsafe internals; Scripta runtime code still
forbids unsafe. The dependency is absent by default. Native Linux/Windows and the
macOS 15 baseline remain pending; local experiments do not establish release support.
