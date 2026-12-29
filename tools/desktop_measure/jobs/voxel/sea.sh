#!/usr/bin/env bash
# sea.sh, inside timing.sh and gpu.sh, from slots/5 at 585d818f: editor_flight on the Earth planet as it is (A) and with the sea (B), flights low and coast.
# Vulkan in the order A B B A for each flight, then DirectX 12 once each. The window is never slowed down for being behind others.
B=/d/pulsar-builds; K=$B/kept/voxel-after; O=$B/results/voxel/sea; E="$(cygpath "$APPDATA")/PulsarEngine/editor"; L="$(cygpath "$APPDATA")/Pulsar/Pulsar_Engine/data/logs"; mkdir -p $O; cd $B/slots/5 || exit 1
case "$E" in $B/home-5/*) ;; *) echo "not the private home: $E"; exit 1 ;; esac
export PATH="$K:$(cygpath "$(rustc --print target-libdir)"):$PATH"
cp -p "$E/viewport.toml" "$E/viewport.toml.keep"; cp -p "$E/renderer.toml" "$E/renderer.toml.keep"; trap 'mv -f "$E/viewport.toml.keep" "$E/viewport.toml"; mv -f "$E/renderer.toml.keep" "$E/renderer.toml"' EXIT
sed -i '/^reduce_unfocused = /d; /^unfocused_fps = /d' "$E/viewport.toml"; printf 'reduce_unfocused = false\n' >> "$E/viewport.toml"
r() { # <api> <flight> <n> <A|B>
  local a=$1 f=$2 n=$3 s=$4 o=$O/$1-$2-$3-$4 g=$2; [ -e $o/ok ] && return; rm -rf "$o"; mkdir -p $o; [ $f = low ] || g=D:/pulsar-builds/incoming/earth-sea/coast.json
  sed -i "s/^backend_preference = .*/backend_preference = \"$a\"/" "$E/renderer.toml"; export WGPU_BACKEND=$a; touch $o/started; rm -f $B/projects/earth-sea/$s/voxel_planet/.pulsar/layout.json
  timeout -k 5 900 $K/editor_flight.exe --project D:/pulsar-builds/projects/earth-sea/$s/voxel_planet --out $(cygpath -m $o)/out --editor D:/pulsar-builds/kept/voxel-after/pulsar_engine.exe --flight $g > $o/flight.txt 2>&1; local e=$?
  for l in $(find "$L" -name engine.log -newer $o/started); do cp -p "$l" $o/engine.log; done
  [ $e = 0 ] && touch $o/ok; echo "$a $f $n $s: exit $e $(date +%T), log errors $(grep -c ' ERROR ' $o/engine.log), $(grep -hE 'fps|resolution|WARNING' $o/flight.txt | cut -c1-90 | tr '\n' ';' | cut -c1-500)"; }
grep -hv '^#' "$E/viewport.toml" "$E/renderer.toml" | tr '\n' ' '; echo
for f in low coast; do r vulkan $f 1 A; r vulkan $f 2 B; r vulkan $f 3 B; r vulkan $f 4 A; done; for f in low coast; do r dx12 $f 1 A; r dx12 $f 2 B; done; echo "sea done"
