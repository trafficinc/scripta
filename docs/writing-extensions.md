# Writing built-in extensions

Extensions are Rust crates compiled into `scripta` or an embedding host. Register
functions and constants through `scr-runtime`; no interpreter changes or dynamic
loader are needed. Scripts call registered functions directly, without `require`.

This example adds an optional `Greeting::hello` extension. Its crate and feature
are tutorial additions, not shipped APIs. Run commands from the workspace root
with the pinned toolchain.

## Create a crate

Create `crates/scr-ext-greeting/Cargo.toml`:

```toml
[package]
name = "scr-ext-greeting"
version.workspace = true
edition.workspace = true
rust-version.workspace = true
license.workspace = true

[dependencies]
scr-runtime.workspace = true

[lints]
workspace = true
```

The workspace includes `crates/*`. Keep dependencies pointing from the extension
to the runtime, never the reverse. Add backend dependencies to the extension's
manifest. External crates need explicit package metadata and a compatible runtime
dependency instead of workspace inheritance. Preserve the workspace's minimum
Rust version and `unsafe_code = "forbid"` policy.

## Register functions

In `crates/scr-ext-greeting/src/lib.rs`:

```rust
use scr_runtime::{
    NativeError, NativeFunction, NativeResult, NativeSignature, NativeType, Runtime, Value,
};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");
pub const CAPABILITIES: &[&str] = &["hello"];

pub fn register(runtime: &mut Runtime) -> NativeResult<()> {
    runtime.register(
        "Greeting::hello",
        NativeFunction::new(
            NativeSignature::new(vec![NativeType::String], NativeType::String),
            |_context, args| {
                let [Value::String(name)] = args else {
                    return Err(NativeError::type_error("expected one string"));
                };
                if name.trim().is_empty() || name.len() > 256 {
                    return Err(NativeError::new(
                        "GreetingError",
                        "name must contain text and be at most 256 UTF-8 bytes",
                    ));
                }
                Ok(Value::String(format!("Hello, {name}!")))
            },
        ),
    )
}
```

Signatures validate argument counts/types and return types without implicit
conversions. Callbacks validate contents and bound allocations; this example
limits names before formatting. Use a distinct `Namespace::function` name and
propagate registration errors. Duplicate names raise RegistryError; discard a
partially initialized runtime if registration fails.

`const` is reserved and cannot be a native function name or namespace component.
Native function registration also rejects a name already bound by a top-level
script constant. Script constants use bare names and share name resolution with
functions; a scalar constant shadowing a native function is not callable.

Return `NativeError` for failures, with useful messages that omit credentials.
The runtime supplies script source locations and traces. Custom error names are
catchable without declaring script classes; `Interrupted` is reserved for
cancellation. Avoid panics and unchecked indexing or unwrap on script input.

Save this as `examples/greeting.scripta`:

```scripta
echo Greeting::hello("Scripta") . "\n";
```

Embedding hosts can call `scr_ext_greeting::register(&mut runtime)?` before
executing source. CLI users need the following wiring.

`NativeFunction::string_conversion()` registers the strict scalar converter used
by `str`: null, bool, int, finite float and string inputs produce strings; other
inputs are rejected. Its private identity permits an integer call optimization
without changing native call frames or checks. Register it under a namespace or
alias through the normal registration API. Arbitrary `NativeFunction::new`
callbacks do not acquire this identity from their name or signature.

## Register constants

Register immutable bare symbols through the public runtime API:

```rust
runtime.register_constant("GREETING_PREFIX", Value::String("Hello".into()))?;
runtime.register_constant("GREETING_LIMIT", Value::Int(256))?;
```

Scripts can read `GREETING_LIMIT` as an integer, for example
`$limit = GREETING_LIMIT;`. A callback accepting an integer receives the same strict
type as an integer literal. Symbolic options may use stable strings as their values
instead of exposing platform-dependent native numeric identifiers.

Constants accept null, bool, int, finite float, string and bytes. Names must be
unqualified, case-sensitive ASCII identifiers excluding keywords and reserved word
operators. Duplicate constants, function collisions and invalid values return
`RegistryError`; the runtime's logical per-value byte limit applies at registration
and reads. Registration performs no script evaluation. Propagate registration
errors and discard a partially registered runtime, just as for functions.

