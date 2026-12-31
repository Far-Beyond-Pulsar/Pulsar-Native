#!/usr/bin/env bash
# One world on several servers, all on this machine: a gateway and a zone
# server for each strip of the ground across x. See "One world on several
# servers" in the multiplayer documentation.
#
#   scripts/local-zones.sh [options]
#     --server FILE    the server to run: a game's `<project>-server`.
#                      Default: the engine's own, built from this repository
#     --content DIR    what it serves; the server may write into it. Default:
#                      a folder with the engine's default level
#     --level LEVEL    a level in the content. Default: default.level
#     --zones N        how many zones, 2 to 8. Default: 2
#     --port PORT      where players connect. Default: 7777
#     --dir DIR        for the zones file, the secret, the worlds and the logs.
#                      Default: a new temporary directory
#     --seconds N      stop by itself after N seconds, and fail if a server
#                      ended before that
#
# The zones are 200 m wide and are cut at x = 0 and every 200 m from there.
set -euo pipefail
cd "$(git -C "$(dirname "$0")" rev-parse --show-toplevel)"

server= content= level=default.level zones=2 port=7777 dir= seconds=
while [ $# -gt 0 ]; do
  case $1 in
    --server) server=$2 ;;
    --content) content=$2 ;;
    --level) level=$2 ;;
    --zones) zones=$2 ;;
    --port) port=$2 ;;
    --dir) dir=$2 ;;
    --seconds) seconds=$2 ;;
    *) echo "unknown option: $1" >&2; exit 2 ;;
  esac
  shift 2
done
if ! [[ $zones =~ ^[2-8]$ ]]; then echo "--zones takes 2 to 8" >&2; exit 2; fi

if [ -z "$server" ]; then
  build=(cargo build -p pulsar_game -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features scenedb_impl/gpu)
  "${build[@]}" --lib
  "${build[@]}" --example local_server
  target=${CARGO_TARGET_DIR:-target}/debug
  server=$target/examples/local_server
  libraries="$(rustc --print target-libdir):$target:$target/deps"
  export LD_LIBRARY_PATH="$libraries:${LD_LIBRARY_PATH:-}"
  export DYLD_LIBRARY_PATH="$libraries:${DYLD_LIBRARY_PATH:-}"
fi

[ -n "$dir" ] || dir=$(mktemp -d)
mkdir -p "$dir"
if [ -z "$content" ]; then
  content=$dir/content
  mkdir -p "$content"
  cp "assets/$level" "$content/"
fi
(umask 077; od -An -tx1 -N24 /dev/urandom | tr -d ' \n' > "$dir/secret")

# Zone `z0` has all below x = 0, `z1` the next 200 m, and the last all beyond.
# They listen to each other on the ports after the players'.
map=""
for ((i = 0; i < zones; i++)); do
  map+="${map:+, }\"z$i\": \"127.0.0.1:$((port + 1 + i))\""
done
ground="\"z$((zones - 1))\""
for ((i = zones - 2; i >= 0; i--)); do
  ground="{ \"x\": $((i * 200)), \"below\": \"z$i\", \"above\": $ground }"
done
printf '{ "zones": { %s }, "ground": %s }\n' "$map" "$ground" > "$dir/zones.json"

pids=()
names=()
stop() {
  trap - EXIT INT TERM
  [ ${#pids[@]} -eq 0 ] || kill "${pids[@]}" 2>/dev/null || true
  wait 2>/dev/null || true
}
trap stop EXIT INT TERM

start() {
  local name=$1
  shift
  "$server" --content "$content" --zones "$dir/zones.json" --zone-secret-file "$dir/secret" \
    --log "$dir/$name.log" "$@" > "$dir/$name.out" 2>&1 &
  pids+=($!)
  names+=("$name")
}
for ((i = 0; i < zones; i++)); do
  start "z$i" --zone "z$i" --world "$dir/z$i.world" --level "$level"
done
start gateway --gateway 1 --port "$port"

echo "Players connect to 127.0.0.1:$port. Logs and worlds are in $dir. Ctrl+C stops."
ended=0
while [ "$ended" -eq 0 ]; do
  sleep 1
  for i in "${!pids[@]}"; do
    if ! kill -0 "${pids[$i]}" 2>/dev/null; then
      echo "${names[$i]} ended:" >&2
      tail -20 "$dir/${names[$i]}.out" >&2
      ended=1
    fi
  done
  if [ -n "$seconds" ] && [ "$SECONDS" -ge "$seconds" ]; then break; fi
done
exit "$ended"
