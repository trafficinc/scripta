# Unreleased changes

These notes describe changes after Scripta 0.3.0 for the next release.

## Security fixes

Dependency updates address upstream advisories affecting DNS processing, bundled
SQLite, PostgreSQL authentication and decoding, JSON parsing, date parsing, ZIP
processing, cache memory safety, and constant-time cryptographic operations.

| Component | Updated dependencies |
| --- | --- |
| DNS | hickory-proto and hickory-resolver 0.26.4 |
| SQLite | rusqlite 0.41.1 and libsqlite3-sys 0.39.1 |
| PostgreSQL | postgres-protocol 0.6.12 |
| JSON | serde_json 1.0.157 |
| Dates | time 0.3.55 |
| ZIP archives | zip 9.0.5 |
| MySQL and caching | mysql 28.0.4, mysql_common 0.37.3, and lru 0.18.5 |
| Cryptographic support | ctutils 0.4.9 |

The lockfile also replaces yanked Serde-family and pin-project-lite versions.
Audit the current lockfile with `cargo audit`; advisory databases change over time.
See [dependency security checks](../development.md#dependency-security-checks).

The unmaintained Chrono and rustls-pemfile dependencies have been removed.
Calendar primitives and RFC date parsing now use time; Jiff continues to provide
bundled timezone rules. A bounded strftime adapter and frozen compatibility
fixtures preserve the established date directives, extended UTC timestamp range,
historical offset formatting, and millisecond log timestamps. See
[dates](../standard-library.md#dates).

SMTP and PostgreSQL certificate parsing use supported Rustls PEM APIs. MySQL's
TLS backend changes as described below. Explicit MySQL CA validation rejects
malformed or empty certificate bundles before starting a worker, preventing
fallback to public roots when a configured CA file cannot be parsed. Failure
preserves the assignment destination and source file.

## Rust source compatibility

The minimum Rust version increases from **1.85 to 1.89** to support patched
dependencies. Source builds and embedding projects must use Rust 1.89 or newer.
The checkout continues to pin Rust **1.99.1** in `rust-toolchain.toml`; rustup
selects that toolchain when building from the repository root.

Running a prebuilt interpreter does not require Rust. See
[building from source](../../README.md#build-from-source).

## MySQL TLS and build requirements

The optional MySQL connector switches from Rustls to the supported **native-tls**
backend. TLS 1.2 is the minimum; certificate and hostname verification remain
enabled. Scripts cannot disable verification or fall back to plaintext.

| Platform | MySQL TLS backend |
| --- | --- |
| macOS Apple Silicon | Security Framework |
| Windows x86-64 | Schannel |
| Linux | OpenSSL |

Public certificate roots now come from the platform trust store. Configured
`tlsCaFile` certificates are added to those roots and continue to use bounded,
private snapshots. Review system trust configuration when migrating a MySQL host.

Linux source builds with `--features mysql` require **OpenSSL development
libraries and pkg-config**, in addition to Rust and the native C toolchain.
For Ubuntu/Debian prerequisites, see
[building MySQL support](../database-connectors.md#building-and-identifying-mysql-support).
macOS and Windows use their system TLS facilities.

MySQL remains opt-in. Standard SQLite-enabled platform packages do not include
the MySQL connector. HTTP, SMTP, and PostgreSQL retain their existing Rustls TLS
backends. See [database connectors](../database-connectors.md#dependencies).

## Release validation

Publication requires the existing native test and package checks on Ubuntu 22.04
x86-64, macOS 15 ARM64, and Windows Server 2022 x86-64, including dist-profile
tests, dependency inspection, archive verification, and extracted-package smoke
tests. A clean dependency audit does not replace these checks. See
[native candidate builds](../development.md#native-candidate-builds).
