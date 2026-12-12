# Native extension ABI prototype

For native Ubuntu and Windows test procedures and evidence to retain, see
[native extension validation](native-extension-validation.md).

Scripta's native extension design uses trusted in-process shared libraries written
in Rust or another language supporting the platform C ABI. C ABI describes the
calling convention and layouts, not the implementation language. The initial Rust
prototype lives in `crates/scr-extension-ffi`; its independently compiled Rust
greeting library lives in `tests/fixtures/greeting.rs` inside that crate.

This is an experimental ABI, not a stable distribution interface. Optional global
scripta.ini schema version 2 enables installed libraries in CLI execution, tests and
web workers. Built-in extensions and schema version 1 settings retain their behavior.
`scr-extension-host` handles manifests, settings and host composition without unsafe
code; `scr-extension-ffi` owns the binary boundary.

## Trust and unsafe policy

The workspace retains `unsafe_code = "forbid"`. The user-approved exception is
`scr-extension-ffi`, including its ABI fixtures. Its local lint permits unsafe
operations and denies `unsafe_op_in_unsafe_fn`. Every unsafe block must document
its safety conditions. Other workspace crates must retain their prohibition.

`Extension::load` is currently an unsafe low-level API: callers must trust the
library, dependencies and loader initializers, and guarantee that foreign code
obeys the ABI. A safe arbitrary-path loader cannot verify pointer provenance or
make arbitrary machine code safe. The CLI uses `load_configured` only for native
dependencies explicitly authorized by the selected machine configuration. Those
libraries and their native dependencies are trusted to obey the ABI, just like
linked native dependencies. Embedding hosts that use `LoadedExtensions::load` must
apply the same trusted installation policy; no embedding API discovers global files.

Native code has the process's OS privileges, can crash the process, and can bypass
cooperative Scripta permissions. Descriptor validation checks compatibility, not
isolation. Initializers can run before the descriptor is inspected.

## Experimental binary contract

`src/abi.rs` is the authoritative prototype layout. All records have C layout;
tags and statuses are `u32`, integers are `i64`, floats are `f64`, and lengths use
the native target's `usize`. Libraries must match the host OS, architecture and
ABI. No Rust enum, collection, trait object or runtime reference crosses the
boundary. Unix loads use RTLD_NOW with local symbols, so unresolved imports fail
at startup. Windows searches the library directory plus trusted default OS and
application directories for dependencies, excluding working-directory/PATH lookup.
Other platform dependency resolution rules still apply; install native dependencies
with the extension or through the host's trusted library configuration.

The exported `scripta_extension_v2` entry has signature
`unsafe extern "C" fn() -> *const Header`. It returns a static aligned header.
The host checks the ABI number and complete descriptor size before reading the
remainder. The prototype requires exact descriptor size. The descriptor contains
identity, version, function signatures and invocation pointers, plus create/destroy
functions for per-runtime state. ABI version 2 adds resource callbacks and SDK
function dispatch to the invocation table. Version 1 libraries and manifests are
rejected before calls; rebuild them and update abi_version to 2. INI schema version
2 and manifest schema version 1 are unchanged. create_configured remains optional
when no settings are supplied. Null
required function pointers, unknown tags, invalid
UTF-8 metadata, duplicate function names and incompatible headers are rejected.
Public runtime registration validates symbol names and collisions; registration
failure requires discarding that runtime.

Initial limits are 256 functions, 32 parameters per function, 256 UTF-8 bytes per
metadata string, and 16 MiB per result byte/string payload. The runtime's logical
value ceiling further restricts results. Input arity and types are checked before
foreign invocation. These limits are not a process heap cap.

The prototype supports null, bool, int, finite float, UTF-8 string, binary bytes
and opaque resource handles.
Boolean integers must be zero or one. Arguments borrow host memory until invocation
returns. Result byte ranges borrow extension memory only while the host's result
callback copies them. String/byte allocator ownership never crosses the boundary. Native resource state
is transferred explicitly with its own library-provided destructor. Zero-length
ranges may have null pointers; nonempty ranges require readable valid pointers.

Each invocation receives a borrowed call table with a result callback, cancellation
checkpoint and maximum result payload size. Extensions must submit exactly one
result and return zero for success. Nonzero status fails even after result
submission. Missing/duplicate results, invalid tags/UTF-8 and nonfinite floats
fail. Callback errors are sticky; ignoring their status cannot turn failure into
success. Return types are checked by the runtime. Existing failed-assignment,
source-span and native-trace behavior applies.

