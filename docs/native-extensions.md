# Native extension ABI prototype

Scripta's native extension design uses trusted in-process shared libraries written
in Rust or another language supporting the platform C ABI. C ABI describes the
calling convention and layouts, not the implementation language. The initial Rust
prototype lives in `crates/scr-extension-ffi`; its independently compiled Rust
greeting library lives in `tests/fixtures/greeting.rs` inside that crate.

This is an experimental ABI, not a stable distribution interface. The CLI does not
yet load these libraries or accept extension-loading configuration. Built-in
extensions and schema version 1 machine settings retain their behavior.

## Trust and unsafe policy

The workspace retains `unsafe_code = "forbid"`. The user-approved exception is
`scr-extension-ffi`, including its ABI fixtures. Its local lint permits unsafe
operations and denies `unsafe_op_in_unsafe_fn`. Every unsafe block must document
its safety conditions. Other workspace crates must retain their prohibition.

`Extension::load` is currently an unsafe low-level API: callers must trust the
library, dependencies and loader initializers, and guarantee that foreign code
obeys the ABI. A safe arbitrary-path loader cannot verify pointer provenance or
make arbitrary machine code safe. Future host integration needs an explicit
trusted installation/loading policy at this boundary.

Native code has the process's OS privileges, can crash the process, and can bypass
cooperative Scripta permissions. Descriptor validation checks compatibility, not
isolation. Initializers can run before the descriptor is inspected.

## Experimental binary contract

`src/abi.rs` is the authoritative prototype layout. All records have C layout;
tags and statuses are `u32`, integers are `i64`, floats are `f64`, and lengths use
the native target's `usize`. Libraries must match the host OS, architecture and
ABI. No Rust enum, collection, trait object or runtime reference crosses the
boundary. Dependent library resolution follows the operating system loader.

The exported `scripta_extension_v1` entry has signature
`unsafe extern "C" fn() -> *const Header`. It returns a static aligned header.
The host checks the ABI number and complete descriptor size before reading the
remainder. The prototype requires exact descriptor size. The descriptor contains
identity, version, function signatures and invocation pointers, plus create/destroy
functions for per-runtime state. Null function pointers, unknown tags, invalid
UTF-8 metadata, duplicate function names and incompatible headers are rejected.
Public runtime registration validates symbol names and collisions; registration
failure requires discarding that runtime.

Initial limits are 256 functions, 32 parameters per function, 256 UTF-8 bytes per
metadata string, and 16 MiB per result byte/string payload. The runtime's logical
value ceiling further restricts results. Input arity and types are checked before
foreign invocation. These limits are not a process heap cap.

The prototype supports null, bool, int, finite float, UTF-8 string and binary bytes.
Boolean integers must be zero or one. Arguments borrow host memory until invocation
returns. Result byte ranges borrow extension memory only while the host's result
callback copies them. No allocator ownership crosses the boundary. Zero-length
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
declared Rust minimum is 1.71, below Scripta's 1.85 minimum; 0.9 requires a newer
compiler. Cargo.lock intentionally adds this dependency and the prototype crate.

## Ownership and lifecycle

Opening a library retains its mapping until process exit, including after later
descriptor validation failure. This avoids unload hazards. Startup registry
deduplication remains future host work; repeated loading is for trusted prototype
callers only.

Registration creates one state instance per runtime. Registered callbacks retain
that state and destroy it exactly once when its last owner disappears. Destroy
must accept null and partially initialized state; failed create calls are cleaned
up too. It must not panic, execute scripts or rely on script finally. Dropping an
Extension descriptor does not invalidate registered functions. There is no hot
reload/unload.

Extension descriptors are neither Send nor Sync: loading, registration, calls and
destruction stay on the loading thread. Worker processes own their own mappings.

The Rust greeting fixture demonstrates borrowed results, Unicode, runtime-local
counters, checkpoints and state ownership. Its malformed cases violate checked
value rules without violating pointer validity. Tests compile it independently
as a cdylib using rustc under the repository toolchain; no C compiler is used.

## Configuration and host integration design

The agreed next-stage configuration explicitly enables loading from the optional
global file:

```ini
[scripta]
schema_version=2

[extensions]
directory=/opt/scripta/extensions
load.redis=redis/extension.toml

[extension.redis]
connect_timeout_ms=3000
```

This syntax is proposed, not accepted by the current parser. Schema version 1
remains supported. Existing explicit-path, SCR_CONFIG and per-user selection
remains. Missing optional configuration enables no external libraries. Settings
sections alone never enable executable loading; listed extensions are required.
The directory resolves relative to the INI file; manifest paths must remain inside
it. Manifests declare identity, ABI, target, exported APIs and typed settings for
pre-load validation, then comparison against the loaded descriptor. No directory
scanning, includes, interpolation, implicit native dependencies or project-enabled
executable loading is planned.

Future inspection/checking reads manifests without opening libraries. Web
supervisors validate metadata and pass immutable resolved snapshots to interpreter
workers, which load their own libraries. Each request has independent runtime
state; settings/binary changes require a supervisor restart. Workers must reject
artifacts differing from the parent's resolved installation.

Pending work includes manifests, a safe Rust authoring SDK, constants, resource
handles, structured errors, permission/output host services, CLI discovery,
configuration version 2, package requirements and worker snapshots. Script
callbacks and asynchronous operations are outside the initial ABI.

## Validation

Use the native target and MACOSX_DEPLOYMENT_TARGET=15.0 on macOS:

```sh
cargo test -p scr-extension-ffi --locked --target TARGET
```

The fixture builds for rustc's host target. Follow the repository's complete
formatting, default/all-feature testing and Clippy requirements for cross-crate
changes. Linux and Windows need separate native validation before support claims
or distribution. This prototype changes no release assets.
