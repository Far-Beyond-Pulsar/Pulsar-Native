#!/usr/bin/env bash
# Compile each optional part of the engine on its own: a feature that only builds because another
# crate of the workspace turns something else on breaks here. CI runs it every night.
#
#   scripts/check-features.sh          check them all
#   scripts/check-features.sh --list   only print what would be checked
#
# Only what compiles on Linux is covered. DirectX 12 and Metal code is compiled by the Windows and
# macOS lanes of ci.yml, and OpenXR needs a headset to run.
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

# crate, then the features to check one at a time. Each crate is also checked with none.
matrix="
engine_fs remote p2p
engine_backend render editor-ui pie scenedb-inspector shader-hot-reload
pulsar_vr openxr
pulsar_world_store postgres
pulsar_game client postgres alloc-profile hot-reload
pulsar_std native script-natives
"

export PULSAR_SKIP_DIALOG_HELPER=1 AUTO_GENERATE_DOCS=false CARGO_PROFILE_DEV_DEBUG=0

failed=()
run() {
  local name="$1 ${2:-(no features)}"
  local args=(check --locked -p "$1" --no-default-features)
  if [ -n "${2:-}" ]; then args+=(--features "$2"); fi
  if [ "$list" = 1 ]; then
    echo "cargo ${args[*]}"
    return
  fi
  echo "== $name"
  cargo "${args[@]}" || failed+=("$name")
}

list=0
if [ "${1:-}" = --list ]; then list=1; fi
while read -r crate features; do
  [ -n "$crate" ] || continue
  run "$crate"
  for feature in $features; do run "$crate" "$feature"; done
done <<< "$matrix"

if [ "${#failed[@]}" -gt 0 ]; then
  echo "these do not compile on their own:" >&2
  printf '  %s\n' "${failed[@]}" >&2
  exit 1
fi
