[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'

function Invoke-Checked {
    param([string]$Command, [string[]]$Arguments)

    & $Command @Arguments
    if ($LASTEXITCODE -ne 0) {
        throw "$Command exited with code $LASTEXITCODE."
    }
}

Push-Location (Join-Path $PSScriptRoot '..')
try {
    $scripta = (Get-Command scripta.exe -CommandType Application).Source
    $scr = (Get-Command scr.exe -CommandType Application).Source

    if ((Invoke-Checked git @('branch', '--show-current')) -ne 'main' -or
        (Invoke-Checked git @('status', '--porcelain', '--untracked-files=no'))) {
        throw 'Switch to main and save tracked changes before upgrading.'
    }

    Invoke-Checked git @('fetch', 'origin', 'main')
    Invoke-Checked git @('merge-base', '--is-ancestor', 'HEAD', 'FETCH_HEAD')
    Invoke-Checked git @('merge', '--ff-only', 'FETCH_HEAD')
    $revision = Invoke-Checked git @('rev-parse', 'HEAD')

    $target = 'x86_64-pc-windows-msvc'
    $buildDir = Join-Path (Get-Location).Path 'target'
    Invoke-Checked cargo @('build', '-p', 'scr-cli', '--profile', 'dist', '--locked',
        '--target', $target, '--target-dir', $buildDir)
    $output = Join-Path $buildDir "$target/dist"
    foreach ($destination in @($scripta, $scr)) {
        $source = Join-Path $output (Split-Path -Leaf $destination)
        Invoke-Checked $source @('version', '--verbose')
    }
    foreach ($destination in @($scripta, $scr)) {
        $source = Join-Path $output (Split-Path -Leaf $destination)
        Copy-Item -LiteralPath $source -Destination $destination -Force
        Invoke-Checked $destination @('version', '--verbose')
        Write-Host "Updated $destination from $revision"
    }
}
finally {
    Pop-Location
}
