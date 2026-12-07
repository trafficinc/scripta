# Validate native extensions on Ubuntu and Windows

Use this guide to validate the experimental native loader, ABI version 2, Rust SDK
and execution-scoped resources on each system. Run commands from the repository
root, using the same source revision on both machines. Commands build and test
locally; they do not publish anything.

## Validation status

The user confirmed completion of both platform validations on 2026-12-06.

| Platform | Native extension / SDK validation | Source |
| --- | --- | --- |
| Ubuntu Linux | Complete | User-reported successful local testing |
| Windows | Complete | User-reported successful local testing |

This records the user's completed runs. Exact tested revisions, OS/compiler
versions and command logs were not supplied with the confirmation; the baseline
table below describes the intended support targets. Release certification remains
subject to the separate native candidate audit described at the end of this guide.
Keep the procedures below for future regression validation.

## Target platforms

| System | Native target | Support baseline |
| --- | --- | --- |
| Ubuntu x86-64 | `x86_64-unknown-linux-gnu` | Ubuntu 22.04 |
| Windows x86-64 | `x86_64-pc-windows-msvc` | Windows Server 2022 |

Newer Ubuntu or Windows desktop results are useful: record the actual version.
They do not establish support for an untested baseline. WSL runs count as Linux
results; run the Windows steps in Windows itself. ARM machines and cross builds
do not establish native x86-64 support.

## Before starting

1. Copy or check out the same source on both machines, including
   `crates/scr-extension-ffi/src/sdk.rs`, `src/resources.rs` and
   `examples/digest.rs` within that crate. Do not validate an older release binary.
2. Read [repository guidance](../AGENTS.md) and
   [development guidelines](../DEVELOPMENT_GUIDELINES.md).
