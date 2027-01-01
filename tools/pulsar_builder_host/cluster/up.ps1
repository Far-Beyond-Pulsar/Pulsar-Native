# Builds the image, makes the keys the first time, starts the cluster and
# publishes the plugins. Run it again after an engine update.
#
#   powershell -ExecutionPolicy Bypass -File tools\pulsar_builder_host\cluster\up.ps1

# docker writes its progress to standard error, which must not stop the script.
$ErrorActionPreference = "Continue"
$here = $PSScriptRoot
$compose = @("-f", (Join-Path $here "compose.yaml"))
$cluster = Join-Path $here "cluster.env"
$sign = Join-Path $here "sign.env"

function Check($what) { if ($LASTEXITCODE -ne 0) { Write-Host "$what failed"; exit 1 } }

# compose reads the env files even to build, so they must exist first.
$fresh = -not (Test-Path $cluster)
if ($fresh) { New-Item -ItemType File -Force $cluster, $sign | Out-Null }
docker compose @compose build net; Check "the image build"

if ($fresh -or (Get-Item $cluster).Length -eq 0) {
    $keys = docker run --rm pulsar-cluster:local nebula keygen; Check "making keys"
    $keys | Where-Object { $_ -notmatch "SIGN_SECRET" } | Set-Content -Encoding ascii $cluster
    $keys | Where-Object { $_ -match "SIGN_SECRET" } | Set-Content -Encoding ascii $sign
}

docker compose @compose up -d; Check "starting the cluster"
docker compose @compose run --rm publish; Check "publishing the plugins"
docker compose @compose run --rm --no-deps publish nebula status

Write-Host ""
Write-Host "The cluster is up. In the editor, open Editor Settings > Build Cluster:"
Write-Host "  Coordinators: 127.0.0.1:7440,127.0.0.1:7441,127.0.0.1:7442"
Write-Host "  Submit Key:   the NEBULA_SUBMIT_KEY line of $cluster"
Write-Host "Stop it with: docker compose -f `"$(Join-Path $here 'compose.yaml')`" down"
