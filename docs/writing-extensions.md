# Writing built-in extensions

For independently installed Rust libraries enabled through scripta.ini schema
version 2, see [the experimental native ABI and walkthrough](native-extensions.md).
The built-in Rust registration interface described here is unchanged.

Discovery metadata now uses `scr_cli::extensions::ExtensionInfo<'a>` to borrow
configured manifest data without leaking strings. Compiled descriptors remain
static; hosts that annotate a static catalog return type can use
`Vec<scr_cli::extensions::ExtensionInfo<'static>>`.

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
  Hosts can retain `Runtime::execution_cleanup_status()` across runtime drop and
  inspect `ExecutionCleanupStatus::failed()` without retaining native resources.
  The flag is sticky across retries and includes registered callback failures at
  teardown. It does not catch panics or report failures silently discarded inside
  an unrelated `Drop` implementation. Isolated hosts should retire workers after
  failed cleanup; trusted embedders may still explicitly retry cleanup.
  A failed native resource destructor remains a cleanup failure even after its
  last wrapper alias disappears. It is not retried, and must not be hidden by
  treating an empty weak registry as successful cleanup.
  Supervised web embedders can use `scr_web::run_worker_with_temporary_allocator`
  and pass its optional hook to `scr_stdlib::register_with_temporary_allocator`
  together with the usual `StdlibOptions`. `filesystem::OwnedTemporary` retains identity-checked
  host ownership for cleanup after worker death. Keep the host guard alive until
  its worker is stopped; do not delegate allocation before script policy checks
  or use a hook that returns unrelated existing paths. See
  [temporary resources](standard-library.md#temporary-resources-and-file-locks).
  The FFI host reserves pending-wrapper vector capacity before accepting native
  state. If admission fails, the caller retains ownership; the SDK drops its
  rejected value, and host-held pending resources from that failed invocation
  unwind separately. This is a recoverable reservation boundary, not a promise
  that every Rust or extension allocation can return an error.
- **Values and output:** construct collections with `Value::list(values)` and
  `Value::map(entries)`; preserve unique map keys and valid values. Use
  `Value::Bytes` / `NativeType::Bytes` for binary data. Write through
  `context.output` to share script output limits; flush only when the API promises
  it, since flushing can commit an HTTP response. Rust output adapters can call
  `ScriptOutput::check()` to observe cancellation or a sticky writer failure
  without writing or flushing. Custom policy writers should override the default
  successful check to expose their own policy state.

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

Built-in extensions require an extension-enabled executable. Independently installed
libraries can be enabled through schema version 2 global configuration;
`scripta add` cannot compile, install or enable native extensions. Packages can declare
[native API/capability requirements](packages.md#native-extension-requirements).
Crates may live here or in another repository; pin dependencies in Cargo.lock.
There is no stable shared-library ABI.

## Immutable machine settings

Embedders pass `StdlibOptions { mail: MailConfig { ... }, ..Default::default() }`
to `scr_stdlib::register_with_options`; no embedding API discovers machine files.
MailConfig::default disables submission while registering the public Mail::send
signature. Configuration validation does not grant permissions: attachments reuse
FilesystemPolicy and native filesystem.read, sendmail requires process.execute,
and SMTP requires network.connect. Existing process ceilings also intersect mail
submission. Do not add mail transport code to scr-runtime.

The CLI's optional versioned [scripta.ini](configuration.md) separates machine
settings from project dependency and extension declarations. Native setting names
are case-sensitive ASCII letters, digits or underscores, starting with a letter,
with at most 64 characters (for example, `maxInputBytes` and `maxOutputBytes`).
Use the same spelling in the manifest and INI; extension IDs remain lowercase.

`[extension.mail]` configures compiled mail independently of schema-2 native load
entries. An added compiled native consumer
must define typed immutable settings, strict bounded schema validation and sanitized
inspection, and propagate the parent's settings through test/web worker snapshots.
Additional namespaces require an explicitly loaded extension and its manifest schema. Do not rediscover configuration
or follow environment references inside a worker; do not give settings a permission
or executable-loading role themselves. Mail CA bytes are captured by the host, not re-read by
request workers. Preserve each host's independent runtime and native policies.

Mail::send is synchronous and buffered. SMTP called from an active Tokio runtime
raises MAIL_ASYNC_CONTEXT instead of spawning detached work or blocking an executor.
Run a synchronous interpreter on your application's owned blocking interpreter
thread; cancellation checks, deadlines and teardown still need to be driven by
that host. The CLI test/web worker processes already provide that context.

## Authoring independently installed Rust extensions

The experimental [Rust SDK](native-extensions.md#rust-sdk-authoring) lives inside
scr-extension-ffi so all pointer conversion and trampolines share the sole unsafe
boundary. Implement Plugin with ordinary Rust callbacks and use export_extension!
for the ABI symbol. The greeting and incremental SHA-256 examples demonstrate
settings, cancellation, result budgets and opaque resources. Native handles are
execution-scoped, own their library destructors, and cannot move between runtimes
or extensions. See [resource lifetime rules](native-extensions.md#opaque-resources-and-execution-cleanup).
ABI version 2 requires rebuilding version-1 prototype libraries; global INI schema
version 2 remains unchanged.

### Experimental fiber embedding

Opt-in [core fiber execution](experimental-fibers.md) retains the runtime identity
across children and unwinds all children before native execution cleanup. It
introduces no native-extension ABI change or automatic async transport. Trusted
reentrant Rust callbacks must not hold arena/RefCell/resource borrows across a
callback that deliberately suspends. Arbitrary foreign/extension ABI suspension
and compatibility with each resource backend remain outside the current feature.

The experimental CLI opt-in uses the same host driver and does not change these
ABI/resource boundaries. Fiber-aware checking uses only inert signatures and
configured manifest declarations; it does not open configured native libraries.
