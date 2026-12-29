#!/usr/bin/env bash
# pics2.sh (GI 2627c77f = fix): the bar twice, the lantern room at 1280x720 (view 250 and view 23), and at 320x180 with 7b08712, 58414784 and 2627c77f three times in turns; inside gpu.sh, DirectX 12: item 2, the bar's raw pictures (views 23 and 250, frame 600), two runs a side in turns; item 3, the lantern room 16 frames 40 apart from frame 200, three runs of after and of old in turns; item 4, the room from the path tracer (view 63, frame 4800)
B=/d/pulsar-builds; O=$B/results/guide; LD=$(cygpath "$(rustc --print target-libdir)"); FBX=D:/pulsar-builds/jobs/dots/bistro/bistro_mr/bistro.gltf; export HELIO_SHADER_HOT_RELOAD=0 RUST_LOG=info WGPU_BACKEND=dx12
r() { # <side> <exe> <output> [ENV=..]
  local s=$1 x=$2 o=$O/$3; shift 3; grep -qs '^DONE$' $o.log && return; mkdir -p $(dirname $o); local t=$(date +%s); ( export "$@" HELIO_CAPTURE=$(cygpath -m $o.png); [ $x != interior_walk ] || export HELIO_REFERENCE_DUMP=$(cygpath -m $o); cd $B/kept/guide-$s; PATH="$PWD:$LD:$PATH" timeout -k 5 900 ./$x.exe > $o.log 2>&1 ); local e=$?; [ $e = 0 ] && echo DONE >> $o.log; echo "$s $(basename $o): exit $e, $(( $(date +%s)-t )) s"; }
W="HELIO_WALK_SCENE=$FBX HELIO_WALK_AT=-5.5,0.4,12.6,152 HELIO_STAND_AT=240 HELIO_CAPTURE_FRAME=600 HELIO_CAPTURE_FRAMES=1"; R="HELIO_WINDOW_WIDTH=1280 HELIO_WINDOW_HEIGHT=720"
for i in 1 2; do for m in 23 250; do r fix interior_walk bar/fix-$i/small-view$m $W HELIO_DEBUG_MODE=$m HELIO_WINDOW_WIDTH=960 HELIO_WINDOW_HEIGHT=540; r fix interior_walk bar/fix-$i/raw-view$m $W HELIO_DEBUG_MODE=$m HELIO_WINDOW_WIDTH=2240 HELIO_WINDOW_HEIGHT=1260; done; done
r fix lamp_room room/fix-1/v250 $R HELIO_DEBUG_MODE=250 HELIO_CAPTURE_FRAME=200 HELIO_CAPTURE_FRAMES=16 HELIO_CAPTURE_EVERY=40; r fix lamp_room room/fix-1/v23 $R HELIO_DEBUG_MODE=23 HELIO_CAPTURE_FRAME=600 HELIO_CAPTURE_FRAMES=1
R="HELIO_WINDOW_WIDTH=320 HELIO_WINDOW_HEIGHT=180"; for i in 1 2 3; do for q in "old 7b08712" "after 58414784" "fix 2627c77f"; do set -- $q; r $1 lamp_room desktop-lamp-room-320/$2-$i/v250 $R HELIO_DEBUG_MODE=250 HELIO_CAPTURE_FRAME=200 HELIO_CAPTURE_FRAMES=16 HELIO_CAPTURE_EVERY=40; done; done
cd $O && python - <<'P'
import zipfile,glob
F=sorted(glob.glob('desktop-lamp-room-320/*/*.png'))
with zipfile.ZipFile('desktop-lamp-room-320.zip','w',zipfile.ZIP_STORED) as z:
    for f in F: z.write(f,f.replace('\\','/'))
print(len(F),'pictures of 144')
P
echo "pics2 done"
