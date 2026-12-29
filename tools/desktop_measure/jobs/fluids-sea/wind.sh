#!/usr/bin/env bash
# wind.sh <vulkan|dx12>: the sky, cable and absent plugin tests on one API, logs in wind-<api>. Through gpu.sh from slots/6
# Several of them ignore WGPU_BACKEND, so the DX12 run also hides the Vulkan drivers from the program (no test is changed).
S=/d/pulsar-builds/fluids-sea; K=$S/bin/after; W=$S/wind-$1; mkdir -p "$W"; export WGPU_BACKEND=$1
[ "$1" = dx12 ] && export VK_LOADER_DRIVERS_DISABLE='*'
unset HELIO_SHADER_FROM_DISK HELIO_SHADER_ROOT; export PATH="$K:$(cygpath "$(rustc --print target-libdir)"):$PATH"; R=/d/pulsar-builds/slots/6/plugins
for t in cloud_weather_gpu cloud_wind_gpu clouds_in_flight_gpu cloud_trace_gpu cloud_rays_gpu night_sky_gpu sky_ambient_chain_gpu sky_radiance_gpu demand_binding helio_pass_cables cable_meshes absent_plugins; do
  case $t in demand_binding|helio_pass_cables) d=$R/vendor/cables/feature;; cable_meshes|absent_plugins) d=$R/installed;; *) d=$R/vendor/sky/feature;; esac
  exe=$(ls "$K/$t"-*.exe) || { echo "$t: no program"; continue; }; cd "$d"; export CARGO_MANIFEST_DIR="$(cygpath -w "$d")"
  echo "$(cat "$K/commit.txt") $exe on $1, $(date '+%F %T')" > "$W/$t.log"
  pwsh -NoProfile -File "$S/probe.ps1" "$(basename "$exe" .exe)" "$W/$t.modules.txt" & probe=$!
  timeout 900 "$exe" --nocapture $([ $t = cloud_weather_gpu ] && echo --test-threads 1) >> "$W/$t.log" 2>&1; r=$?; echo "exit $r, $(date +%T)" >> "$W/$t.log"; kill $probe 2>/dev/null
  echo "== $t on $1: exit $r"; grep -E "^test .*(FAILED|ignored)|test result|panicked|kipping|cover: |kind: " "$W/$t.log"
done
