#!/usr/bin/env bash
# ab.sh, inside timing.sh and gpu.sh, from slots/5 (585d818f): the same engine with the old, the new and the reordered terrain. Vulkan.
# 1. voxel_flight, the terrain's own program (Earth preset, 1920x1080): A S B B S A; A and B fly over 300 km in 20 s, standing 60 m up, a fall and a slow landing; S (voxel ba36a3b) only the fall and the landing.
# 2. the editor (drive.py's phase voxel), A B B A.
B=/d/pulsar-builds; O=$B/results/voxel/ab; J=$B/jobs/editor-fps; E="$(cygpath "$APPDATA")/PulsarEngine/editor"; mkdir -p $O; cd $B/slots/5 || exit 1
case "$E" in $B/home-5/*) ;; *) echo "not the private home: $E"; exit 1 ;; esac
LIB=$(cygpath "$(rustc --print target-libdir)"); export WGPU_BACKEND=vulkan HELIO_SHADER_HOT_RELOAD=0; P0=$PATH
f() { # <n> <side> <name> <mode> <env...>
  local n=$1 s=$2 x=$3 m=$4 o=$O/flight-$3-$1-$2; shift 4; [ -e $o/ok ] && return; mkdir -p $o
  PATH="$B/kept/voxflight-$s:$LIB:$P0" timeout -k 5 1200 env "$@" HELIO_VOXEL_FLIGHT_PRESET=earth HELIO_VOXEL_FLIGHT_STRESS=$m HELIO_VOXEL_STRESS_SCOPES=1 HELIO_VOXEL_STRESS_SAMPLE=5 HELIO_VOXEL_CHUNKS_ENGINE=1 RUST_LOG=warn $B/kept/voxflight-$s/voxel_flight.exe "$(cygpath -m $o)" 1920 1080 > $o/log.txt 2>&1; local e=$?
  [ $e = 0 ] && touch $o/ok; echo "$x $n $s: exit $e $(date +%T) $(grep -hE 'CHUNKSTRESS.*(frames|recording)|CHUNKGATE' $o/log.txt | cut -c1-420)"; }
n=0; for s in after square before before square after; do n=$((n+1))
  [ $s = square ] || { f $n $s cross orbit HELIO_VOXEL_STRESS_ALTITUDE=12000 HELIO_VOXEL_STRESS_SPEED=15000 HELIO_VOXEL_FLIGHT_HOLD_SECONDS=20; f $n $s stand sway HELIO_VOXEL_FLIGHT_HOLD_SECONDS=15; }
  f $n $s fall descent HELIO_VOXEL_FLIGHT_HOLD_SECONDS=20; f $n $s land descent HELIO_VOXEL_FLIGHT_HOLD_SECONDS=60; done
cp -p "$E/viewport.toml" "$E/viewport.toml.keep"; cp -p "$E/renderer.toml" "$E/renderer.toml.keep"; trap 'mv -f "$E/viewport.toml.keep" "$E/viewport.toml"; mv -f "$E/renderer.toml.keep" "$E/renderer.toml"' EXIT
sed -i '/^reduce_unfocused = /d; /^unfocused_fps = /d' "$E/viewport.toml"; printf 'reduce_unfocused = false\n' >> "$E/viewport.toml"; sed -i 's/^backend_preference = .*/backend_preference = "vulkan"/' "$E/renderer.toml"
export JOB_PROJECT=D:/pulsar-builds/projects/voxel-ab/voxel_planet PULSAR_BACKGROUND_WINDOWS=1 PULSAR_MCP=1 PULSAR_MCP_PORT=47991 PULSAR_VIEWPORT_AMBIENT_FPS=0
n=0; for s in after before before after; do n=$((n+1)); o=$O/editor-$n-$s.txt; grep -q '== phase voxel' $o 2>/dev/null && grep -q 'editor closed, exit 0' $o && continue; rm -f $(cygpath "$JOB_PROJECT")/.pulsar/layout.json
  PATH="$B/kept/voxel-$s:$LIB:$P0" JOB_TAG=$s-$n JOB_EXE=D:/pulsar-builds/kept/voxel-$s/pulsar_engine.exe python -I "$(cygpath -m $J/drive.py)" voxel > $o 2>&1; echo "editor $n $s: exit $? $(date +%T)"; grep -hE 'OPEN|FLIGHT|GAPS|Traceback|Error' $o | cut -c1-420; done; echo "ab done"
