# Windows equivalent of fmt-check.sh. Never pass an empty package list to
# cargo fmt, which would silently fall back to the workspace defaults.
param([switch]$Fix)
$ErrorActionPreference = 'Stop'
Set-Location (Split-Path -Parent $PSScriptRoot)

foreach ($tool in 'cargo', 'git') {
    if (!(Get-Command $tool -CommandType Application -ErrorAction SilentlyContinue)) {
        [Console]::Error.WriteLine("Missing $tool. Install it and add it to PATH.")
        exit 1
    }
}
$metadata = cargo metadata --no-deps --format-version 1
if ($LASTEXITCODE) { exit $LASTEXITCODE }
$workspace = $metadata | ConvertFrom-Json -AsHashtable -Depth 100
$links = git -c core.quotePath=false ls-files --stage
if ($LASTEXITCODE) { exit $LASTEXITCODE }
$submodules = @(foreach ($line in $links) {
    if ($line -match '^160000 .+\t(.+)$') { $Matches[1] + '/' }
})
if (!$submodules) {
    [Console]::Error.WriteLine('No submodules found in the Git index. Check the repository checkout.')
    exit 1
}

$packages = foreach ($package in $workspace.packages) {
    $path = [IO.Path]::GetRelativePath($workspace.workspace_root, $package.manifest_path).Replace('\', '/')
    if ($submodules.Where({ $path.StartsWith($_, [StringComparison]::OrdinalIgnoreCase) }, 'First')) {
        continue
    }
    '-p'
    $package.name
}
if (!$packages) {
    [Console]::Error.WriteLine('No Pulsar-Native packages found. Check the workspace manifest.')
    exit 1
}
Write-Host "rustfmt: $($packages.Count / 2) Pulsar-Native packages"
if (!$Fix) { $packages += '--check' }
cargo fmt @packages
exit $LASTEXITCODE
