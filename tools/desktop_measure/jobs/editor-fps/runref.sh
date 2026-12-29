#!/usr/bin/env bash
# runref.sh <phase>...: inside gpu.sh, from slots/2 (home-2). Starts kept/editor-fps-$JOB_KEPT with private settings and runs drive.py's phases. JOB_VULKAN=1: Vulkan, else DirectX 12. JOB_RT=1: ray queries.
J=/d/pulsar-builds/jobs/editor-fps; K=${JOB_KEPT:?}; V="$(cygpath "$APPDATA")/PulsarEngine/editor/viewport.toml"; R="$(dirname "$V")/renderer.toml"
case "$V" in /d/pulsar-builds/home-2/*) ;; *) echo "not the private home: $V"; exit 1 ;; esac
cp -p "$V" "$V.keep"; cp -p "$R" "$R.keep"; sed -i '/^reduce_unfocused = /d; /^unfocused_fps = /d' "$V"; printf 'reduce_unfocused = false\n' >> "$V"
A=dx12; [ -z "$JOB_VULKAN" ] || A=vulkan; sed -i "s/^backend_preference = .*/backend_preference = \"$A\"/" "$R"; export WGPU_BACKEND=$A
[ -z "$JOB_RT" ] || sed -i 's/^hardware_ray_queries = .*/hardware_ray_queries = true/' "$R"
grep -hv '^#' "$V" "$R"
export PATH="/d/pulsar-builds/kept/editor-fps-$K:$(cygpath "$(rustc --print target-libdir)"):$PATH" JOB_EXE="D:/pulsar-builds/kept/editor-fps-$K/pulsar_engine.exe" HELIO_SHADER_HOT_RELOAD=0 PULSAR_BACKGROUND_WINDOWS=1 PULSAR_MCP=1 PULSAR_MCP_PORT=47991 PULSAR_VIEWPORT_AMBIENT_FPS=0
W="$(cygpath "$JOB_PROJECT")/.pulsar/layout.json"; rm -f "$W"
python -I "$(cygpath -m $J/drive.py)" "$@"; rc=$?
[ -z "$JOB_SEED" ] || cp "$W" $J/layout-seed.json
rm -f "$W"; mv -f "$V.keep" "$V"; mv -f "$R.keep" "$R"; exit $rc
