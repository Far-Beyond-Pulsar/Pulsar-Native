# Windows build agents for the local cluster, and a large build to give them.
# The agents are programs on this machine, not containers: they compile with this
# machine's Rust and processors, so the build is not faster than without them.
# Run `up.ps1` once first.
#
#   windows.ps1 start    build the agents, start the cluster and one of them
#                        (-LinuxAgents also keeps the two Linux agents running)
#   windows.ps1 check    build a few small libraries on the agents, in a minute or two
#   windows.ps1 build    build the editor from nothing on the agents, as `just build-linked` does
#   windows.ps1 stop     stop the agents (the containers keep running)
param(
    [ValidateSet("start", "check", "build", "stop")] [string] $Action = "start",
    # One: agents on one machine would each keep their own copy of every file.
    [int] $Agents = 1,
    # They cannot run Windows compiles, but copies of files are kept on them,
    # which writes each file to this disk again.
    [switch] $LinuxAgents,
    # The most each agent keeps of the files builds read and make. Less than a
    # whole engine build needs, and files are removed while compiles wait for them.
    [int] $StoreGiB = 50,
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

    # `up`, not `start`: a changed setting in compose.yaml takes effect.
    docker compose -p pulsar-cluster -f (Join-Path $PSScriptRoot "compose.yaml") up -d --no-build
    Check "starting the containers"
    $env:PULSAR_WINDOWS_AGENTS = $Agents
    docker compose -p pulsar-cluster -f (Join-Path $PSScriptRoot "compose.yaml") up -d --no-deps windows-agents
    Check "passing the agents' ports to the containers"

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
                "--blob-limit-mib", ($StoreGiB * 1024),
                "--blob-listen", "127.0.0.1:$port", "--advertise", "127.0.0.1:$port")
        $agent.Id
    }
    $started | Set-Content $pids
    Start-Sleep 8
    $env:NEBULA_COORDINATORS = $coordinators
    & (Join-Path $programs "nebula-cli.exe") status
    # The containers must reach each agent too, through Docker's name for this machine.
    foreach ($i in 1..$Agents) {
        $port = 7451 + $i
        docker compose -p pulsar-cluster exec -T agent-cpu timeout 5 bash -c "exec 3<>/dev/tcp/host.docker.internal/$port"
        $word = if ($LASTEXITCODE -eq 0) { "reach" } else { "DO NOT reach" }
        Write-Host "the containers $word windows-$i (port $port)"
    }
    if (-not $LinuxAgents) {
        docker compose -p pulsar-cluster -f (Join-Path $PSScriptRoot "compose.yaml") stop agent-cpu agent-gpu
        Check "stopping the Linux agents"
    }
    Write-Host ""
    Write-Host "Open the editor, then Tools > Nebula > Connect to Cluster > Build lanes. Then: windows.ps1 check, and windows.ps1 build"
    exit 0
}

# check and build
$env:NEBULA_COORDINATORS = $coordinators
$env:NEBULA_SUBMIT_KEY = $keys["NEBULA_SUBMIT_KEY"]
$env:RUSTC_WRAPPER = Join-Path $programs "nebula-rustc.exe"
if (-not (Test-Path $env:RUSTC_WRAPPER)) { Write-Host "run windows.ps1 start first"; exit 1 }
$log = Join-Path $Work "compiles.log"
$env:NEBULA_RUSTC_LOG = $log
# One JSON line for each compile: where it ran, and why if it ran here.
$report = Join-Path $Work "report.jsonl"
$env:NEBULA_RUSTC_REPORT = $report
$env:CARGO_INCREMENTAL = "0"
$env:CARGO_PROFILE_DEV_DEBUG = "0"
$env:CARGO_TARGET_DIR = Join-Path $Work "target"
$source = $root
# What `just build-linked` builds: the editor does not start without the libraries.
$what = @("-p", "pulsar_engine", "-p", "profiling_impl", "-p", "scenedb_impl", "-p", "pulsar_workspace_hack",
    "--features", "pulsar_engine/link-plugins,scenedb_impl/gpu")
if ($Action -eq "check") {
    # A few libraries with dependencies and build scripts, outside the engine.
    $source = Join-Path $Work "check"
    New-Item -ItemType Directory -Force (Join-Path $source "src") | Out-Null
    Set-Content (Join-Path $source "src\lib.rs") ""
    Set-Content (Join-Path $source "Cargo.toml") @(
        '[package]', 'name = "swarm_check"', 'version = "0.0.0"', 'edition = "2021"', '',
        '[dependencies]', 'crc32fast = "1"', 'getrandom = "0.3"', 'hashbrown = "0.15"', 'parking_lot = "0.12"', '',
        '[workspace]')
    $what = @()
    $env:CARGO_TARGET_DIR = Join-Path $Work "check-target"
}
# From nothing, so that there is something to watch.
Remove-Item -Recurse -Force $env:CARGO_TARGET_DIR, $log, $report -ErrorAction SilentlyContinue
$clock = [Diagnostics.Stopwatch]::StartNew()
Push-Location $source
# Release: a debug editor does not link on Windows (LNK1189, too many objects).
cargo build --release @what -j ([Environment]::ProcessorCount)
$status = $LASTEXITCODE
Pop-Location
if ($status -eq 0 -and $Action -eq "build") {
    # The editor's libraries share Rust's std, which has to be beside them.
    Copy-Item (Join-Path (rustc --print sysroot) "lib\rustlib\*\lib\std-*.dll") (Join-Path $env:CARGO_TARGET_DIR "release") -Force
}
$lines = @(Get-Content $log -ErrorAction SilentlyContinue)
Write-Host ("$Action ended with {0} after {1:n0} s: {2} compiles on the swarm, {3} compiled here" -f
    $status, $clock.Elapsed.TotalSeconds,
    @($lines | Select-String "compiled on the cluster").Count,
    @($lines | Select-String "compiling here" | Select-String -NotMatch "a query").Count)
exit $status
