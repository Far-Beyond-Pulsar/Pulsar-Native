#!/usr/bin/env bash
# The same as up.ps1.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
compose=(docker compose -f "$here/compose.yaml")

docker compose version >/dev/null 2>&1 || {
  echo "docker or its compose plugin is missing ('docker compose version' failed)." >&2; exit 1; }
docker info >/dev/null 2>&1 || { echo "Docker is not running." >&2; exit 1; }

# compose reads the env files even to build, so they must exist first.
touch "$here/cluster.env" "$here/sign.env"
"${compose[@]}" build net

if [ ! -s "$here/cluster.env" ]; then
  keys="$(docker run --rm pulsar-cluster:local nebula keygen)"
  (umask 077
   grep -v SIGN_SECRET <<<"$keys" > "$here/cluster.env"
   grep SIGN_SECRET <<<"$keys" > "$here/sign.env")
fi

"${compose[@]}" up -d
"${compose[@]}" run --rm publish
"${compose[@]}" run --rm --no-deps publish nebula status

echo
echo "The cluster is up, and in a browser at http://127.0.0.1:7481/ (also 7482 and 7483)."
echo "In the editor, open Editor Settings > Build Cluster:"
echo "  Coordinators: 127.0.0.1:7440,127.0.0.1:7441,127.0.0.1:7442"
echo "  Submit Key:   the NEBULA_SUBMIT_KEY line of $here/cluster.env"
echo "Stop it with: docker compose -f \"$here/compose.yaml\" down"
