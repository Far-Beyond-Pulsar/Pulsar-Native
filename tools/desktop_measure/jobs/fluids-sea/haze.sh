#!/usr/bin/env bash
# haze.sh: where the pale sea on DX12 comes from, at 9fd8153b3. One change at a time to the water's shaders in the kept source (tree/), never in
# the checkout. Through gpu.sh from slots/6, after sea2.sh
S=/d/pulsar-builds/fluids-sea; O=$S/haze; W=$S/tree/plugins/vendor/water/feature/shaders; export RUN_LIMIT=400; mkdir -p $O
canal=a_canal_is_dry_until_it_reaches_the_sea
[ -e $S/bin/sea2-tested ] || { echo "the tests have not run"; exit 1; }
hazy=; for d in sea2-vulkan sea2-dx12 sea2-dx12-canal-1 sea2-dx12-canal-2 sea2-dx12-canal-3; do h=$(bash $S/hazy.sh D:/pulsar-builds/fluids-sea/$d); echo "as it is, $d: $h"; case $d:$h in *dx12*hazy) hazy=1;; esac; done
[ -n "$hazy" ] || { echo "the sea is right on DX12: nothing to look for"; exit 0; }
[ -d $O/orig ] || cp -r $W $O/orig
one() { # <name> <api>: the canal test with the shaders as they are now
  bash $S/run.sh sea2 fluids_render $2 haze/$1-$2 run-haze-$1-$2 $canal | grep -E "^test |panicked|^exit"; [ -e $O/$1-$2/canal.png ] || { echo "$1 $2: no picture"; return 1; }
  r=$(bash $S/hazy.sh D:/pulsar-builds/fluids-sea/haze/$1-$2); echo "== $1 on $2: $r"; case $r in *clean) return 0;; esac; return 1; }
put() { # <file> <sed command>: the shaders as they were, with one line changed
  cp $O/orig/* $W/; [ -z "$1" ] && return; sed -i -E "$2" $W/$1; local n=$(diff $O/orig/$1 $W/$1 | grep -c '^[<>]'); diff $O/orig/$1 $W/$1; [ $n -gt 0 ] || { echo "THE CHANGE DID NOT TAKE: $1"; return 1; }; }
export WGPU_DX12_COMPILER
WGPU_DX12_COMPILER=fxc; one fxc dx12
( export WGPU_DX12_COMPILER=dxc PATH="/c/Program Files (x86)/Windows Kits/10/bin/10.0.26100.0/x64:$PATH"; one dxc dx12 ); unset WGPU_DX12_COMPILER
( export WGPU_DEBUG=1 WGPU_VALIDATION=1; one debug dx12 )
export SHADERS=D:/pulsar-builds/fluids-sea/tree
put; one same dx12
# surface.wgsl is built into the program (include_str), so b to e are made in water_change.wgsl, which is read from disk. Each value has one
# reader, in surface.wgsl: .foam in vs_main, .hole and water_is_dry(eye) in fs_main, the slope in the normal. The eye is 16 m up, nothing else is over 2 m.
# Two controls first: the picture must change, or edits of that file do not reach the card.
put water_change.wgsl 's/^    return water_change_in\(xz, level\);/    return WaterChange(0.0, 1.0, 0.0);/' && one control-maps dx12
put transmission.wgsl 's/^    if vol\.caustics_params\.x <= 0\.5 .*water_is_dry\(at\)\) \{|^    if vol\.caustics_params\.x <= 0\.5 \|\| water_is_dry\(at\) \{/    if vol.caustics_params.x <= 0.5 || water_is_dry(at) || at.y < 1000.0 {/' && one control-transmission dx12
try() { put "$2" "$3" && one $1 dx12 && { one $1 vulkan; echo "$1 makes the sea right on DX12"; return 0; }; return 1; }
try a water_change.wgsl 's/^fn water_change_level\(xz: vec2f\) -> i32 \{/&\n    if true { return -1; }/'
for v in b c d e f; do case $v in
  b) try b water_change.wgsl 's/^    return water_change_in\(xz, level\);/    let c = water_change_in(xz, level);\n    return WaterChange(c.height, 0.0, c.hole);/';;
  c) try c water_change.wgsl 's/^    return water_change_in\(xz, level\);/    let c = water_change_in(xz, level);\n    return WaterChange(c.height, c.foam, 0.0);/';;
  d) try d water_change.wgsl 's/^fn water_is_dry\(at: vec3f\) -> bool \{/&\n    if at.y > 2.0 { return true; }/';;
  e) try e water_change.wgsl 's/^fn water_change_slope\(xz: vec2f\) -> vec2f \{/&\n    if true { return vec2f(0.0); }/';;
  f) try f transmission.wgsl 's/ \|\| water_is_dry\(at\)/ || (water_is_dry(at) \&\& textureDimensions(water_changes).x == 0u)/';;
esac && break; done
put
