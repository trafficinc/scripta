# Installation and uninstallation

## Choose a platform package

Select a release from [GitHub Releases](https://github.com/trafficinc/scripta/releases)
and choose the archive for your OS and architecture. Consult the
[platform baselines](compatibility.md) and the selected release's notes
for its tested environment.

Download your platform archive and `SHA256SUMS` from that same release.
Checksums cover the three platform archives. Validation reports, smoke results,
logs and internal manifests are retained with the build, not released.
The commands below require exactly one checksum entry for your archive and stop
before extraction if verification fails; other platform archives are not needed.

A checksum checks file integrity; obtain both the archive and checksums from a
trusted release source. Consult that release's notes for signing or notarization
details. Packages are not publisher-signed or notarized and do not include an
MSI, PKG, automatic updater, or privileged installer. Installation uses per-user
paths and ordinary archive tools.

The extracted directory contains the primary `scripta` executable, identical
compatibility `scr` command (`.exe` on Windows), LICENSE and dependency notices.
SQLite is compiled in; no separate SQLite installation is needed. Required OS
system libraries are supplied by the platform. Current packages need no additional
non-system runtime libraries. Docs, examples, playground files and validation
metadata are available in the source repository rather than the binary archive.
Only the executables need to be on PATH. Python, Node.js, PHP, Docker, Rust and
Cargo are not required to run local scripts; extraction/checksum utilities are
installation tools.

To try a script, save this as `hello.scripta` in your working directory:

```scripta
echo "Hello, Scripta!\n";
```

Then run `scripta run hello.scripta`. The optional `scr` executable is needed only
for existing commands or shebangs that use that name.

## Optional local browser playground

The playground application is a separate project and download. Its editor and
server are not included in Scripta source, builds, or normal interpreter archives.
The standalone playground download bundles its own interpreter and launcher.

For an existing Scripta installation, put the separately downloaded
`scr-playground` (`scr-playground.exe` on Windows) beside `scripta` or on PATH, then
run `scripta playground`. This uses your installed interpreter. You may instead set
`SCR_PLAYGROUND_BIN` to the companion executable's full path. The command never
downloads or installs the app automatically. Use `scripta playground --no-open` to
print the local URL without opening a browser. Delete the companion and remove
any PATH/environment entry to uninstall it.

## Linux x86-64

Run these commands beside the downloaded archive and `SHA256SUMS`. Replace
`REPLACE_WITH_RELEASE_VERSION` with the version in the archive filename:

```sh
release_version=REPLACE_WITH_RELEASE_VERSION
package="scripta-${release_version}-x86_64-unknown-linux-gnu"
archive="$package.tar.gz"
checksum_entry=$(awk -v archive="$archive" '
  $2 == archive && NF == 2 && length($1) == 64 && $1 !~ /[^0-9a-f]/ { print; found++ }
  END { if (found != 1) exit 1 }
' SHA256SUMS) || exit 1
printf '%s\n' "$checksum_entry" | sha256sum -c - || exit 1
tar -xzf "$archive"
mkdir -p "$HOME/.local/bin"
install -m 755 "$package/scripta" "$HOME/.local/bin/scripta"
export PATH="$HOME/.local/bin:$PATH"
scripta version --verbose
scripta --help
```

Add the PATH export to your shell startup file if needed. Check the glibc/platform
baseline in the matrix. Do not use the GNU/Linux artifact on musl/Alpine.

### Linux ARM64 from source

There is no prebuilt ARM64 Linux package. On a native ARM64 Linux host, follow
the [Linux source-build instructions](../README.md#linux), using the pinned Rust
toolchain and a native C compiler:

```sh
cargo build -p scr-cli --release --locked --target aarch64-unknown-linux-gnu
./target/aarch64-unknown-linux-gnu/release/scripta version --verbose
```

The default build includes SQLite. Source availability does not establish native
validation on a particular ARM64 distribution.

## macOS Apple Silicon (M-series)

Run beside the downloaded archive and `SHA256SUMS`, substituting its version:

```sh
release_version=REPLACE_WITH_RELEASE_VERSION
package="scripta-${release_version}-aarch64-apple-darwin"
archive="$package.tar.gz"
checksum_entry=$(awk -v archive="$archive" '
  $2 == archive && NF == 2 && length($1) == 64 && $1 !~ /[^0-9a-f]/ { print; found++ }
  END { if (found != 1) exit 1 }
' SHA256SUMS) || exit 1
printf '%s\n' "$checksum_entry" | shasum -a 256 -c - || exit 1
tar -xzf "$archive"
mkdir -p "$HOME/.local/bin"
install -m 755 "$package/scripta" "$HOME/.local/bin/scripta"
export PATH="$HOME/.local/bin:$PATH"
scripta version --verbose
scripta --help
```

A downloaded executable may require approval through macOS security settings.
Review its source and the release's signing/notarization details before approval.
Use the Apple Silicon archive for M-series Macs.

## Windows x86-64 (PowerShell)

Run beside the downloaded ZIP and `SHA256SUMS`, substituting its version:

```powershell
$releaseVersion = 'REPLACE_WITH_RELEASE_VERSION'
$package = "scripta-$releaseVersion-x86_64-pc-windows-msvc"
$archive = "$package.zip"
$pattern = '^[0-9a-f]{64}  ' + [regex]::Escape($archive) + '$'
$entries = @(Get-Content -LiteralPath 'SHA256SUMS' | Where-Object { $_ -cmatch $pattern })
if ($entries.Count -ne 1) { throw 'Expected one archive entry in SHA256SUMS' }
$expected = $entries[0].Substring(0, 64)
$actual = (Get-FileHash -Algorithm SHA256 $archive).Hash.ToLowerInvariant()
if ($actual -ne $expected) { throw 'Archive checksum mismatch' }
Expand-Archive -LiteralPath $archive -DestinationPath .
$install = Join-Path $env:LOCALAPPDATA 'Scripta\bin'
New-Item -ItemType Directory -Force $install | Out-Null
Copy-Item -LiteralPath (Join-Path $package 'scripta.exe') -Destination $install
$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
if (($userPath -split ';') -notcontains $install) {
    [Environment]::SetEnvironmentVariable('Path', "$install;$userPath", 'User')
}
$env:Path = "$install;$env:Path"
scripta version --verbose
scripta run (Join-Path $package 'examples\hello.scripta')
```

No administrator access or separate VC redistributable is expected: the release
uses the static MSVC CRT and audits imported DLLs. Review the release's signing
details if Windows displays reputation prompts. Copying the executable does not
install a service or registry file association.

## Build from source

The README includes separate [macOS, Linux, and Windows build instructions](../README.md#build-from-source)
with linker prerequisites, target selection, and commands to run the resulting executable.

A source build requires Rust 1.89 or newer and the native C linker/build tools.
Dependencies are downloaded during the build unless already cached; this is
separate from running an installed interpreter offline. Rustup honors
rust-toolchain.toml and installs the pinned release compiler/components.

For optional MySQL builds on Linux, also install OpenSSL development libraries
and pkg-config. macOS and Windows MySQL builds use system TLS facilities. See
[MySQL build prerequisites](database-connectors.md#building-and-identifying-mysql-support)
and the [unreleased security and compatibility changes](releases/unreleased.md).

```sh
# Native Unix build; use the actual host target from rustc -vV.
cargo test --workspace --locked
cargo build -p scr-cli --profile dist --locked
./target/dist/scripta version --verbose
```

For macOS distribution builds set `MACOSX_DEPLOYMENT_TARGET=15.0` as in the release
workflow. On Windows use an explicit target so host proc macros do not receive the
static CRT flag:

```powershell
cargo test --workspace --target x86_64-pc-windows-msvc --locked
cargo build -p scr-cli --profile dist --target x86_64-pc-windows-msvc --locked
.\target\x86_64-pc-windows-msvc\dist\scripta.exe version --verbose
```

Alternatively, `cargo install --path crates/scr-cli --locked` installs both `scripta` and `scr` into
Cargo's bin directory on Unix. On Windows, add
`--target x86_64-pc-windows-msvc` to that install command. This source-install
route requires build tools; downloaded
binary users do not need them.

## Uninstall

If you installed the optional compatibility command, remove its `scr`/`scr.exe`
file from the same installation directory too. Existing `.scr` source files do
not need renaming. The `.scta` shorthand is also accepted.

For the per-user Unix installation above:

```sh
rm "$HOME/.local/bin/scripta"
```

Remove only PATH entries you added if you no longer use that directory. Other
programs may share `.local/bin`; do not delete the directory or unrelated files.
Downloaded/extracted archives can be removed separately. User scripts, data,
backups, and log files are never automatically removed.

For the Windows per-user installation:

```powershell
$install = Join-Path $env:LOCALAPPDATA 'Scripta\bin'
Remove-Item -LiteralPath (Join-Path $install 'scripta.exe')
$userPath = [Environment]::GetEnvironmentVariable('Path', 'User')
$remaining = ($userPath -split ';' | Where-Object { $_ -and $_.TrimEnd('\') -ne $install.TrimEnd('\') }) -join ';'
[Environment]::SetEnvironmentVariable('Path', $remaining, 'User')
```

Open a new terminal to use the updated PATH. For a Cargo installation, use
`cargo uninstall scr-cli` instead. If you separately configured cron jobs or a
service for automation or `scripta serve`, stop and remove that configuration
through its scheduler or service manager. See
[service management](web-servers.md#deployment-and-service-management).

## Optional machine configuration and mail

No configuration file is needed to run ordinary scripts. A separate optional
scripta.ini can configure native machine services, beginning with Mail::send.
It is not project scripta.toml and is never auto-discovered beside a script or
executable. See [configuration](configuration.md) for exact Linux/macOS/Windows
paths, selection precedence, schema and sanitized `scripta config` inspection.

Unix email submission requires an existing configured sendmail-compatible program;
Scripta neither installs nor operates an MTA. Windows email submission requires an
existing SMTP relay. Direct SMTP has no authentication/OAuth in this version;
use an appropriately configured local relay when authentication is required.
Remote relays require verified TLS; plaintext is limited to explicit loopback
relay configuration. Queuing/retries depend on the chosen service. No new daemon,
background mail queue, credential store or separate Scripta runtime is installed.
