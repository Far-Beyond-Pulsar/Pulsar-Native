#!/usr/bin/env bash
# wake2.sh: the flight from inland out over the coast again, now after the land has loaded (the first one, wake.json, flew off before it was there). With sea3.sh's editor, on Vulkan: every 0.28 s, then 64 frames in a row around the moment the waves wake up.
B=/d/pulsar-builds; C=6225e7658; S=$B/results/voxel/sea3; Q=$B/projects/earth-sea3; mkdir -p $S; cd $B/slots/5 || exit 1; export B C S Q
sea() { K=$B/kept/voxel-sea3; E="$(cygpath "$APPDATA")/PulsarEngine/editor"; local L="$(cygpath "$APPDATA")/Pulsar/Pulsar_Engine/data/logs" a; case "$E" in $B/home-5/*) ;; *) echo "not the private home: $E"; return 1 ;; esac
  export PATH="$K:$(cygpath "$(rustc --print target-libdir)"):$PATH" HELIO_SHADER_HOT_RELOAD=0; cp -p "$E/viewport.toml" "$E/viewport.toml.keep"; cp -p "$E/renderer.toml" "$E/renderer.toml.keep"; trap 'mv -f "$E/viewport.toml.keep" "$E/viewport.toml"; mv -f "$E/renderer.toml.keep" "$E/renderer.toml"' EXIT
  sed -i '/^reduce_unfocused = /d; /^unfocused_fps = /d' "$E/viewport.toml"; printf 'reduce_unfocused = false\n' >> "$E/viewport.toml"
  r() { # <api> <flight> <n> <A|B>. A run that failed keeps its folder under another name.
    local a=$1 f=$2 n=$3 s=$4 o=$S/$1-$2-$3-$4 g=$2 l; [ -e $o/ok ] && return; [ ! -e $o ] || mv $o $o-failed-$(date +%H%M%S); mkdir -p $o; case $f in coast) g=D:/pulsar-builds/incoming/earth-sea/coast.json ;; warm|wake2|waking2) g=D:/pulsar-builds/jobs/voxel/$f.json ;; esac
    sed -i "s/^backend_preference = .*/backend_preference = \"$a\"/" "$E/renderer.toml"; export WGPU_BACKEND=$a; touch $o/started; rm -f "${Q:?}"/"${s:?}"/voxel_planet/.pulsar/layout.json
    timeout -k 5 1000 $K/editor_flight.exe --project D:/pulsar-builds/projects/earth-sea3/$s/voxel_planet --out $(cygpath -m $o)/out --editor D:/pulsar-builds/kept/voxel-sea3/pulsar_engine.exe --flight $g > $o/flight.txt 2>&1; local e=$?
    for l in $(find "$L" -name engine.log -newer $o/started); do cp -p "$l" $o/engine.log; done; [ $e = 0 ] && touch $o/ok
    echo "$a $f $n $s: exit $e $(date +%T), log errors $(grep -c ' ERROR ' $o/engine.log), $(grep -hE '\] fps|WARNING' $o/flight.txt | sed 's/.*fps/fps/' | cut -c1-60 | tr '\n' ';' | cut -c1-300)"; }
  r vulkan wake2 1 B; python -I $B/jobs/voxel/wakeat.py $(cygpath -m $S)/vulkan-wake2-1-B/out/voxel_planet/wake2/flight.json D:/pulsar-builds/jobs/voxel/wake2.json D:/pulsar-builds/jobs/voxel/waking2.json && r vulkan waking2 1 B; }
export -f sea; LOCK_SINCE="2026-12-29 03:05:03" bash $B/locks/gpu.sh dots bash -c sea 2>&1 | grep -v '^\[lock'; echo "wake done $(date +%T)"
