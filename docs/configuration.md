# Machine configuration and native extensions

Ordinary scripts need no configuration: `scripta run app.scripta` still works.
The optional **scripta.ini** supplies immutable native host settings. It is separate
from project **scripta.toml**, dependency graphs, extension requirements and lockfiles.
Schema version 1 configures compiled mail APIs. Schema version 2 additionally enables
explicitly installed, trusted in-process libraries. Neither version installs
extensions or grants script permissions; native libraries themselves have host
process privileges. See [native extensions](native-extensions.md) for the trust contract.

## Selection and inspection

Exactly one file is selected, without merging:

1. A leading `--config=<file>` before the command.
2. `SCR_CONFIG` in the invoking environment.
3. The standard per-user path below.

| Platform | Default file |
| --- | --- |
| Linux and other Unix except macOS | `$XDG_CONFIG_HOME/scripta/scripta.ini` when XDG_CONFIG_HOME is set; otherwise `$HOME/.config/scripta/scripta.ini` |
| macOS | `$HOME/Library/Application Support/Scripta/scripta.ini` |
| Windows | `%APPDATA%\Scripta\scripta.ini` |

The base environment directory must be absolute. If its environment variables are
unavailable, there is no default file. An absent default file is fine. An explicit
or SCR_CONFIG-selected missing file, unreadable existing file, non-regular file,
symlink, invalid UTF-8, oversized input, malformed syntax or invalid setting is an
error. There is no fallback from a selected bad file. Configuration is never sought
in the working directory, script directory, project ancestors or executable directory.
Relative explicit/SCR_CONFIG selections resolve against the invoking directory.

```sh
scripta config
scripta --config=/absolute/path/scripta.ini config
scripta --config=./machine.ini run app.scripta
scripta --config=./machine.ini test
scripta --config=./machine.ini serve app.scripta --port 8080
```

`config` prints JSON with the selected path, whether it exists, schema version,
configured extension identities, transport, numeric limits and booleans indicating configured sender/host/path/CA.
It prints neither sender addresses, SMTP host, executable path, CA contents nor
configuration values verbatim. Paths in JSON are escaped. It validates settings
without connecting to a relay or sending email. This includes CA parsing.
Errors are fixed diagnostics without input contents or OS error details.
The existing **post-entry** `serve app.scripta --config server.toml` remains the
separate web-server configuration option. Arguments after a run/shorthand script
path remain script arguments, including `--config=...`.

The CLI reads the bounded INI file once at startup, including for checking,
formatting and package commands. Test cases and web request/watch/recycled workers
receive the parent's immutable typed mail settings, captured CA data, and resolved
native extension snapshots;
they do not rediscover INI, CA or extension manifest files. Workers verify library
hashes before loading. Inspection, checking, formatting and package commands use
manifest metadata without opening libraries. Restart the supervisor to change settings.
Embedding APIs do not read global files: pass `StdlibOptions.mail` explicitly.

## Schema version 1

Files are UTF-8, at most **65,536 bytes**, with LF or CRLF endings. A BOM and bare
CR/control characters are errors; horizontal tabs are allowed in INI syntax.
The shared parser used by `Ini::parse` also handles this file. Full-line `#` and `;`
comments and surrounding horizontal whitespace are supported. Values are literal
strings: no quotes, escapes, inline comments, continuation lines, includes, tilde
expansion, environment interpolation or credential references. `${NAME}` is rejected;
path settings additionally reject `$` and `%` references. Set concrete paths instead.

Names are case-sensitive. Duplicate sections/keys, unknown sections/keys and keys
outside the sections below are errors. `[scripta] schema_version=1` is mandatory
for every version 1 file. In version 1, only `[extension.mail]` is defined. Future
compiled consumers must define and validate their own namespace before it can be used; unknown extension sections never load code.
Booleans are exactly `true` or `false`; integers are unsigned decimal digits without
signs, underscores or fractions. There is no automatic INI type coercion.
Relative paths resolve against the configuration file's directory.

