#!/usr/bin/env bash
# run.sh <before|after> <test program> <vulkan|dx12> <dump folder> <log name> [test names...]   started through gpu.sh from slots/6
S=/d/pulsar-builds/fluids-sea; K=$S/bin/$1; exe=$(ls "$K/$2"-*.exe); export WGPU_BACKEND=$3; mkdir -p "$S/$4"; export SCREEN_DUMP_DIR="D:/pulsar-builds/fluids-sea/$4"; log=$S/logs/$5.log; shift 5
unset HELIO_SHADER_FROM_DISK HELIO_SHADER_ROOT
if [ -n "$SHADERS" ]; then export HELIO_SHADER_FROM_DISK=1 HELIO_SHADER_ROOT="$SHADERS"; else export HELIO_SHADER_HOT_RELOAD=0; fi
export PATH="$K:$(cygpath "$(rustc --print target-libdir)"):$PATH"
cd /d/pulsar-builds/slots/6/plugins/installed && export CARGO_MANIFEST_DIR='D:\pulsar-builds\slots\6\plugins\installed'
echo "$(cat "$K/commit.txt" | tr "\n" " ") $exe $* on $WGPU_BACKEND, $(date '+%F %T')" > "$log"
[ -z "$RUN_IGNORED" ] || set -- "$@" --ignored
[ $# = 0 ] || set -- --exact "$@"
[ -z "$RUN_THREADS" ] || set -- "$@" --test-threads $RUN_THREADS
pwsh -NoProfile -File "$S/probe.ps1" "$(basename "$exe" .exe)" "${log%.log}.modules.txt" & probe=$!
timeout ${RUN_LIMIT:-1500} "$exe" --nocapture "$@" >> "$log" 2>&1; r=$?; echo "exit $r, $(date '+%T')" >> "$log"
kill $probe 2>/dev/null; cat "${log%.log}.modules.txt" 2>/dev/null
grep -E "^test |test result|has water|covers|panicked|skipping|^exit" "$log"; exit 0