3. Use the toolchain in [rust-toolchain.toml](../rust-toolchain.toml), currently
   Rust 1.99.1. Install Rust through [rustup](https://rust-lang.org/tools/install/).
   Run `rustup show` in the repository to select/install its pinned toolchain.
4. Close other builds using this checkout. Keep sources unchanged during the run.
   Each procedure creates a fresh build/log directory under `target/` and runs
   checks sequentially. Keep that directory until the results have been reviewed.
5. Use a terminal session without personal `SCR_*` configuration/limit overrides
   or custom `RUSTFLAGS`, `CARGO_ENCODED_RUSTFLAGS`, `RUSTC` or `RUSTUP_TOOLCHAIN`
   overrides. Do not change the repository's Cargo configuration. The explicit
   Windows target preserves its static CRT flags.

Initial dependency downloads need network access. Integration tests subsequently
build SDK fixtures with `--offline`, so complete the fetch step first. Tests use
temporary configurations, local subprocesses and loopback services. No personal
`scripta.ini`, external database credentials or public HTTP endpoint is needed.
Some optional live-service tests are intentionally ignored; record those counts.

## Ubuntu: Bash

### Install prerequisites

On Ubuntu 22.04 x86-64, install the compiler and development dependencies. The
OpenSSL/libcurl packages support the workspace's optional all-feature build.

```bash
sudo apt-get update
sudo apt-get install -y build-essential binutils file pkg-config libssl-dev libcurl4-openssl-dev cmake git python3 curl ca-certificates
```

Install rustup if needed, reopen the terminal, then enter the repository root.
Use Bash for the following blocks. Keep the same session throughout.

### Prepare logs and confirm the host

```bash
set -euo pipefail
native_target=x86_64-unknown-linux-gnu
mkdir -p target/extension-validation
validation_root=$(mktemp -d "$PWD/target/extension-validation/ubuntu.XXXXXX")
export CARGO_TARGET_DIR="$validation_root/build"

run_check() {
    local name=$1
    shift
    local status=0
    echo "Starting $name (log: $validation_root/$name.log)"
    if "$@" > "$validation_root/$name.log" 2>&1; then
        status=0
    else
        status=$?
    fi
    cat "$validation_root/$name.log"
    printf '%s\t%s\n' "$name" "$status" >> "$validation_root/results.tsv"
    return "$status"
}

run_check revision git rev-parse HEAD
run_check working-tree git status --short
run_check os cat /etc/os-release
run_check kernel uname -a
run_check toolchain rustup show
run_check compiler rustc -vV
test "$(uname -m)" = x86_64
test "$(rustc -vV | sed -n 's/^host: //p')" = "$native_target"
run_check components rustup component add rustfmt clippy
run_check target rustup target add "$native_target"
run_check fetch cargo fetch --locked --target "$native_target"
run_check metadata cargo metadata --locked --format-version 1 --no-deps
```

An empty `working-tree.log` means the revision identifies all tracked source.
If it is not empty, preserve the patch and any untracked source files with your
results, or start with a clean checkout of the intended revision. Do not discard
changes to make validation pass. Logs appear after each command completes; a cold
build can take several minutes. In another terminal, `tail -f` a named log to see
progress. Stop at a nonzero status and retain its complete log.

### Run the checks

```bash
run_check sdk-host cargo test -p scr-extension-ffi -p scr-extension-host --locked --target "$native_target"
run_check cli-extensions cargo test -p scr-cli --test native_extensions --test global_config --test package_extensions --locked --target "$native_target"
run_check web-extensions cargo test -p scr-cli --test web_server native_ --locked --target "$native_target"
run_check format cargo fmt --all -- --check
run_check default-tests cargo test --workspace --locked --target "$native_target"
run_check all-feature-tests cargo test --workspace --all-features --locked --target "$native_target"
run_check clippy cargo clippy --workspace --all-targets --all-features --locked --target "$native_target" -- -D warnings
run_check examples cargo build -p scr-extension-ffi --examples --locked --target "$native_target"
run_check diff-check git diff --check
```

### Inspect the shared libraries

```bash
for example in greeting digest; do
    library="$CARGO_TARGET_DIR/$native_target/debug/examples/lib$example.so"
    run_check "$example-format" file "$library"
    run_check "$example-exports" nm -D --defined-only "$library"
    run_check "$example-dependencies" ldd -r "$library"
    run_check "$example-sha256" sha256sum "$library"
done
echo "Results: $validation_root"
```

Both files must be x86-64 ELF shared libraries and export
`scripta_extension_v2`. Inspect dependency logs for `not found` or unresolved
symbols; `ldd`'s exit code alone is insufficient. Inspect only libraries built
from this trusted checkout. Actual loading and calls are exercised by the tests.

## Windows: PowerShell

### Install prerequisites

Use native x64 Windows and install Git, Python 3, CMake and Rust's MSVC toolchain.
Install Visual Studio 2022 Build Tools with **Desktop development with C++**, the
x64 MSVC tools and a Windows SDK. Microsoft's
[command-line setup guide](https://learn.microsoft.com/en-us/cpp/build/building-on-the-command-line?view=msvc-170)
explains the required developer environment.

Open **x64 Native Tools Command Prompt for VS 2022**, then start `powershell`
inside it, or use Developer PowerShell configured for x64 host and target. These
blocks support Windows PowerShell 5.1 and PowerShell 7. Enter the repository root
with `Set-Location 'C:\path\to\scripta'`. Keep this session throughout. Do not run
these commands in WSL or Git Bash.

### Prepare logs and confirm the host

The helper records stdout and stderr separately, checks the process exit code,
and writes UTF-8 without a BOM. It avoids PowerShell pipeline error handling
hiding a failed native command. Output appears when each command completes.

```powershell
$ErrorActionPreference = 'Stop'
$NativeTarget = 'x86_64-pc-windows-msvc'
$Repo = (Get-Location).Path
$ValidationRoot = Join-Path $Repo ('target\extension-validation\windows-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $ValidationRoot -Force | Out-Null
$env:CARGO_TARGET_DIR = Join-Path $ValidationRoot 'build'
$Utf8 = New-Object System.Text.UTF8Encoding($false)

function Invoke-Check {
    param([string]$Name, [string]$Program, [string[]]$CommandArguments)
    Write-Host "Starting $Name (logs: $ValidationRoot)"
    $info = New-Object System.Diagnostics.ProcessStartInfo
    $info.FileName = (Get-Command $Program -CommandType Application).Source
    $info.WorkingDirectory = $Repo
    # Quote Windows CRT arguments, including paths containing spaces.
    $info.Arguments = (($CommandArguments | ForEach-Object {
        '"' + (($_ -replace '(\\*)"', '$1$1\"') -replace '(\\+)$', '$1$1') + '"'
    }) -join ' ')
    $info.UseShellExecute = $false
    $info.RedirectStandardOutput = $true
    $info.RedirectStandardError = $true
    $info.StandardOutputEncoding = $Utf8
    $info.StandardErrorEncoding = $Utf8
    $process = New-Object System.Diagnostics.Process
    $process.StartInfo = $info
    try {
        if (-not $process.Start()) { throw "Could not start $Program" }
        $stdoutTask = $process.StandardOutput.ReadToEndAsync()
        $stderrTask = $process.StandardError.ReadToEndAsync()
        $process.WaitForExit()
        $stdout = $stdoutTask.GetAwaiter().GetResult()
        $stderr = $stderrTask.GetAwaiter().GetResult()
        $code = $process.ExitCode
        [IO.File]::WriteAllText((Join-Path $ValidationRoot "$Name.stdout.log"), $stdout, $Utf8)
        [IO.File]::WriteAllText((Join-Path $ValidationRoot "$Name.stderr.log"), $stderr, $Utf8)
        [IO.File]::AppendAllText((Join-Path $ValidationRoot 'results.tsv'), "$Name`t$code`n", $Utf8)
        Write-Host $stdout
        Write-Host $stderr
        if ($code -ne 0) { throw "$Name failed with exit code $code; stop and retain its logs." }
    } finally {
        $process.Dispose()
    }
}

Get-Command cl.exe, link.exe, dumpbin.exe, git.exe, python.exe, cmake.exe | Select-Object Name, Source
if (-not [Environment]::Is64BitProcess) { throw 'Use 64-bit PowerShell.' }
$os = Get-CimInstance Win32_OperatingSystem
$os | Select-Object Caption, Version, BuildNumber, OSArchitecture | Format-List |
    Out-String | ForEach-Object { [IO.File]::WriteAllText((Join-Path $ValidationRoot 'os.log'), $_, $Utf8) }
if ((Get-CimInstance Win32_Processor | Select-Object -First 1).Architecture -ne 9) {
    throw 'Native x64 hardware is required for this validation.'
}
Invoke-Check revision git @('rev-parse', 'HEAD')
Invoke-Check working-tree git @('status', '--short')
Invoke-Check toolchain rustup @('show')
Invoke-Check compiler rustc @('-vV')
if (-not ((Get-Content (Join-Path $ValidationRoot 'compiler.stdout.log')) -contains "host: $NativeTarget")) {
    throw "Install/select the native $NativeTarget Rust toolchain."
}
Invoke-Check components rustup @('component', 'add', 'rustfmt', 'clippy')
Invoke-Check target rustup @('target', 'add', $NativeTarget)
Invoke-Check fetch cargo @('fetch', '--locked', '--target', $NativeTarget)
Invoke-Check metadata cargo @('metadata', '--locked', '--format-version', '1', '--no-deps')
```

Review `working-tree.stdout.log` using the same source-recording rule as Ubuntu.
Stop at any exception; do not paste the next block after a failed command. For
long builds, allow the helper to finish rather than starting another Cargo build.

### Run the checks

```powershell
Invoke-Check sdk-host cargo @('test', '-p', 'scr-extension-ffi', '-p', 'scr-extension-host', '--locked', '--target', $NativeTarget)
Invoke-Check cli-extensions cargo @('test', '-p', 'scr-cli', '--test', 'native_extensions', '--test', 'global_config', '--test', 'package_extensions', '--locked', '--target', $NativeTarget)
Invoke-Check web-extensions cargo @('test', '-p', 'scr-cli', '--test', 'web_server', 'native_', '--locked', '--target', $NativeTarget)
Invoke-Check format cargo @('fmt', '--all', '--', '--check')
Invoke-Check default-tests cargo @('test', '--workspace', '--locked', '--target', $NativeTarget)
Invoke-Check all-feature-tests cargo @('test', '--workspace', '--all-features', '--locked', '--target', $NativeTarget)
Invoke-Check clippy cargo @('clippy', '--workspace', '--all-targets', '--all-features', '--locked', '--target', $NativeTarget, '--', '-D', 'warnings')
Invoke-Check examples cargo @('build', '-p', 'scr-extension-ffi', '--examples', '--locked', '--target', $NativeTarget)
Invoke-Check diff-check git @('diff', '--check')
```

### Inspect the DLLs

```powershell
foreach ($example in @('greeting', 'digest')) {
    $library = Join-Path $env:CARGO_TARGET_DIR "$NativeTarget\debug\examples\$example.dll"
    Invoke-Check "$example-headers" dumpbin.exe @('/headers', $library)
    Invoke-Check "$example-exports" dumpbin.exe @('/exports', $library)
    Invoke-Check "$example-dependencies" dumpbin.exe @('/dependents', $library)
    $hash = Get-FileHash -Algorithm SHA256 $library
    [IO.File]::WriteAllText((Join-Path $ValidationRoot "$example-sha256.log"), ($hash | Format-List | Out-String), $Utf8)
}
Write-Host "Results: $ValidationRoot"
```

Both DLLs must report x64 machine type and export `scripta_extension_v2`.
Record their dependencies and investigate missing or unexpected non-system
libraries. The loader uses restricted Windows dependency lookup: dependencies
must be available through its permitted directories, including the extension's
own directory. Adding an arbitrary directory to `PATH` is not a loader fix.

## What a successful run proves

Every command must exit zero, with no failed tests or Clippy warnings. Inspect
the focused logs to confirm tests actually ran. `web-extensions` selects the
`native_` tests; a result with zero selected tests needs investigation.

The native CLI tests build the SDK examples as independent libraries, install
temporary manifests and INIs, and run both LF and CRLF configurations. They run
`fmt --check`, `check` and `run` on the shipped examples and assert these outputs:

```text
Welcome, Scripta!
Call 1
```

```text
ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad
Closed: true
```

Passing tests normally capture these outputs, so they need not appear verbatim
in the logs. Coverage also includes invalid manifests/settings, metadata commands
that never load code, isolated test/web workers, resource ownership and cleanup,
cancellation, and limits. Unix symlink coverage is platform-guarded. Preserve
ignored-test counts; do not enable live-service tests without disposable fixtures.

For a manual installed-extension walkthrough, use
[native extensions](native-extensions.md). INI schema 2, manifest schema 1 and ABI
version 2 are different version fields. Old ABI version 1 libraries must be rebuilt.

## Minimum Rust version check

Also validate Rust 1.85.0 if reporting MSRV compatibility. Install it with
`rustup toolchain install 1.85.0 --profile minimal --target TARGET`, replacing
`TARGET` with the native target above. Use a separate build directory, such as
`msrv-build` beside the main `build` directory. In a separate terminal configured
as above, set `RUSTUP_TOOLCHAIN=1.85.0` and `CARGO_TARGET_DIR` to that new directory
(Bash: `export NAME=value`; PowerShell: `$env:NAME = 'value'`). Keep the developer
tools environment on Windows. Record `rustc -vV`, then run:

```text
cargo test -p scr-extension-ffi -p scr-extension-host --locked --target TARGET
cargo check -p scr-extension-ffi --examples --locked --target TARGET
cargo check -p scr-cli --all-features --locked --target TARGET
```

Capture each command's output and exit code as above. This explicitly sets the
compiler inherited by child Cargo/rustc fixture builds. Do not run the main
validation against this override or mix its artifacts with the pinned toolchain.

## Results to return

Send a short report using this template, plus `results.tsv` and the relevant log
files. Keep evidence as local files; there is no need to build an evidence ZIP.
Do not include personal INIs, credentials or an environment-variable dump.

```text
Revision:
Working tree: clean / changes included with report
OS/version/build:
Architecture and Rust host:
Compiler version:
Focused SDK/host, CLI and web tests: passed / failed
Default workspace tests: passed / failed; ignored count
All-feature workspace tests: passed / failed; ignored count
Formatting / Clippy / diff check:
Library format / v2 export / dependencies / SHA-256:
Rust 1.85 checks: passed / failed / not run
First failing command and exit code, if any:
Log directory and any restrictions:
```

If a test cannot bind loopback sockets or launch subprocesses, report the actual
restriction and failure. Do not skip assertions or disable security software to
obtain a passing receipt. Retain earlier failed logs when retrying in a fresh run.

These checks establish development validation of native extensions on the tested
host. Full release support additionally requires dist-profile tests, dependency
inspection, archive verification and extracted-package smoke checks. Follow
[native candidate builds](development.md#native-candidate-builds) and
`scripts/validate_native.py` for that audit, with a fresh output directory. Do not
update compatibility claims or publish packages based only on this guide's debug
tests.