| Section/key | Default | Accepted value / hard limit |
| --- | --- | --- |
| scripta.schema_version | required | `1` |
| extension.mail.transport | `disabled` | `disabled`, `sendmail`, `smtp`; sendmail is unavailable on Windows |
| extension.mail.sendmail_executable | unset | Absolute or file-relative executable path; required for sendmail; invoked directly |
| extension.mail.sendmail_verbose | `false` | Boolean; true adds the sole optional fixed argument `-v` |
| extension.mail.smtp_host | unset | ASCII hostname or unbracketed IP, at most 253 bytes; required for SMTP; no URL, credentials or embedded port |
| extension.mail.smtp_port | `25` | 1–65535 |
| extension.mail.smtp_tls | `starttls` | `plain` (loopback host/localhost only), `starttls` (required), `tls` (implicit) |
| extension.mail.smtp_ca_file | unset | Regular, non-symlink PEM CA file, at most 262,144 bytes; captured at startup and added to WebPKI roots |
| extension.mail.default_sender | unset | One bare ASCII email address; used only when message.from is absent |
| extension.mail.timeout_ms | `30000` | 1–300000; includes preparation and submission |
| extension.mail.max_recipients | `100` | 1–1000, total to+cc+bcc; replyTo separately uses this ceiling |
| extension.mail.max_attachments | `16` | 0–128 |
| extension.mail.max_header_bytes | `8192` | 1–65536; aggregate supplied header metadata, plus actual encoded top-level headers |
| extension.mail.max_attachment_bytes | `4194304` | 0–67108864; aggregate raw file and byte attachment data |
| extension.mail.max_message_bytes | `8388608` | 1–134217728; final encoded MIME bytes |
| extension.mail.max_output_bytes | `65536` | 0–1048576; combined sendmail output / bounded SMTP receive budget |

All settings are validated even when their transport is inactive. Script options
cannot select a transport, executable, relay, CA or fixed arguments, or raise any
host ceiling. Existing filesystem/process/network policies and runtime limits
still apply. Sendmail additionally intersects the embedding ProcessConfig timeout,
input and output ceilings (CLI process stdin ceiling: 8 MiB). SMTP buffering is
bounded, not streaming; nested invocation inside an active Tokio runtime is rejected
with MAIL_ASYNC_CONTEXT. Embedders should call synchronous Scripta on a blocking
interpreter thread, as the CLI workers do.

## Unix submission

Install/configure an existing local MTA or sendmail-compatible relay client yourself.
For example, install [mail-unix.ini](../examples/mail-unix.ini) at the default path,
or select it explicitly after adapting its executable and sender:

```ini
[scripta]
schema_version=1
[extension.mail]
transport=sendmail
sendmail_executable=/usr/sbin/sendmail
default_sender=sender@example.invalid
```

The required compatible invocation is `EXECUTABLE [-v] -i -f SENDER -- RECIPIENT...`.
The host-selected executable receives literal argv; no shell is invoked. The
recipient separator `--` is required, including for recipients beginning with `-`.
MIME goes through stdin, closed at EOF. `-i` must disable dot-line termination;
message dot lines are not transport commands. `-t`, arbitrary raw arguments and
message-controlled executables are unsupported. Ensure your chosen implementation
supports these arguments. The process group is owned, bounded and reaped on errors,
timeout and cancellation. Captured output is never included in MailError.

Exit zero means the program accepted submission. It does **not** promise durable
queuing, retries or inbox delivery. Those depend on the configured local service.
A nonzero exit is a transport rejection. A timeout or lost process result can be
uncertain: the service may already have accepted the message. Do not blindly retry.

## Windows SMTP relay (also available for explicit Unix relay configurations)

Scripta speaks to a configured existing relay. A trusted local relay can use:

```ini
[scripta]
schema_version=1
[extension.mail]
transport=smtp
smtp_host=127.0.0.1
smtp_port=25
smtp_tls=plain
default_sender=sender@example.invalid
```