Constants are visible in functions, defaults, methods and isolated modules. They
belong to one runtime; register them in the shared host registrar so checking and
worker runtimes receive the same symbols. `$GREETING_LIMIT` is a separate variable.
Named script functions and script `const` declarations cannot shadow registered
constants. Script constant initializers may read registered constants. Qualified
`Namespace::CONSTANT` syntax remains unsupported. Hosts may inspect a registered
constant through `runtime.get_constant("GREETING_LIMIT")`.

The optional [cURL extension](curl.md) uses this mechanism for stable string-valued
`CURLOPT_*` options. It registers through `scr-ext-curl`, enabled in the CLI with
`curl = ["dep:scr-ext-curl"]`, leaving default builds free of libcurl dependencies.

For its batch wrappers, custom hosts call `scr_ext_curl::register_with_batch_config`
and pass `BatchConfig.http` and `.filesystem` matching their `StdlibOptions`.
`scr_stdlib::http::RetryPolicy` exposes `parse`, `validate_method` and `delay_for`
for transport-independent retry rules; delays honor bounded Retry-After values.
`scr_stdlib::http::response_value(context, status, headers, body, binary, duration_ms)`
validates native response metadata and builds the standard HttpResponse object.
Header maps contain string names and lists of ASCII string values.
`scr_stdlib::http::DownloadDestination::prepare` uses a prepared FilesystemPolicy,
does not create files, and exposes a canonical-parent `identity()` for preflight
conflict checks. `publish_bytes` uses checked temporary-file/no-clobber publication.
`payload_bytes()` reports retained path/policy bytes for native queue budgets.
These public Rust helpers register no functions and grant no permissions themselves;
each caller remains responsible for transfer/output bounds and cancellation.

## Enable the CLI feature

Add to the existing sections in `crates/scr-cli/Cargo.toml`, preserving other
features and defaults:

```toml
[dependencies]
scr-ext-greeting = { path = "../scr-ext-greeting", optional = true }

[features]
greeting = ["dep:scr-ext-greeting"]
```

In `crates/scr-cli/src/extensions.rs`, add to `register()` before its final
`scr_db::register(...)` call:

```rust
#[cfg(feature = "greeting")]
scr_ext_greeting::register(runtime)?;
```

Add the corresponding entry to the vector in `compiled()`:

```rust
#[cfg(feature = "greeting")]
ExtensionInfo {
    name: "greeting",
    version: scr_ext_greeting::VERSION,
    capabilities: scr_ext_greeting::CAPABILITIES,
},
```

This shared registrar covers execution, checking, embedding, script-test workers
and web workers. Register here once, rather than in individual callers. Keep
registration free of I/O: checking registers signatures without executing scripts.
Discovery metadata must describe the API actually registered.

## Handle effects, resources and callbacks

