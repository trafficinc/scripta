# Architecture

Scripta is a synchronous AST interpreter written in safe Rust:
**source → tokens → AST → evaluation**. Parsing finishes before execution.

The non-executing checker uses registered native signatures and local declarations
to diagnose definite type and interface-contract errors. Contract shape diagnostics
are shared with runtime conformance checks; imported type identities and unresolved
ancestry remain runtime decisions. Checking does not load or execute modules.
Local interface method signatures also inform call arguments, bound method
references and annotated return types without selecting a concrete implementation.

Dynamic member expressions have a separate AST variant, leaving literal member
plans intact. They evaluate their receiver and string name once and share normal
object resolution, bound call dispatch and field validation. Assignment places
borrow literal names or own computed names so RHS callbacks cannot redirect a
pending write. The formatter distinguishes expression member braces from blocks.

Private-field access carries a weak nominal class identity on method declarations
and lexically created functions. Calls switch and restore this access context;
native calls, required files and field defaults do not inherit caller privileges. Field reads and
writes check the field's declaring owner before exposing or replacing values.
Readonly initialization additionally uses a weak receiver identity scoped only
to the constructor call issued by `new`. Ordinary calls, includes and field/parameter defaults
clear it; returning from a nested call restores it. Field storage presence tracks
successful initialization, so rejected writes need no separate mutable flag.
Readonly constructors carry their nominal declaring class identity even when
all their fields are public. No initialization rights escape in callable metadata.
Classes with private or readonly fields use ordinary method evaluation rather than
scalar method plans; classes with only public mutable fields retain those plans. Weak access metadata
creates no declaration/class ownership cycles or new collector roots.

Switch statements retain one evaluated subject, compare labels with ordinary
strict value equality, and run only the first selected arm in an implicit block
scope. They consume break signals and propagate continue to enclosing loops.
Existing execution plans fall back to AST interpretation for unsupported switch
statements; syntax checking, validation and formatting traverse every arm.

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

The runtime depends on syntax crates; standard-library and database backends
register through its public [native interface](writing-extensions.md).
The `scripta` and legacy `scr` commands share one CLI entry point.

## Runtime ownership

Each runtime owns its scopes and execution state. Functions retain lexical scopes
and runtime identity. Collections have value semantics; objects and callables have
identity. Shared collection storage and immutable map-key text preserve independent
snapshots on mutation.

Immutable host constants live in a separate runtime-owned registry. Existing bare
identifier expressions resolve constants or function references, while `$` names
retain lexical variable lookup. Constants accept only scalars and bytes, introduce
no collector roots, and remain visible across isolated module boundaries. Native
and script function names cannot collide with registered constants. The checker
reads their types without executing extensions; the parser and formatter retain
ordinary identifier syntax.


Scalar constants have a separate immutable store in each lexical scope and share
bare-name resolution with functions. Declarations evaluate restricted scalar
expressions in execution order and commit only on success. Scope recycling clears
constant stores; captured scopes and isolated module roots retain them for readers.

Tracing reclaims unreachable captured scopes and script-object cycles. Active
calls, cached modules and host-retained values remain roots. Opaque native
ownership cycles require host cleanup. See the [language specification](language-spec.md)
and [performance methodology](../benchmarks/README.md).

## Extensions and packages

The experimental [native extension host](native-extensions.md) separates safe
manifest/settings validation (`scr-extension-host`) from shared-library loading
and foreign calls (`scr-extension-ffi`, the sole unsafe-code exception). Optional
scripta.ini schema version 2 explicitly enables trusted installations. CLI checking
and inspection register manifest signatures without opening libraries. Execution
compares loaded descriptors against the manifest, then registers through the public
runtime API with independent per-runtime state. Package preflight uses the same
combined compiled/configured discovery catalog.

Test and web supervisors capture resolved metadata, immutable typed settings and
library hashes. Workers validate snapshots and artifacts before loading once per
interpreter process. Web startup probes registration before Ready; each request
gets a fresh runtime instance. Worker recycling and source-watch generations reuse
the supervisor snapshot. Native dependencies and binaries require restart to update.

