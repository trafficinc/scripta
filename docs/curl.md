# Optional cURL extension

The `curl` Cargo feature adds PHP-style blocking easy handles and concurrent multi
handles through libcurl. It is **not enabled by default**. The existing `Http::*`
standard library remains available without it. This is a focused HTTP/HTTPS API,
not full PHP cURL compatibility.

## Build and discover

From the workspace root, using the pinned toolchain and your native target:

```sh
MACOSX_DEPLOYMENT_TARGET=15.0 cargo build -p scr-cli --features curl --locked --target aarch64-apple-darwin
./target/aarch64-apple-darwin/debug/scripta version --verbose
```

The CLI feature is `curl = ["dep:scr-ext-curl"]`; default features remain
`["sqlite"]`. `--no-default-features --features curl` enables cURL without SQLite.
Disabled builds register neither cURL functions nor constants and do not link the
cURL dependency. Discovery reports extension `curl`, its API version and capabilities
`easy`, `multi`, `http`, `https`. Package requirements can request it:

```toml
[extensions]
curl = { version = "^0.2", capabilities = ["easy", "multi"] }
```

Installing a script package cannot install native extensions. Embedders call
`scr_ext_curl::register(&mut runtime)` or
`scr_ext_curl::register_with_options(&mut runtime, options)` after standard-library
registration. Registration adds signatures and constants without network I/O or
creating libcurl handles. Handles and native drivers are created lazily by script
calls. A shared CLI registrar supplies checking, execution, test and web workers.

The Rust `curl` crate wraps native libcurl. The dependency build uses the platform
libcurl where available, otherwise its bundled source; source builds may require
a C compiler and platform TLS/zlib development dependencies. On macOS the default
dependency build links the system libcurl. Optional cURL distributions need native
dependency and license-notice inspection before release; this feature adds no new
platform-support claim. No direct libcurl FFI or unsafe Rust is added to Scripta.

## Functions

Functions are available without `require` in an enabled executable.

| Function | Result and behavior |
| --- | --- |
| `curl_init(url: string optional): CurlHandle` | Create an easy handle; omitted URL must be set before execution. |
| `curl_setopt(handle: CurlHandle, option: string, value): bool` | Validate and apply one supported option; returns true. |
| `curl_setopt_array(handle: CurlHandle, options: map or empty list): bool` | Apply options in map order, atomically; invalid entries preserve all previous options. |
| `curl_exec(handle: CurlHandle): bytes or bool` | Block until transfer completes. Return bytes with RETURNTRANSFER, otherwise write the completed body and return true; ordinary transfer failure returns false. |
| `curl_errno(handle: CurlHandle): int` | Last transfer's libcurl error code; zero before execution and after success. |
| `curl_error(handle: CurlHandle): string` | Sanitized last transfer error; empty before execution and after success. |
| `curl_getinfo(handle: CurlHandle, field: string optional)` | Return the info map or a supported scalar field. Fields reflect processed completions; defaults are zero/empty before execution. |
| `curl_close(handle: CurlHandle): null` | Idempotently detach, abort pending work and close the handle. |
| `curl_multi_init(): CurlMultiHandle` | Create a bounded concurrent driver. |
| `curl_multi_add_handle(multi: CurlMultiHandle, handle: CurlHandle): int` | Attach and prepare a transfer; returns CURLM_OK. Work advances on multi_exec. |
| `curl_multi_exec(multi: CurlMultiHandle): int` | Advance transfers and return the count still running. Process completions and redirects. |
| `curl_multi_select(multi: CurlMultiHandle, timeout: float optional): int` | Poll for readiness, returning the ready descriptor count. Default 1.0 seconds; finite 0.0–60.0 seconds allowed. Each call waits at most 50 ms and the current libcurl timer, so re-run multi_exec after it returns. |
| `curl_multi_info_read(multi: CurlMultiHandle): map or bool` | Next unreported processed completion as `["msg" => CURLMSG_DONE, "result" => int, "handle" => CurlHandle]`; false when none. Each attached transfer is reported once; order follows membership. |
| `curl_multi_getcontent(handle: CurlHandle): bytes or bool` | Completed buffered body, including empty bytes. False for failed/unbuffered transfers. Pending transfers raise CurlStateError. |
| `curl_multi_remove_handle(multi: CurlMultiHandle, handle: CurlHandle): int` | Detach an actual member; abort pending work, preserve a completed result, return CURLM_OK. |
| `curl_multi_close(multi: CurlMultiHandle): null` | Idempotently abort and detach members. Easy handles stay open for reconfiguration and reuse. |

