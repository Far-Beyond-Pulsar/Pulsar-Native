# Count clippy's warnings in Pulsar-Native's own crates and hold them to a ratchet (#2295).
#
# CI's clippy allows warnings so the run is not failed by the hundreds the submodules
# carry, which would also hide new warnings in this repository's crates. This reads the
# JSON messages of a clippy run, keeps the warnings whose package is not inside a
# submodule, lists them, writes a per-crate table to the job summary and compares the
# total with `architecture/clippy-warnings.txt`:
#   more than the baseline  fail (fix the new warning; never raise the number)
#   fewer                   pass, with a notice to lower the number
#   no number in the file   report only
#
#   pwsh scripts/clippy-warning-count.ps1 <clippy --message-format=json output>
param([Parameter(Mandatory = $true)] [string] $Messages)

$ErrorActionPreference = "Stop"
$root = (git rev-parse --show-toplevel).Trim().Replace('\', '/').TrimEnd('/')
$submodules = @(git config --file "$root/.gitmodules" --get-regexp '\.path$' | ForEach-Object { ($_ -split '\s+')[1] })

function Test-Owned([string] $manifest) {
    $relative = $manifest.Replace('\', '/')
    if ($relative.StartsWith("$root/", [StringComparison]::OrdinalIgnoreCase)) {
        $relative = $relative.Substring($root.Length + 1)
    }
    foreach ($submodule in $submodules) {
        if ($relative.StartsWith("$submodule/", [StringComparison]::OrdinalIgnoreCase)) { return $false }
    }
    return $true
}

# One warning per crate, file position and text: a lib and its bin can report the same one.
$seen = @{}
$warnings = New-Object System.Collections.Generic.List[object]
foreach ($line in Get-Content -LiteralPath $Messages) {
    if (-not $line.StartsWith('{')) { continue }
    $message = $line | ConvertFrom-Json
    if ($message.reason -ne 'compiler-message') { continue }
    $diagnostic = $message.message
    # A warning with no span is rustc's "N warnings emitted" summary, not a warning.
    if ($diagnostic.level -ne 'warning' -or @($diagnostic.spans).Count -eq 0) { continue }
    if (-not (Test-Owned $message.manifest_path)) { continue }
    $span = @($diagnostic.spans | Where-Object { $_.is_primary })[0]
    if (-not $span) { $span = @($diagnostic.spans)[0] }
    $crate = $message.target.name
    $key = "$crate|$($span.file_name)|$($span.line_start)|$($span.column_start)|$($diagnostic.message)"
    if ($seen.ContainsKey($key)) { continue }
    $seen[$key] = $true
    $warnings.Add([pscustomobject]@{ Crate = $crate; Rendered = $diagnostic.rendered })
}

$count = $warnings.Count
foreach ($warning in $warnings) { Write-Host $warning.Rendered }

$baselineFile = "$root/architecture/clippy-warnings.txt"
$baseline = $null
if (Test-Path -LiteralPath $baselineFile) {
    $number = Get-Content -LiteralPath $baselineFile | Where-Object { $_ -match '^\s*\d+\s*$' } | Select-Object -First 1
    if ($number) { $baseline = [int]$number.Trim() }
}

$summary = New-Object System.Collections.Generic.List[string]
$summary.Add("### Clippy warnings in Pulsar-Native's own crates: $count")
$summary.Add("")
if ($null -eq $baseline) {
    $summary.Add("No baseline in ``architecture/clippy-warnings.txt``: report only.")
} else {
    $summary.Add("Baseline: $baseline.")
}
if ($count -gt 0) {
    $summary.Add("")
    $summary.Add("| Crate | Warnings |")
    $summary.Add("|---|---|")
    $warnings | Group-Object Crate | Sort-Object @{ Expression = 'Count'; Descending = $true }, Name | ForEach-Object {
        $summary.Add("| ``$($_.Name)`` | $($_.Count) |")
    }
}
if ($env:GITHUB_STEP_SUMMARY) {
    $summary | Out-File -FilePath $env:GITHUB_STEP_SUMMARY -Append -Encoding utf8
}
$summary | ForEach-Object { Write-Host $_ }

if ($null -eq $baseline) {
    Write-Host "::warning::clippy: $count warnings in Pulsar-Native's own crates; architecture/clippy-warnings.txt has no baseline yet"
    exit 0
}
if ($count -gt $baseline) {
    Write-Host "::error::clippy: $count warnings in Pulsar-Native's own crates, more than the baseline $baseline. Fix the new ones; do not raise the number."
    exit 1
}
if ($count -lt $baseline) {
    Write-Host "::notice::clippy: $count warnings, below the baseline $baseline. Lower architecture/clippy-warnings.txt to $count."
}
exit 0
