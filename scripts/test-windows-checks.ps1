# Offline Windows smoke test. Use a throwaway workspace so --fix never touches the checkout.
#Requires -Version 7.3
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
$pwsh = Join-Path $PSHOME 'pwsh.exe'
$originalPath = $env:PATH
$originalTarget = $env:CARGO_TARGET_DIR
$originalOffline = $env:CARGO_NET_OFFLINE
$cargo = Split-Path (Get-Command cargo.exe).Source
$gitlink = git -C $PSScriptRoot rev-parse HEAD
if ($LASTEXITCODE) { throw 'Run this test in a Git checkout.' }
$fixture = [IO.Directory]::CreateTempSubdirectory('pulsar checks ')
$env:CARGO_NET_OFFLINE = 'true'
$env:CARGO_TARGET_DIR = Join-Path $fixture.FullName 'target'

function Assert-CheckResult($code, $pattern, [string[]]$command) {
    $lines = @(& $pwsh -NoProfile -File @command 2>&1)
    if ($LASTEXITCODE -ne $code -or ($lines -join "`n") -notmatch $pattern) {
        throw "Unexpected result from $command ($LASTEXITCODE) $lines"
    }
    if ($pattern.StartsWith('Missing ') -and $lines.Count -ne 1) {
        throw "Expected one line, got $lines"
    }
}

Push-Location $fixture.FullName
try {
    New-Item -ItemType Directory -Path scripts, owned/src, 'vendor crate/src' | Out-Null
    Copy-Item "$PSScriptRoot/fmt-check.ps1", "$PSScriptRoot/run-check.ps1" scripts
    Set-Content Cargo.toml "[workspace]`nmembers = ['owned', 'vendor crate']`nresolver = '2'"
    foreach ($dir in 'owned', 'vendor crate') {
        $name = $dir.Replace(' ', '_')
        Set-Content "$dir/Cargo.toml" "[package]`nname = '$name'`nversion = '0.1.0'`nedition = '2021'"
        Set-Content "$dir/src/lib.rs" 'pub fn value( )->u32{42}'
    }
    git init -q
    if ($LASTEXITCODE) { throw 'Cannot initialize test repository.' }
    git update-index --add --cacheinfo "160000,$gitlink,vendor crate"
    if ($LASTEXITCODE) { throw 'Cannot stage test gitlink.' }
    $owned = (Get-FileHash owned/src/lib.rs).Hash
    $vendor = (Get-FileHash 'vendor crate/src/lib.rs').Hash
    $fmt = @('scripts/fmt-check.ps1')
    Assert-CheckResult 1 'Diff in ' $fmt
    if ((Get-FileHash owned/src/lib.rs).Hash -ne $owned) { throw 'Check changed owned files.' }
    Assert-CheckResult 0 '1 Pulsar-Native packages' ($fmt + '-Fix')
    Assert-CheckResult 0 '1 Pulsar-Native packages' $fmt
    if ((Get-FileHash 'vendor crate/src/lib.rs').Hash -ne $vendor) { throw 'Submodule changed.' }

    Set-Content scripts/check_layers.py ''
    Set-Content scripts/style-check.py ''
    $arch = @('scripts/run-check.ps1', 'scripts/check_layers.py')
    $style = @('scripts/run-check.ps1', 'scripts/style-check.py', '--report')
    $env:PATH = ''
    Assert-CheckResult 1 'Missing cargo' $fmt
    Assert-CheckResult 1 'Missing cargo' $arch
    Assert-CheckResult 1 'Missing scripts' @('scripts/run-check.ps1', 'scripts/missing.py')
    $env:PATH = $cargo
    Assert-CheckResult 1 'Missing git' $fmt
    Assert-CheckResult 1 'Offline and no cached interpreter' $arch

    # Model Python 3.8-3.10, with a working style checker but no tomllib.
    Set-Content python.cmd @'
@echo off
if "%~3"=="import tomllib" goto missing
if "%~2"=="-c" goto success
echo check arguments %*
exit /b 5
:missing
exit /b 1
:success
exit /b 0
'@
    $env:PATH = "$($fixture.FullName);$cargo"
    Assert-CheckResult 5 'style-check.py.*--report' $style
    Assert-CheckResult 1 'Offline and no cached interpreter' $arch
    'Windows check smoke tests passed.'
} finally {
    Pop-Location
    $env:PATH = $originalPath
    $env:CARGO_TARGET_DIR = $originalTarget
    $env:CARGO_NET_OFFLINE = $originalOffline
    $fixture.Delete($true)
}