One CLI registrar supplies extensions to execution, checking, embedding, test and
web workers. SQLite is enabled by default; MySQL and PostgreSQL are optional.
The optional `curl` feature registers [cURL easy and multi APIs](curl.md), including
bare option constants. A single bounded multi driver also implements blocking
execution. Transfer state remains runtime-local; native callbacks collect bounded
bytes without executing script code. Explicit redirect validation, shared retained
buffer accounting and execution cleanup live in `scr-ext-curl`, outside the runtime
and existing standard-library HTTP backend. The default CLI graph excludes cURL.

Its feature-gated `Http::batch` and `Http::downloadBatch` wrappers schedule directly
on the same driver, release completed handle permits and keep results in input
order. Standard-library HTTP helpers supply HttpResponse construction, retry rules
and policy-aware download publication. Buffered downloads are published after
transfer/result-budget checks; a batch is not a filesystem transaction. Custom
embedding hosts explicitly pass matching HTTP/filesystem policy to both registrars.
Discovery reads registered version/capability metadata without I/O. See
[database connectors](database-connectors.md).

[Packages](packages.md) validate native requirements during installation and
execution; they do not install native drivers. Lockfiles remain host-independent.
Module policies compose filesystem, package and development-watch restrictions.

## Web request hosting

`scripta serve` uses an asynchronous supervisor and a bounded worker pool.
Workers cache parsed entry scripts and create a fresh runtime per request.
The supervisor manages admission, deadlines, workers and request files; web APIs
register through the standard library. See [web hosting](web-servers.md).

## Machine settings and mail submission

CLI startup selects at most one optional scripta.ini, parses it with the shared
strict INI visitor, validates schema versions 1/2 and namespaced settings, and captures
typed immutable MailConfig values. This is independent of project scripta.toml and
extension requirements. Mail settings grant no permissions; explicit schema-2 load entries separately
authorize native code. Native
registration receives StdlibOptions.mail; scr-runtime has no config, MIME, process
submission or SMTP backend. Embedders opt in with explicit host settings.

Test requests serialize the parent's MailConfig in the private bounded request.
Web supervisors write a private temporary snapshot before spawning each worker and
retain it until startup completes. The child validates and captures it before Ready;
request reuse, watch generations and worker recycling reuse the supervisor's settings.
Workers never rediscover INI or CA paths. Changing global settings requires restart.
Existing worker permission bans are unchanged, including process execution.

Mail uses mail-builder's Write interface through a bounded cancellation-aware sink.
mail-send supplies SMTP command/reply parsing and transparency; separate MAIL/RCPT,
DATA readiness and final acknowledgement stages track known rejection versus
uncertain outcomes. A current-thread Tokio invocation owns cancellable DNS, TCP and
verified Rustls operations; it retains no pool or detached submission task. Hickory
avoids an uninterruptible OS getaddrinfo submission worker. Nested Tokio callers are
rejected explicitly. Unix sendmail shares the existing process-group/job, capture,
deadline, cancellation and joined-monitor lifecycle. No shell, credentials, raw
message-controlled headers, durable queue or automatic retry is introduced.
See [configuration](configuration.md) and [Mail::send](standard-library.md#mail-submission).

## Native resource ownership

Configured libraries use experimental ABI version 2. The FFI crate wraps opaque
native state in runtime-owned ExtensionResource objects and keeps only weak registry
references. Script aliases share closed state. Per-invocation pending ownership
rolls back unreturned handles on failure; execution cleanup and RAII close all
remaining handles without script evaluation. Runtime/extension identity, closed
state, payload and live-wrapper ceilings are checked before native access. The
Rust SDK remains inside the FFI crate and supplies typed callbacks, descriptor
storage, panic boundaries and scoped resource borrows. The safe host crate adds
resource signatures to manifest inspection without opening libraries.