- **Permissions:** use `context.permissions.require("filesystem.read")?` or the
  relevant capability before effects. Capabilities are cooperative checks for
  trusted Rust code, not an OS sandbox. Reuse the standard library's
  [filesystem policy](standard-library.md#filesystem-and-paths) for path/root and
  symlink restrictions; direct Rust filesystem calls do not apply it automatically.
  `PermissionConfig::default()` still uses legacy automation; request
  `PermissionConfig::legacy_automation()` explicitly when a host intends that
  migration behavior. `scr_runtime::permissions` exposes the pure policy API;
  `PermissionConfig::from_manager` installs it. Trusted host startup can use
  `with_manager` to retain narrow legacy switches while installing a selected
  policy under its immutable host ceiling; do this before execution. CLI test/web
  workers receive the compiled startup policy, rather than reopening a policy file. The mutable `.allowed` field is
  removed: use checked `allow_legacy`, `deny_legacy`, `clear_legacy` or `deny_all`.
  Unknown legacy names deny rather than creating unchecked custom grants.
  Scoped adapters call `require_resource("filesystem.read", &resource)` after safe
  resolution, then bind the actual operation to that checked identity. A legacy
  `require` alone needs whole-category authority and fails for partial grants.
  Do not claim race-safe filesystem containment, peer pinning or executable
  substitution protection from a descriptor match. Use the existing checked-file and network lease adapters where supported;
  see the [adapter matrix](development.md#network-process-and-database-adapters).
  Database extensions must compose db identity with net/read/write checks and
  capture shared `DatabaseAuthority` for worker checkpoints. Bind names only from
  trusted `ContextOptions.database_bindings`, never script-provided aliases.
  Explicit ContextOptions literals need the new database_bindings field (or
  `..Default::default()`). Driver ConnectRequest literals need database_name:
  use None for raw DSNs and the trusted name for registry dispatch.
  Manager clones share execution revocation; use fork for a distinct
  execution, not for in-flight workers that must observe the parent's reductions.
- **Limits:** bound inputs, collections, buffers and outputs before growing them.
  Respect `context.max_value_bytes`, including value/key slots and payloads.
  Logical value limits are not a process heap cap.
- **Cancellation:** check `context.check_cancelled()?` during iterative work and
  propagate Interrupted unchanged. Blocking backend calls need their own deadlines;
  the interpreter cannot interrupt arbitrary Rust work.
- **Handles:** use `Value::NativeObject(Rc<dyn NativeObject>)` and
  `NativeType::Object("YourType")`. Validate concrete types, runtime ownership
  (`Runtime::native_identity()` / `context.runtime_identity`) and closed state.
  Expose operations as `Module::operation(handle, ...)`; native properties are
  supported, but native handles do not have a general instance-method API.
  Dynamic `->$name` and `->{expression}` access passes the evaluated string through
  the same property hooks and policies; it grants no additional resource access.
  Native callbacks do not inherit the caller's private-field access or readonly
  constructor initialization rights. Script
  callbacks invoked through `InvocationContext` retain their own lexical access,
  including closures created within a declaring class's methods.
- **Cleanup:** use RAII/Drop and idempotent close operations. Script finally may be
  bypassed by cancellation or fatal limits. Avoid ownership cycles and report
  retained logical data through `NativeObject::payload_bytes`. For resources that
  must expire after each execution, use `Runtime::add_execution_cleanup` with an
  idempotent callback that neither panics nor executes script code; see
  [temporary resources](../crates/scr-stdlib/src/temporary.rs).
- **Values and output:** construct collections with `Value::list(values)` and
  `Value::map(entries)`; preserve unique map keys and valid values. Use
  `Value::Bytes` / `NativeType::Bytes` for binary data. Write through
  `context.output` to share script output limits; flush only when the API promises
  it, since flushing can commit an HTTP response.

For script callbacks, use `NativeFunction::reentrant(signature, callback)`.
Its `InvocationContext` provides `invoke`, `invoke_owned`, `checkpoint`,
`require_permission` and `max_value_bytes()`. Propagate InvocationResult errors
unchanged to preserve exceptions, exit, cancellation and fatal limits. Callback
invocations share the execution budget; they do not reset it.

See [runtime context and errors](standard-library.md#runtime-context-and-errors)
for the full native contract, [SQLite](sqlite.md) for stateful handles, and the
[database connector guide](database-connectors.md) for shared Driver/Connection
implementations. Db drivers supply discovery metadata through `Driver::info`.


## Build and test

Replace `TARGET` with your native triple from `rustc -vV`. On Apple Silicon macOS,
use `aarch64-apple-darwin` and set `MACOSX_DEPLOYMENT_TARGET=15.0`.
The first command intentionally updates Cargo.lock for the new crate:

```sh
cargo check -p scr-cli --features greeting --target TARGET
cargo run -p scr-cli --locked --features greeting --target TARGET -- run examples/greeting.scripta
cargo test -p scr-ext-greeting --locked --target TARGET
cargo test -p scr-cli --features greeting --locked --target TARGET
cargo test -p scr-cli --no-default-features --locked --target TARGET
```

The example prints `Hello, Scripta!`. Test the real CLI path with the feature
both enabled and disabled, including `version --verbose`. Cover valid values,
type/content errors, Unicode, exact limits and limit-plus-one, and duplicate
registration. Stateful APIs also need ownership, denied-permission, failure,
cancellation and cleanup tests. Execute examples; syntax checks alone are not
runtime validation.

Keep Cargo.lock updated and run formatting, all-target/all-feature Clippy and
workspace tests as described in [development](development.md). Validate supported
platforms and dependency/license requirements before distributing binaries.

Users need an extension-enabled executable: `scripta add` cannot compile or load
native Rust extensions. Packages can declare
[native API/capability requirements](packages.md#native-extension-requirements).
Crates may live here or in another repository; pin dependencies in Cargo.lock.
There is no stable shared-library ABI.


## Checked regular-file integration

`FilesystemPolicy::open_read` retains its existing whole-category File-returning
contract. For scopes, prepare the host policy, resolve an absolute native path and
use `open_checked_read(context, &path)` or `open_checked_write(context, &path, append)`.
They return `filesystem::CheckedFile`, implementing Read/Write with chunk authority
and cancellation checks. Call `check()` before returning buffered data and retain
ownership/closed-state checks in your own native object. Each handle uses the
execution manager captured at opening. Drop/close releases resources without an
extra permission grant; do not add implicit new writes during cleanup.

Runtime `AuthorizedFile` is the lower-level Unix descriptor adapter; it applies
capability scopes but does not replace stdlib host FilesystemPolicy restrictions.
Do not call ambient open after a resource-only check. Scope roots are prepared
before evaluation; unknown dynamically granted roots and unsupported Windows
scoped operations fail closed. `filesystem_roots()` exposes host-only directory
identity metadata for trusted worker validation. `require_host_switch` checks a
legacy switch only and grants no resource authority; resource adapters must still
perform manager checks. Native alias/Unicode restrictions are documented in the
[adapter matrix](development.md#scoped-filesystem-and-environment-adapters).


## Trusted permission prompts

`PermissionConfig::with_prompt_service(Arc<dyn PermissionPrompt>, cancellation)`
installs an explicitly trusted authorization handler. Its request contains only a
bounded normalized Rule and operation label; it must not synthesize approvals
from script stdin, subprocess pipes, requests or package metadata. The handler
may return Resource, Category or Deny, or propagate Interrupted on cancellation.
It must not recursively request through the same service. Never print credentials
or raw unescaped request strings. Native require/require_resource can consult the
service only for missing authority; immutable ceilings, denies and reductions win.
The pure allows_legacy/allows_resource/check_permission predicates are for branch
selection and collection filtering: they never prompt or perform protected I/O.
Do not use a predicate snapshot as the final authorization for later effects.

Cloning retains one execution's service; fork and with_manager drop it. CLI
worker policy installation also clears it. The CLI installs an authenticated
per-execution remote service after validating startup policy. Embedders using
`scr_web::ExecutionControlHost` and `run_worker_with_control` must provide their
own trusted transport and retain the lease guard for the execution lifetime.
Missing/malformed control must fail closed before initialization. A copied callback
or grant snapshot alone does not provide cross-process authorization. Unix file
approval acquires safe roots before publishing a grant; roots retained by earlier
handles are never replaced. A missing/unsupported file anchor fails closed. See
[permission APIs and limits](standard-library.md#permission-inspection-and-requests).



## Trusted permission audit

PermissionConfig::with_audit_service accepts Arc<dyn PermissionAudit>. Its record
callback receives a bounded PermissionAuditEvent with category, fixed operation,
allow/deny, source and an opaque resource fingerprint. It never receives credential
values, DSNs or raw descriptors. Bound and serialize output in the host, propagate
write/flush errors and never call back into permission checks from record. The pure
manager and allows/check predicates intentionally have no output side effects.
Native extensions must use require/require_resource at actual admission; predicates
alone do not produce a complete audit. An allow is not an I/O success receipt.
Clones/forks retain the audit sink; choose an explicit execution label/service for
independent work. CLI worker actors remove local sinks and forward events to the
parent, which alone owns destinations and global output budgets. New transports
must authenticate and sequence both records and acknowledgements; never trust
script output as audit metadata. See the
[CLI schema and migration contract](development.md#permission-audit-and-migration).
