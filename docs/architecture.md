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
| `scr-permissions` | Pure capability descriptors, bounded policies, immutable host ceilings and shared execution authority |
| `scr-runtime` | Evaluation, values, scopes, objects and native interfaces |
| `scr-stdlib` | Automation APIs and host policies |
| `scr-db` | Shared database API and runtime-owned handles |
| `scr-ext-sqlite` | SQLite backend |
| `scr-ext-mysql` | MySQL backend |
| `scr-ext-postgres` | PostgreSQL backend |
| `scr-ext-curl` | Optional blocking and concurrent libcurl transfers |
| `scr-web` | HTTP supervisor and interpreter workers |
| `scr-cli` | Commands, formatting, packages and worker entry points |
| `scr-release` | Distribution packaging and verification |

The runtime depends on syntax crates and `scr-permissions`; standard-library and database backends
register through its public [native interface](writing-extensions.md).
The `scripta` and legacy `scr` commands share one CLI entry point.

## Permission foundation

`scr-permissions` has no interpreter, stdlib, CLI or third-party dependencies. Its
restricted default has no grants. Policies bound rule counts, per-resource bytes
and total bytes including rule slots. Exact files, directory trees, normalized
ASCII endpoints/selected peers, environment names, executable identity tokens and
trusted DB names are pure descriptors. OS resolution, IDNA, I/O, TOML, terminals,
credential registries and worker transport stay in host/native adapters.

PermissionManager construction validates startup rules against the lower of the
policy and immutable host ceiling budgets. It combines these immutable policies
with bounded execution grants/revocations behind shared Arc/RwLock state. Denies win; a host grant
cannot remove a startup deny, ceiling or later revocation. A generation invalidates
decisions, and poisoned/exhausted state fails closed. Unrestricted execution can be
reduced without losing the authority for unrelated resources. Manager clones share
one execution; fork creates an independent snapshot for another execution. Future
workers must use the correct ownership/control propagation for their execution.

Runtime PermissionConfig wraps that manager and private narrow legacy host switches.
Its default explicitly retains permissive legacy automation for migration, with
shell opt-in. The old mutable allowed field is removed. Legacy category checks fail
closed for scoped grants until callers supply actual resources; the new resource
bridge retains PermissionError and native spans/traces. This foundation alone does
not establish secure restricted execution or bind decisions to OS handles. No
permission checks are added to pure interpreter loops.

The CLI parses permission options only in the interpreter prefix and compiles
explicitly selected TOML plus CLI rules before evaluation. Discovered package
manifests validate the same strict schema without supplying authority. Selected
policies use one bounded opened-file read for authority, with UTF-8 validation;
ordinary package integrity checks may parse metadata separately. This is not a
claim of protection from adversarial ancestor replacement or same-inode edits.
The CLI reuses its existing URL dependency for IDNA normalization without DNS.

Test workers receive an immutable compiled policy in their bounded request packet.
Web supervisors send a bounded opaque startup frame after the source snapshot;
`run_worker_with_startup` validates/installs it before initialization. The original
`run_worker` embedding wrapper accepts empty startup metadata only. CLI workers
require a valid versioned packet; malformed or missing metadata never selects
legacy defaults. Worker host process/listener bans apply after startup selection,
including `-A`. Each test/request forks independent execution state; live control
and cross-process revocation propagation remain future work.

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


## Native scoped file ownership

Runtime-owned `FileAuthority` prepares bounded directory anchors for path grants
and ceilings; PermissionConfig clones/forks share those handles. The pure
scr-permissions crate remains free of OS dependencies. The runtime reuses locked
rustix 1.1.6's safe Unix open/openat interfaces for includes and native adapters,
retaining unsafe_code=forbid; no filesystem standard-library backend moves into
the interpreter. `AuthorizedFile` binds a namespace resource to the opened regular
file and rechecks authority for each chunk/metadata access. Narrowing does not
reopen a pathname. `FilesystemPolicy` composes its independent host checks with
`CheckedFile`, used by stdlib regular-file/CSV/line/log consumers. Buffered readers
must check before returning already buffered data. Errors carried through I/O
preserve native cancellation and PermissionError kinds.

Startup DTO version 2 carries bounded directory identities alongside policy rules.
Workers validate the opened directories against supervisor identities before
initialization, while additional trusted host-ceiling anchors remain permitted.
The supervisor retains the original handles in its Prepared/Config.worker_authority
state, preventing inode reuse while workers/replacements install their policies.
Missing/malformed versions fail closed. No raw handles or user credentials enter
script values or request data. Exact-file scopes anchor the parent namespace;
existing hard links/content replacement do not imply physical-file provenance.

Unported traversal/publication APIs retain category gates; scoped access is
explicitly unavailable there. Unix no-follow resolution rejects parent traversal
and symlink aliases. Native case-deny handling conservatively covers ASCII aliases
and refuses unproved Unicode comparisons. Windows scoped I/O remains fail closed.
See the [adapter matrix](development.md#scoped-filesystem-and-environment-adapters).


Outbound native adapters retain endpoint/peer leases over the execution manager.
ureq wraps resolution/transport/body access, cURL pins each native connection and
redirect, and PostgreSQL receives approved sockets rather than resolving in its
worker. The runtime owns only bounded `DatabaseBinding` host input and policy;
`scr-db` owns name-bound sessions, while backend crates own connection/statement
I/O and thread checkpoints. CLI startup transports immutable registries with the
compiled policy in its bounded private frame. Child processes inherit filtered
environments and retain owned cleanup after reductions. Unsupported native
identity/VFS/resolver surfaces fail closed for partial grants; see the
[adapter matrix](development.md#network-process-and-database-adapters).


Permission prompting is a runtime host interface, independent of the pure policy
crate. Only absent authority reaches a configured PermissionPrompt; denied and
already allowed checks do not. Per-execution gates serialize/debounce requests,
while generation-conditional grants reject stale approvals. Native allowed paths
avoid prompt allocations. The CLI foreground owns its terminal service; worker
startup explicitly clears services rather than serializing them. Script-facing
inspection uses pure rule containment/intersection (including wildcard ports and
possible name/IP overlaps), never DNS/filesystem resolution. The standard library
registers the five script functions through the public native interface. Unix
host-approved file scopes add pinned anchors while preserving earlier identities;
forks share handle identities but not host authorization services.



Optional audit lives above the pure manager. PermissionConfig carries a trusted
PermissionAudit sink shared by native jobs, with an allocation-free absent-sink
branch at native admission. Pure inspection/filtering does not invoke the sink.
Runtime events omit resource text and whitelist operation labels; the CLI revalidates
worker event labels, serializes bounded records and owns all output. Authenticated
execution control version 2 adds sequenced Audit/AuditAck frames; acknowledgements
follow parent write/flush, while reductions still propagate. Control actors have
no audit service, preventing recursive audit/reduction messages. Per-command output
budgets and failure state are shared across independent worker executions without
sharing their grants. Audit changes no default authority and cannot compile grants.