See [mail-windows.ini](../examples/mail-windows.ini). Remote relays require verified
TLS: use `smtp_tls=starttls` with the relay's submission port, or `smtp_tls=tls`
with its implicit-TLS port. Set the port explicitly for your service. STARTTLS is
mandatory when selected, and EHLO is repeated after upgrading. Hostname/IP and
certificate verification are always enabled. There is no certificate bypass or
plaintext downgrade. A private CA may be configured with smtp_ca_file.

Version 1 implements **no SMTP authentication, passwords, OAuth, durable queue or
retry scheduler**. PHP-style direct SMTP does not supply authentication automatically.
If authentication is needed, configure a suitable local relay to handle it, then
point Scripta at that relay. Credentials do not belong in scripta.ini.

All recipients must be accepted before any DATA is sent; one rejection aborts the
transaction. A positive final SMTP response confirms acceptance by the next relay.
A rejection is distinguished from an uncertain connection loss after message data
starts. There are no automatic submission retries, especially after uncertainty.
Async DNS, socket/TLS operations and DATA I/O share a deadline and cancellation.
No pooled connection or detached submission task survives the call. SMTP response
budgets also cap TLS wire reads, so unusually large handshakes may hit the ceiling.

## Schema version 2: installed native extensions

Version 2 accepts version 1 mail settings and these additional sections:

```ini
[scripta]
schema_version=2

[extensions]
directory=/opt/scripta/extensions
load.greeting=greeting/extension.toml

[extension.greeting]
prefix=Welcome
```

`directory` is absolute or relative to the selected INI file. Each `load.<name>`
explicitly enables one installed manifest relative to that directory. Names begin
with a lowercase ASCII letter and contain up to 64 lowercase ASCII letters,
digits or underscores. `mail` is reserved. Settings sections alone never enable
loading; settings for unloaded/unknown extensions are errors. All listed extensions
are required. Missing files, duplicate identities/libraries, incompatible metadata,
symbol collisions, invalid settings or initialization failures prevent execution.

Up to 64 libraries may be enabled. Manifests are strict UTF-8 TOML, at most 65,536
bytes each. Their library paths must remain inside their installation directories.
Absolute manifest/library entries, parent traversal and symlinks inside the
extension directory are rejected. The configured directory itself cannot be a
symlink. Resolved snapshot JSON is capped at 1 MiB; each library is at most 64 MiB
and is fingerprinted with SHA-256. Do not change installed binaries or their
native dependencies while a host is running; restart after upgrades. Fingerprints
check captured artifact identity, not publisher authenticity or native-code safety.

Setting names are case-sensitive and contain 1–64 ASCII letters, digits or
underscores, starting with a letter. CamelCase names such as `maxInputBytes` and
`maxOutputBytes` are accepted in manifests and INI settings sections; INI keys
must match the manifest spelling exactly. Extension IDs retain the lowercase rules
above.

Settings have manifest-declared string, integer or boolean types with validated
defaults. Strings are literal INI values capped by the declared UTF-8 byte length
(up to 4096). Integers use decimal digits with an optional leading minus; they must
fit i64 and the declared inclusive bounds. Booleans are exactly true or false.
Unknown keys are errors. Inspection omits settings values, including defaults.

`scripta extensions`, `extensions list` and `extensions verify` print JSON containing
compiled/configured identities, versions and capabilities; configured entries also
show target, ABI and captured hash. These commands validate metadata and fingerprint
files without opening libraries. `version --verbose` includes configured identities.
Checking uses manifest signatures without proving that the executable library will
load successfully. Formatting, help, discovery and package management also load no
extension code. Project requirements can require already configured extensions but
cannot enable, download or install native code.

See [the Rust greeting walkthrough](native-extensions.md#build-and-enable-the-rust-example).

The current experimental binary ABI is version 2; manifest abi_version must be 2.
This is independent of INI schema_version=2 and manifest schema_version=1.
Resource function signatures use the literal type resource. Resource values are
not valid configuration settings. See [SDK and resource ownership](native-extensions.md#opaque-resources-and-execution-cleanup).