Diagnostics omit loader OS details. Foreign failures currently become
`ExtensionError`; structured extension errors are pending. Oversized results raise
`ResourceLimitError` before payload allocation. The host checks cancellation
before/after calls and supplies a cooperative checkpoint; arbitrary foreign work
cannot be forcibly interrupted. Extensions must not retain call pointers, call
the host concurrently, reenter script execution or unwind across any ABI function.
Rust extensions must contain panics within their boundaries.

The loader uses libloading 0.8.9 (ISC license) for platform loading and symbol
resolution instead of maintaining separate dlopen/Windows implementations. Its
declared Rust minimum is 1.71, below Scripta's 1.89 minimum. The tested 0.8.9
loader is retained. The host reuses existing serde/TOML, semver and SHA-256 dependencies.

## Ownership and lifecycle

Opening a library retains its mapping until process exit, including after later
descriptor validation failure. This avoids unload hazards. Startup registry
deduplication rejects duplicate identities, paths and symbols before loading.
CLI interpreter processes load their resolved set once; low-level repeated loads
remain the embedding host's responsibility.

Registration creates one state instance per runtime. Registered callbacks retain
that state and destroy it exactly once when its last owner disappears. Destroy
must accept null and partially initialized state; failed create calls are cleaned
up too. It must not panic, execute scripts or rely on script finally. Dropping an
Extension descriptor does not invalidate registered functions. There is no hot
reload/unload.

Extension descriptors are neither Send nor Sync: loading, registration, calls and
destruction stay on the loading thread. Worker processes own their own mappings.

create_configured receives an ordered borrowed array of Setting records, each with
a UTF-8 name and typed Scalar value. The host validates the manifest's defaults and
overrides first. Neither settings pointers nor their strings may be retained;
extensions copy what their runtime state needs. Old-style create remains supported
only when no settings are supplied. Initialization failures release partial state.

The Rust greeting fixture demonstrates borrowed results, Unicode, runtime-local
counters, checkpoints and state ownership. Its malformed cases violate checked
value rules without violating pointer validity. Tests compile it independently
as a cdylib using rustc under the repository toolchain; no C compiler is used.

## Configuration and host integration

The optional global file explicitly enables installed libraries:

```ini
[scripta]
schema_version=2

[extensions]
directory=/opt/scripta/extensions
load.greeting=greeting/extension.toml

[extension.greeting]
prefix=Welcome
```

Schema version 1 remains supported. Existing explicit-path, SCR_CONFIG and per-user selection
remains. Missing optional configuration enables no external libraries. Settings
sections alone never enable executable loading; listed extensions are required.
The directory resolves relative to the INI file; manifest paths must remain inside
it. Manifests declare identity, ABI, target, exported APIs and typed settings for
pre-load validation, then comparison against the loaded descriptor. No directory
scanning, includes, interpolation, implicit native dependencies or project-enabled
executable loading is planned.

Inspection/checking reads manifests without opening libraries. Web
supervisors validate metadata and pass immutable resolved snapshots to interpreter
workers, which load their own libraries. Each request has independent runtime
state; settings/binary changes require a supervisor restart. Workers must reject
artifacts differing from the parent's resolved installation.

Compiled and configured metadata jointly satisfy package extension requirements,
including installation, execution and module loading. Project lockfiles remain
host-independent. Neither package installation nor checking opens native libraries.
Loaded descriptors must match the manifest's name, version and complete function
signatures before any runtime initialization. Manifest capabilities are author
declarations, not permission grants or proof of backend behavior.

Workers compare each library's captured SHA-256 before loading. This detects file
changes between parent resolution and worker startup; it is not publisher
authentication or protection against concurrent replacement during native loading.
Do not modify installations or native dependencies while hosts run. Restart after
upgrades. Web registration is probed before Ready and then performed on fresh
request runtimes. Configuration changes and watch generations never rediscover
INI or manifests.

The small Rust authoring SDK is available in scr_extension_ffi::sdk; it shares the
existing FFI boundary rather than adding another unsafe crate. Pending work includes
constants, richer structured errors and permission/output host services. Script callbacks and
asynchronous operations are outside the initial ABI.

## Manifest format

Manifests are strict bounded UTF-8 TOML. Unknown fields and duplicate keys fail.
Paths are relative to the manifest directory, remain inside it, and cannot traverse
symlinks. `target` must exactly match the host target, and `abi_version` must match
the supported experimental ABI. Names/version/capabilities use the documented
configuration and package identifier/semver rules (extension names use underscores,
not hyphens). All functions are required, fixed-arity scalar/resource signatures.

