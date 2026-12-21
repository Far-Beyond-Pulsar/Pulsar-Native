# Run the same Python checks as CI, including Helio's shared layer gate.
param([string]$Script)
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $false
if (!(Test-Path -LiteralPath $Script -PathType Leaf)) {
    [Console]::Error.WriteLine("Missing $Script. Run just submodule-init first.")
    exit 1
}

$style = (Split-Path -Leaf $Script) -eq 'style-check.py'
if (!$style -and !(Get-Command cargo -CommandType Application -ErrorAction SilentlyContinue)) {
    [Console]::Error.WriteLine('Missing cargo. Install Rust and add cargo to PATH.')
    exit 1
}
# The layer gate uses tomllib. The style check also runs on Python 3.8-3.10.
$probe = if ($style) { 'import sys; sys.exit(sys.version_info < (3, 8))' } else { 'import tomllib' }
$commands = Get-Command py, python, python3 -CommandType Application -ErrorAction SilentlyContinue
foreach ($cmd in $commands) {
    if ($cmd.Extension -notin '.exe', '.bat', '.cmd') { continue }
    if ($cmd.Source -like '*\Microsoft\WindowsApps\python*.exe') { continue }
    $flags = @()
    if ($cmd.Name -eq 'py.exe') { $flags += '-3' }
    & $cmd.Source @flags -I -c $probe *> $null
    if ($LASTEXITCODE -eq 0) {
        & $cmd.Source @flags -I $Script @args
        exit $LASTEXITCODE
    }
}

# No machine-wide install. Cache only the archive and verify it on every
# use before extracting to a private directory for this invocation.
# SHA-256 values from https://www.python.org/downloads/release/python-31411/
$version = '3.14.11'
$arch = switch ([Runtime.InteropServices.RuntimeInformation]::OSArchitecture) {
    'X64'   { 'amd64' }
    'Arm64' { 'arm64' }
    'X86'   { 'win32' }
}
$hashes = @{
    amd64 = '52b9775fe08eb7344068fb2ea161482cd78fdccbbe921603271cd60aaaec5964'
    arm64 = 'e3468b4af2bec7dd6390a271f347213b1a18658b0bf33a9d2b73554a2fba536e'
    win32 = 'f1543601436a99754e06c366269424551fe78fd204a17d08b159ff6e64ac0128'
}
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { 'target' }
$file = "python-$version-embed-$arch.zip"
$archive = Join-Path $target "tools/$file"
$temp = [IO.Directory]::CreateTempSubdirectory('pulsar-check-')
try {
    if (!$arch) { throw 'Unsupported CPU.' }
    if (!(Test-Path -LiteralPath $archive)) {
        if ($env:CARGO_NET_OFFLINE -in 'true', '1') { throw 'Offline and no cached interpreter.' }
        Write-Host "Downloading embedded Python $version from python.org to $archive"
        $download = Join-Path $temp.FullName $file
        Invoke-WebRequest "https://www.python.org/ftp/python/$version/$file" -OutFile $download
        if ((Get-FileHash -LiteralPath $download).Hash -ne $hashes[$arch]) { throw 'Invalid download checksum.' }
        New-Item -ItemType Directory -Force (Split-Path $archive) | Out-Null
        [IO.File]::Move($download, [IO.Path]::GetFullPath($archive, $PWD.Path), $true)
    }
    if ((Get-FileHash -LiteralPath $archive).Hash -ne $hashes[$arch]) {
        throw "Invalid checksum. Remove $archive and retry."
    }
    [IO.Compression.ZipFile]::ExtractToDirectory((Resolve-Path -LiteralPath $archive).Path, $temp.FullName)
    & (Join-Path $temp.FullName 'python.exe') -I $Script @args
    exit $LASTEXITCODE
} catch {
    [Console]::Error.WriteLine("Could not run embedded Python. $($_.Exception.Message) Install Python 3.11+ or run 'winget install Python.Python.3.14'.")
    exit 1
} finally {
    $temp.Delete($true)
}
