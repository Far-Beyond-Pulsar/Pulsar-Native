#!/usr/bin/env bash
# pics.sh: the bar with see-through glass, 960x540, DirectX 12, camera standing, no upscaling (HELIO_TSR=native). Each run takes its own place at the card.
B=/d/pulsar-builds; O=$B/results/glass; LD=$(cygpath "$(rustc --print target-libdir)"); export B O LD HELIO_SHADER_HOT_RELOAD=0 RUST_LOG=info WGPU_BACKEND=dx12 HELIO_WINDOW_WIDTH=960 HELIO_WINDOW_HEIGHT=540 HELIO_CAPTURE_FRAMES=1 HELIO_TSR=native HELIO_STAND_AT=240 HELIO_WALK_AT=-5.5,0.4,12.6,152 HELIO_WALK_SCENE=D:/pulsar-builds/jobs/dots/bistro/bistro_mr/bistro.gltf
r() { # <name> <view|-> <frame> [ENV=..]
  local n=$1 v=$2 f=$3 t=$(date +%s); shift 3; export X=glass; case $n in *-raw) X=glassraw;; esac; o=$O/bar-see-through-glass-abb8168eb-$n; grep -qs '^DONE$' $o.log && return
  ( [ $v = - ] || export HELIO_DEBUG_MODE=$v; [ $# = 0 ] || export "$@"; export o HELIO_CAPTURE_FRAME=$f HELIO_CAPTURE=$(cygpath -m $o.png) HELIO_REFERENCE_DUMP=$(cygpath -m $o); bash $B/locks/gpu.sh dots bash -c 'cd $B/kept/$X; PATH="$PWD:$LD:$PATH" timeout -k 5 3000 ./interior_walk.exe > $o.log 2>&1 && echo DONE >> $o.log' 2>/dev/null )
  echo "$n: $(tail -1 $o.log | cut -c1-150), $(( $(date +%s)-t )) s, $(grep -o '\[reference\] [0-9]* frames' $o.log | sort -u | head -1)"; }
r view23 23 600; r view24 24 600; r view250 250 600; r normal - 600; r view23-raw 23 600; r view24-raw 24 600; r view250-raw 250 600; r normal-raw - 600; r view62 62 10000; r view63 63 10000; r view63-depth2 63 10000 HELIO_REFERENCE_MAX_DEPTH=2; echo "glass pictures done $(date +%T)"