`curl_multi_exec` deliberately returns the running count from the proposed Scripta
API. PHP instead returns a multi error code and writes a running count through a
reference argument. Multi-driver errors raise `CurlMultiError`; individual transfer
failures appear in completion records and easy error accessors. Callers must inspect
each transfer, even when the running count reaches zero.

## Options and constants

Options are immutable bare constants with stable string values, e.g.
`CURLOPT_TIMEOUT` has value `"CURLOPT_TIMEOUT"`. Quoted equivalent strings also
work; no platform-dependent numeric option identifiers are exposed. Values retain
strict Scripta types, with no PHP coercions. Unsupported options raise TypeError.

| Option | Accepted value / default |
| --- | --- |
| `CURLOPT_URL` | Absolute HTTP/HTTPS URL without embedded credentials, control characters or backslashes. Maximum 16 KiB both before and after normalization; fragment discarded. |
| `CURLOPT_RETURNTRANSFER` | bool; false. Bodies always remain binary bytes. |
| `CURLOPT_TIMEOUT`, `CURLOPT_TIMEOUT_MS` | Nonnegative int seconds/milliseconds; last setting wins. Default host timeout. Zero selects the host timeout, never an unlimited transfer. Values cannot exceed the host ceiling. |
| `CURLOPT_CONNECTTIMEOUT`, `CURLOPT_CONNECTTIMEOUT_MS` | Nonnegative int seconds/milliseconds; bounded by host and remaining overall timeout. Zero selects host timeout. |
| `CURLOPT_FOLLOWLOCATION` | bool; false. |
| `CURLOPT_MAXREDIRS` | int from zero through host ceiling; default host ceiling. |
| `CURLOPT_FAILONERROR` | bool; false. If true, HTTP status >=400 yields code 22 and false. |
| `CURLOPT_HTTPHEADER` | List of at most 256 `Name: value` strings. Replace previous custom headers. Reject controls, invalid names and transport-managed Host, Content-Length, Transfer-Encoding, Connection, Proxy-Authorization, Proxy-Connection and Upgrade headers. |
| `CURLOPT_POST` | bool; select POST or GET and clear HEAD mode. |
| `CURLOPT_POSTFIELDS` | string encoded as UTF-8 or bytes; set body and select POST. No implicit multipart encoding. |
| `CURLOPT_CUSTOMREQUEST` | Nonempty HTTP token, at most 64 bytes; CONNECT tunnels forbidden. Select the method. |
| `CURLOPT_NOBODY` | bool; true selects HEAD and suppresses body retrieval; false exits HEAD mode. |
| `CURLOPT_HTTPGET` | bool; true selects GET, clears body and HEAD mode; false has no effect. |
| `CURLOPT_SSL_VERIFYPEER` | Only bool true is permitted. |
| `CURLOPT_SSL_VERIFYHOST` | Only int 2 is permitted. |

Apply body/method options in the desired order; the last method-setting option
wins. Unlike PHP, arbitrary native numeric constants, callbacks, proxies, cookies,
file sinks, custom CA paths and non-HTTP protocols are not supported.

Info maps contain `http_code: int`, `url: string`, `total_time: float` (seconds
across all redirect hops), `redirect_count: int`, and `size_download: int` (retained
final body bytes). Field constants are `CURLINFO_HTTP_CODE`,
`CURLINFO_RESPONSE_CODE` (same field), `CURLINFO_EFFECTIVE_URL`,
`CURLINFO_TOTAL_TIME`, `CURLINFO_REDIRECT_COUNT` and `CURLINFO_SIZE_DOWNLOAD`.

