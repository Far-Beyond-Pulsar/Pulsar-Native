# Windows build agents for the local cluster, and a large build to give them.
# The agents are programs on this machine, not containers: they compile with this
# machine's Rust and processors, so the build is not faster than without them.
# Run `up.ps1` once first.
#
#   windows.ps1 start    build the agents, start the cluster and four of them
#   windows.ps1 build    build the editor from nothing on the agents
#   windows.ps1 stop     stop the agents (the containers keep running)
param(
    [ValidateSet("start", "build", "stop")] [string] $Action = "start",
    [int] $Agents = 4,
    # Short, because a compile keeps whole source paths below it.
    [string] $Work = (Join-Path (Split-Path -Qualifier $PSScriptRoot) "\nw")
)

$ErrorActionPreference = "Continue"
$root = (Resolve-Path (Join-Path $PSScriptRoot "..\..\..")).Path
$programs = Join-Path $Work "bin"
$pids = Join-Path $Work "agents.pid"
$coordinators = "127.0.0.1:7440,127.0.0.1:7441,127.0.0.1:7442"

function Check($what) { if ($LASTEXITCODE -ne 0) { Write-Host "$what failed"; exit 1 } }

function Stop-Agents {
    if (Test-Path $pids) {
        foreach ($id in Get-Content $pids) {
            Get-Process -Id $id -ErrorAction SilentlyContinue |
                Where-Object { $_.ProcessName -eq "nebula-agent" } | Stop-Process -Force
        }
        Remove-Item $pids
    }
}

if ($Action -eq "stop") { Stop-Agents; Write-Host "agents stopped"; exit 0 }

$envFile = Join-Path $PSScriptRoot "cluster.env"
if (-not (Test-Path $envFile)) { Write-Host "no cluster.env: run up.ps1 first"; exit 1 }
$keys = @{}
foreach ($line in Get-Content $envFile) {
    if ($line -match "^(\w+)=(.+)$") { $keys[$Matches[1]] = $Matches[2].Trim() }
}
# The agents' compiler must be the build's.
$env:RUSTUP_TOOLCHAIN = (Select-String -Path (Join-Path $root "rust-toolchain.toml") -Pattern 'channel\s*=\s*"([^"]+)"').Matches[0].Groups[1].Value

if ($Action -eq "start") {
    New-Item -ItemType Directory -Force $programs | Out-Null
    Stop-Agents
    # One space: no flags at all, so the programs do not need the engine's shared std.
    $env:RUSTFLAGS = " "
    cargo build --release --locked -p nebula-agent -p nebula-rustc -p nebula-cli `
        --manifest-path (Join-Path $root "crates\external\nebula\Cargo.toml") --target-dir (Join-Path $Work "nebula")
    Check "building the Windows programs"
    Remove-Item Env:RUSTFLAGS
    Copy-Item (Join-Path $Work "nebula\release\*.exe") $programs -Force

    docker compose -p pulsar-cluster start; Check "starting the containers"

    foreach ($name in "NEBULA_CLUSTER_KEY", "NEBULA_SUBMIT_KEY", "NEBULA_ADMIN_KEY") {
        Set-Item "Env:$name" $keys[$name]
    }
    $lanes = [Math]::Max(1, [int][Math]::Floor([Environment]::ProcessorCount / $Agents))
    $started = foreach ($i in 1..$Agents) {
        $port = 7451 + $i
        $agent = Start-Process (Join-Path $programs "nebula-agent.exe") -PassThru -WindowStyle Hidden `
            -RedirectStandardError (Join-Path $Work "agent-$i.log") -ArgumentList @(
                "--coordinator", $coordinators, "--name", "windows-$i",
                "--data-dir", (Join-Path $Work "a$i"), "--cpu-lanes", $lanes,
                "--blob-listen", "127.0.0.1:$port", "--advertise", "127.0.0.1:$port")
        $agent.Id
    }
    $started | Set-Content $pids
    Start-Sleep 8
    $env:NEBULA_COORDINATORS = $coordinators
    & (Join-Path $programs "nebula-cli.exe") status
    Write-Host ""
    Write-Host "Open the editor, then Tools > Nebula > Connect to Cluster > Build lanes. Then: windows.ps1 build"
    exit 0
}

# build
$env:NEBULA_COORDINATORS = $coordinators
$env:NEBULA_SUBMIT_KEY = $keys["NEBULA_SUBMIT_KEY"]
$env:RUSTC_WRAPPER = Join-Path $programs "nebula-rustc.exe"
if (-not (Test-Path $env:RUSTC_WRAPPER)) { Write-Host "run windows.ps1 start first"; exit 1 }
$log = Join-Path $Work "compiles.log"
$env:NEBULA_RUSTC_LOG = $log
# Send small crates too, and wait for a free lane rather than compile here.
$env:NEBULA_RUSTC_MIN_SOURCE_KB = "8"
$env:NEBULA_RUSTC_QUEUE_MS = "600000"
$env:CARGO_INCREMENTAL = "0"
$env:CARGO_PROFILE_DEV_DEBUG = "0"
$env:CARGO_TARGET_DIR = Join-Path $Work "target"
# From nothing, so that there is something to watch.
Remove-Item -Recurse -Force $env:CARGO_TARGET_DIR, $log -ErrorAction SilentlyContinue
$clock = [Diagnostics.Stopwatch]::StartNew()
Push-Location $root
cargo build -p pulsar_engine -j ([Environment]::ProcessorCount)
$status = $LASTEXITCODE
Pop-Location
$lines = @(Get-Content $log -ErrorAction SilentlyContinue)
Write-Host ("build ended with {0} after {1:n0} s: {2} compiles on the swarm, {3} remote failures redone here" -f
    $status, $clock.Elapsed.TotalSeconds,
    @($lines | Select-String "compiled on the cluster").Count,
    @($lines | Select-String "remote compile|did not succeed").Count)
exit $status
