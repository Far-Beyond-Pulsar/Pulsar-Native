# A build cluster of Windows programs on this machine, and a large build to give it:
# three coordinators and an agent. No Docker or WSL. The build is not faster than
# without them: it all runs on this machine's processors.
#
#   windows.ps1 start    build the programs, start them, and build and publish the
#                        plugins' builders for the agent (-NoPlugins leaves them out)
#   windows.ps1 check    build a few small libraries on the agent, in a minute or two
#   windows.ps1 build    build the editor from nothing on the agent, as `just build-linked` does
#   windows.ps1 stop     stop the coordinators and the agent
#
# With -Docker the coordinators are the containers that `up.ps1` made (run it once
# first), and -LinuxAgents also keeps the two Linux agents running.
param(
    [ValidateSet("start", "check", "build", "stop")] [string] $Action = "start",
    # One: agents on one machine would each keep their own copy of every file.
    [int] $Agents = 1,
    [switch] $Docker,
    # They cannot run Windows compiles, but copies of files are kept on them,
    # which writes each file to this disk again.
    [switch] $LinuxAgents,
    # Without them, cooking and packing run in the editor, not on the agent.
    [switch] $NoPlugins,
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

# Stop the programs whose ids `$file` holds, if they still are that program.
function Stop-Started($file, $name) {
    if (Test-Path $file) {
        foreach ($id in Get-Content $file) {
            $process = Get-Process -Id $id -ErrorAction SilentlyContinue |
                Where-Object { $_.ProcessName -eq $name }
            if ($process) { $process | Stop-Process -Force; $process | Wait-Process -Timeout 10 -ErrorAction SilentlyContinue }
        }
        Remove-Item $file
    }
}

function Start-Agent($i, [string[]] $extra) {
    $port = 7451 + $i
    $lanes = [Math]::Max(1, [int][Math]::Floor([Environment]::ProcessorCount / $Agents))
    $arguments = @(
        "--coordinator", $coordinators, "--name", "windows-$i",
        "--data-dir", "`"$(Join-Path $Work "a$i")`"", "--cpu-lanes", $lanes,
        "--blob-limit-mib", ($StoreGiB * 1024),
        "--blob-listen", "127.0.0.1:$port", "--advertise", "127.0.0.1:$port") + @($extra | Where-Object { $_ })
    (Start-Process (Join-Path $programs "nebula-agent.exe") -PassThru -WindowStyle Hidden `
        -RedirectStandardError (Join-Path $Work "agent-$i.log") -ArgumentList $arguments).Id
}

$coordinatorPids = Join-Path $Work "coordinators.pid"
if ($Action -eq "stop") {
    Stop-Started $pids "nebula-agent"
    Stop-Started $coordinatorPids "nebula-coordinator"
    Write-Host "the programs are stopped"
    exit 0
}

$envFile = Join-Path $PSScriptRoot "cluster.env"
$sign = Join-Path $PSScriptRoot "sign.env"
# The agents' compiler must be the build's.
$env:RUSTUP_TOOLCHAIN = (Select-String -Path (Join-Path $root "rust-toolchain.toml") -Pattern 'channel\s*=\s*"([^"]+)"').Matches[0].Groups[1].Value

function Read-Keys {
    if (-not (Test-Path $envFile)) { Write-Host "no cluster.env: run windows.ps1 start first"; exit 1 }
    foreach ($line in Get-Content $envFile) {
        if ($line -match "^(\w+)=(.+)$") { Set-Item "Env:$($Matches[1])" $Matches[2].Trim() }
    }
}

if ($Action -eq "start") {
    New-Item -ItemType Directory -Force $programs | Out-Null
    Stop-Started $pids "nebula-agent"
    Stop-Started $coordinatorPids "nebula-coordinator"
    # One space: no flags at all, so the programs do not need the engine's shared std.
    $env:RUSTFLAGS = " "
    $packages = @("-p", "nebula-agent", "-p", "nebula-rustc", "-p", "nebula-cli", "-p", "nebula-coordinator")
    cargo build --release --locked @packages `
        --manifest-path (Join-Path $root "crates\external\nebula\Cargo.toml") --target-dir (Join-Path $Work "nebula")
    Check "building the Windows programs"
    Remove-Item Env:RUSTFLAGS
    Copy-Item (Join-Path $Work "nebula\release\*.exe") $programs -Force
    $cli = Join-Path $programs "nebula-cli.exe"

    if ($Docker) {
        Read-Keys
        # `up`, not `start`: a changed setting in compose.yaml takes effect.
        docker compose -p pulsar-cluster -f (Join-Path $PSScriptRoot "compose.yaml") up -d --no-build
        Check "starting the containers"
        $env:PULSAR_WINDOWS_AGENTS = $Agents
        docker compose -p pulsar-cluster -f (Join-Path $PSScriptRoot "compose.yaml") up -d --no-deps windows-agents
        Check "passing the agents' ports to the containers"
    } else {
        if (-not (Test-Path $envFile) -or (Get-Item $envFile).Length -eq 0) {
            $made = & $cli keygen
            Check "making keys"
            $made | Where-Object { $_ -notmatch "SIGN_SECRET" } | Set-Content -Encoding ascii $envFile
            $made | Where-Object { $_ -match "SIGN_SECRET" } | Set-Content -Encoding ascii $sign
        }
        Read-Keys
        # The same settings as the containers' coordinators (compose.yaml).
        $env:NEBULA_PEERS = "1=127.0.0.1:7440,2=127.0.0.1:7441,3=127.0.0.1:7442"
        $env:NEBULA_HEARTBEAT_MS = "1000"
        $env:NEBULA_ELECTION_MIN_MS = "5000"
        $env:NEBULA_ELECTION_MAX_MS = "10000"
        $env:NEBULA_LOST_AFTER_MS = "20000"
        $running = foreach ($i in 1..3) {
            Start-Process (Join-Path $programs "nebula-coordinator.exe") -PassThru -WindowStyle Hidden `
                -RedirectStandardError (Join-Path $Work "coordinator-$i.log") -ArgumentList @(
                    "--id", $i, "--listen", "127.0.0.1:$(7439 + $i)", "--data-dir", "`"$(Join-Path $Work "c$i")`"",
                    "--web", "127.0.0.1:$(7480 + $i)")
        }
        $running.Id | Set-Content $coordinatorPids
        Start-Sleep 3
        if (@($running | Where-Object HasExited).Count) {
            Write-Host "a coordinator did not start; see $Work\coordinator-*.log (are the containers still up?)"
            exit 1
        }
    }

    (1..$Agents | ForEach-Object { Start-Agent $_ @() }) | Set-Content $pids
    Start-Sleep 12
    $env:NEBULA_COORDINATORS = $coordinators
    & $cli status

    if ($Docker) {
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
    } elseif (-not $NoPlugins) {
        # The program that runs every job other than a compile, and the plugins
        # it loads, built from this checkout, on the agent.
        $out = Join-Path $Work "host"
        $env:RUSTC_WRAPPER = Join-Path $programs "nebula-rustc.exe"
        $env:CARGO_TARGET_DIR = Join-Path $Work "host-target"
        $env:CARGO_INCREMENTAL = "0"
        Push-Location $root
        cargo run --release -p plugin_builder -- --release --no-host --out $out --with pulsar_builder_host
        $built = $LASTEXITCODE -eq 0
        Pop-Location
        Remove-Item Env:RUSTC_WRAPPER, Env:CARGO_TARGET_DIR, Env:CARGO_INCREMENTAL
        $hostProgram = Join-Path $out "pulsar_builder_host.exe"
        if ($built) {
            Copy-Item (Join-Path (rustc --print sysroot) "lib\rustlib\*\lib\std-*.dll") $out -Force
            & $hostProgram --plugin-dir (Join-Path $out "plugins\editor") --manifest (Join-Path $out "nebula")
            $built = $LASTEXITCODE -eq 0
        }
        if (-not $built) {
            Write-Host "the builders were not built: only compiles run on the agent"
        } else {
            # The first agent takes the builders' jobs, and the graphics card's.
            $extra = @("--host", "`"$hostProgram`"")
            $card = & nvidia-smi --query-gpu=name,memory.total --format=csv,noheader,nounits 2>$null |
                Select-Object -First 1
            if ($card -match "^(.+?),\s*(\d+)") { $extra += @("--gpu", "`"$($Matches[1]):$($Matches[2])`"") }
            Stop-Started $pids "nebula-agent"
            (1..$Agents | ForEach-Object { Start-Agent $_ $(if ($_ -eq 1) { $extra } else { @() }) }) | Set-Content $pids
            # A plugin's files are kept on agents, so nothing can be published
            # until the cluster has heard of one: try for a minute.
            foreach ($manifest in Get-ChildItem (Join-Path $out "nebula\*.json")) {
                foreach ($try in 1..30) {
                    & $cli plugins add $manifest.FullName --sign-key-file $sign
                    if ($LASTEXITCODE -eq 0) { break }
                    Start-Sleep 2
                }
                Check "publishing $($manifest.Name)"
            }
        }
    }
    Write-Host ""
    if (-not $Docker) { Write-Host "The cluster in a browser: http://127.0.0.1:7481/ (also 7482 and 7483)" }
    Write-Host "In the editor: Editor Settings > Build Cluster, coordinators $coordinators,"
    Write-Host "submit key the NEBULA_SUBMIT_KEY line of $envFile. Then: windows.ps1 check, and windows.ps1 build"
    exit 0
}

# check and build
$env:NEBULA_COORDINATORS = $coordinators
Read-Keys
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