Status constants are `CURLM_OK = 0`, `CURLE_OK = 0`, `CURLE_COULDNT_CONNECT = 7`,
`CURLE_HTTP_RETURNED_ERROR = 22`, `CURLE_OPERATION_TIMEDOUT = 28`,
`CURLE_ABORTED_BY_CALLBACK = 42`, and `CURLMSG_DONE = "done"`. Other transfer
failures use their native libcurl error numbers and static error descriptions.

## Policy, limits and lifecycle

Transfers require the existing `http.request` permission. Environment proxies and
netrc credentials are disabled. TLS certificate and hostname verification stay on;
attempts to disable them raise PermissionError. Redirects are followed explicitly:
each hop is revalidated, HTTPS-to-HTTP downgrades are denied, and **all** custom
headers are dropped when the origin changes. POST becomes GET for 301/302; 303
becomes GET except for HEAD; 307/308 preserve method/body. Redirect headers count
toward the same total header ceiling and all hops share one deadline.

Default host `CurlOptions` ceilings per runtime registration:

| Setting | Default |
| --- | --- |
| `timeout` | 30 seconds, starting at submission |
| `max_handles` | 64 live easy handles / members per multi |
| `max_multi_handles` | 16 live multi handles |
| `max_body_bytes` | 8 MiB final/intermediate body per hop |
| `max_header_bytes` | 64 KiB response headers across hops; request custom-header budget includes string slots |
| `max_request_bytes` | 8 MiB URL, method, body and custom-header slots/payload |
| `max_buffered_bytes` | 32 MiB retained transfer body buffers across easy handles |
| `max_redirects` | 5 |

Bodies, headers and aggregate transfer buffers are checked before growing where
practical. Runtime logical value budgets also cover handles, multi membership,
info maps and returned bytes. Returned script values have their own logical
accounting; the retained-buffer ceiling is not a heap cap or a bound on script
copies. Native libcurl allocations and cached connections have separate overhead.

Bodies are buffered before output, even without RETURNTRANSFER. Completed bodies
write through the interpreter's binary-safe bounded sink, without an implicit
flush. Multi output occurs when completions are processed; order is unspecified.
This is bounded completed-body output, not PHP's incremental streaming behavior.
Use RETURNTRANSFER for explicit output ordering and decode UTF-8 only when needed.

Ordinary transport/status/timeout failures return false. Invalid types, unsupported
options and URLs, cross-runtime ownership, incorrect membership, closed state,
permission denial and resource limits raise errors rather than returning false.
Body/header limits raise CurlLimitError and never expose a truncated successful
body. Interrupted propagates unchanged; cancellation cannot be caught as a normal
transfer failure. Waiting/driving checks cancellation, and bounded polls keep idle
transfers responsive; a platform's synchronous DNS resolver may still block in
libcurl and is bounded only as supported by that resolver. This is not a hard
process termination deadline.

An easy handle belongs to at most one multi. Attached handles cannot be configured
or executed independently, even after completion; remove first. Multi close
detaches its members, and easy close detaches itself safely. Unread completion
records disappear when membership is removed. Re-execution resets prior results.
Execution cleanup closes all handles on success, failure, exit, cancellation and
runtime teardown, including host-retained aliases. Handles cannot survive one
top-level execution for reuse in a later execution. Drop releases native resources
without running script callbacks. Errors use static descriptions and do not echo
URLs, request bodies, server error text or credentials.

## Examples and validation

Run the [blocking example](../examples/curl.scripta) with one URL or the
[multi example](../examples/curl-multi.scripta) with multiple URLs. Both require
`--features curl`. Local HTTP/TLS fixtures in `scr-ext-curl` tests exercise real
overlap, failures, limits, policies and cleanup; no public endpoints are used.
CLI tests exercise discovery, package requirements, checking, formatting and the
examples in feature-enabled/disabled configurations.

Run default and all-feature CLI/workspace configurations **sequentially**: their
integration tests share executable paths. A concurrent build with different
features can replace the executable being exercised by another test suite.