```toml
schema_version = 1
name = "greeting"
version = "0.1.0"
abi_version = 2
target = "aarch64-apple-darwin"
library = "libgreeting.dylib"
capabilities = ["hello", "counter"]

[[functions]]
name = "Greeting::hello"
parameters = ["string"]
returns = "string"

[[functions]]
name = "Greeting::next"
parameters = []
returns = "int"

[settings.prefix]
type = "string"
max_bytes = 32
default = "Hello"
```

Types are null, bool, int, float, string, bytes and resource. The resource type
maps to the host's ExtensionResource object; it never accepts script integers. Settings support string with
max_bytes/default, int with inclusive min/max/default, and bool with default.
At most 64 settings and 64 capability declarations are accepted per library.
Setting names are case-sensitive, start with an ASCII letter and contain up to
64 ASCII letters, digits or underscores. Names such as `maxInputBytes` and
`maxOutputBytes` must use the same spelling in the manifest and INI. Extension
IDs remain lowercase.
All schema defaults must validate even when overridden. Settings values never
appear in configuration/extension inspection. See [configuration limits](configuration.md#schema-version-2-installed-native-extensions).

## Build and enable the Rust example

Run from the workspace root. Replace TARGET with the native triple and set
MACOSX_DEPLOYMENT_TARGET=15.0 for macOS builds:

```sh
cargo build -p scr-cli --locked --target TARGET
cargo build -p scr-extension-ffi --example greeting --locked --target TARGET
```

The example source is `crates/scr-extension-ffi/examples/greeting.rs`. Install its
library from `target/TARGET/debug/examples/` into a directory you control, such as
`/opt/scripta/extensions/greeting/`, alongside extension.toml as above. The library
filename is libgreeting.so on Linux, libgreeting.dylib on macOS and greeting.dll on
Windows; set manifest library/target to match. External extension libraries are not
included in Scripta's release archives. No extension package manager is provided.

Create a separate scripta.ini with the schema-2 example above and an absolute
directory pointing to your installation. Then run:

```sh
target/TARGET/debug/scripta --config=/absolute/path/scripta.ini extensions verify
target/TARGET/debug/scripta --config=/absolute/path/scripta.ini config
target/TARGET/debug/scripta --config=/absolute/path/scripta.ini check examples/native-greeting.scripta
target/TARGET/debug/scripta --config=/absolute/path/scripta.ini run examples/native-greeting.scripta
```

On Windows use the scripta.exe spelling. With prefix=Welcome, the script prints
Welcome, Scripta! followed by Call 1 on the next line. Settings are copied into
runtime-local state. Both the greeting and digest examples use ordinary Rust SDK callbacks. The export
macro emits the unique ABI symbol; the FFI crate owns pointer conversions,
descriptor storage and panic containment.

## Validation

Use the native target and MACOSX_DEPLOYMENT_TARGET=15.0 on macOS:

```sh
cargo test -p scr-extension-ffi --locked --target TARGET
cargo test -p scr-extension-host --locked --target TARGET
cargo test -p scr-cli --test native_extensions --test global_config --test package_extensions --locked --target TARGET
cargo test -p scr-cli --test web_server native_extensions --locked --target TARGET
```

The fixture builds for rustc's host target. Follow the repository's complete
formatting, default/all-feature testing and Clippy requirements for cross-crate
changes. Ubuntu Linux and Windows native extension/SDK validation is complete,
as confirmed by the user on 2026-12-06; see the
[validation status](native-extension-validation.md#validation-status). Release
distribution still requires the separate native candidate audit. This prototype
changes no release assets.

## Opaque resources and execution cleanup

The host wraps native resources as ExtensionResource objects with a read-only
closed property. Values and aliases refer to one resource; close is idempotent.
Registered functions accept resource parameters through the public native API.
Runtime and extension ownership are checked before foreign calls. The SDK also
checks the concrete Rust resource type before lending a mutable reference.
Integers, spoofed objects, foreign runtime/extension handles, stale IDs and closed
state cannot be used to access native memory. Closed-state use raises
ResourceClosedError; foreign handles raise ResourceOwnershipError.

Each invocation can create resources using resource_create. State plus a destructor
transfers to the host only on success; failed admission leaves ownership with the
extension. Pending-resource vector capacity is reserved fallibly before accepting
state or publishing an ID. A reservation failure raises `ResourceLimitError`; the
caller still owns the rejected state, while earlier pending resources are released
when the failed invocation unwinds. This does not make all host/SDK allocations
fallible or provide recovery from allocator abort. Resource IDs are positive,
host-wide monotonic i64 tokens. Lookups remain
scoped to an extension instance, so cached SDK tokens cannot alias another runtime's
local resource counter. They are not script-visible addresses. resource_get borrows open state for the
current call; resource_close clears state before running its destructor. Destructor
failure does not reopen a resource and cannot prevent cleanup of other resources.
Destructor failure is sticky for that extension instance, including failure while
dropping the last handle outside an execute boundary. The next registered cleanup
reports it even if the weak handle entry has already disappeared. Web workers
therefore retire rather than silently reusing an instance whose destructor failed.
This does not retry a destructor or change the ABI's exactly-once state transfer.

New resources are held until the call completes. Failed calls, missing/invalid
results, wrong return types, panics and cancellation release unreturned resources.
On success, script/host object references own the returned handle. Dropping the
last reference closes it immediately. Automatic cleanup also closes all resources
at each Runtime::execute boundary, including exit, output failure, cancellation
and fatal limits, and at runtime destruction. Surviving aliases remain closed;
subsequent executions cannot use their old native state. Wrappers keep weak instance
links: aliases retained after runtime teardown do not keep extension state alive.
Instance destruction closes any remaining resource state before freeing the instance. Direct embedding
Runtime::invoke calls share the runtime's resource lifetime until an execute
boundary, explicit close or runtime teardown.

Admission allows at most 1024 live resource wrappers per extension instance. Closed
aliases still occupy wrapper slots until their references disappear. Closed native
state no longer contributes to payload_bytes. Per-value byte admission includes
Value and host wrapper slots, SDK ownership storage, the concrete Rust state size,
and reported retained buffers. Limits are checked before host wrapper allocation;
author callbacks must also check budgets before allocating large state/buffers.
These logical limits do not cap process heap usage or trusted native allocations.

Resource destruction never executes scripts and must be safe during cancellation.
SDK resource/instance destructors contain Rust panics; double panics, aborting code
and process termination remain outside that guarantee. The process's panic hook may
still log a caught panic. Returned native errors use fixed messages without panic
payloads. Callbacks should return Result errors for invalid user input.

## Rust SDK authoring

Use scr_extension_ffi::sdk::{Plugin, Function, Type, Context, Input, Output, Settings}.
Implement Plugin with an owned State type, name/version, a static function table
and create(settings). Function callbacks are ordinary Rust functions returning
sdk::Result<Output>. The SDK owns descriptor generation, borrowed argument decoding,
strict scalar conversion, result submission, and panic containment. Error::Limit
becomes ResourceLimitError, Error::Type becomes TypeError, and Error::Failed or a
caught panic becomes ExtensionError. Host cancellation/ownership/closed-state
errors retain their original kinds, spans and native traces.

Context provides checkpoint and require_payload. Resource helpers are:

- resource(value, extra_bytes): create a host-owned opaque handle; extra_bytes
  reports retained heap payload beyond the concrete Rust state size.
- with_resource::<T, _>(handle, callback): check type and lend mutable T only within
  the callback; the context cannot close or reenter while that borrow is active.
- close(handle): release native state, accepting repeated closes.

Call export_extension!(YourPlugin) once per library. It generates the version-2
entry; extension crates must permit the generated unsafe export attribute.
Callback bodies need no unsafe code. Scripta's existing non-FFI crates still forbid
unsafe code. This SDK is experimental and currently ships inside the FFI crate,
so there is no separate generator, package installer or build framework.

## Stateful SHA-256 example

crates/scr-extension-ffi/examples/digest.rs implements incremental SHA-256 using the
existing sha2 dependency. Its native state is a fixed-size hasher, with no filesystem,
network or process effects. Update stages a clone and checks cancellation between
4096-byte chunks before committing state. Finish checks result admission before
consuming the handle and returns lowercase hexadecimal. close is explicit and
idempotent; active reports the current runtime's open native hash states.

```sh
cargo build -p scr-extension-ffi --example digest --locked --target TARGET
```

Install libdigest.so, libdigest.dylib or digest.dll from target/TARGET/debug/examples
alongside a manifest with name=digest, version=0.1.0, abi_version=2 and the correct
target/library. Declare these functions:

| Name | Parameters | Returns |
| --- | --- | --- |
| Digest::create | [] | resource |
| Digest::update | [resource, bytes] | null |
| Digest::finish | [resource] | string |
| Digest::close | [resource] | null |
| Digest::active | [] | int |

Enable load.digest=digest/extension.toml under [extensions] in a schema-2 INI.
Run examples/native-digest.scripta with that explicit configuration. It hashes
UTF-8-encoded ab and c as separate byte chunks, prints the known SHA-256 for abc,
then prints Closed: true. Registering manifest signatures for check/inspection
still opens no native library.
