#!/usr/bin/env bash
# Helio 552 in real levels, for the shared build queue (Pulsar-Benchmarks, builds/README.md). On a test branch only.
#   tools/tsr_552_levels.sh build before|after    the bench with the Helio this commit pins, or with 552
#   tools/tsr_552_levels.sh draw before|after     the levels, 1920x1080, Vulkan, our own upscaler alone
#   tools/tsr_552_levels.sh compare               the table and the sheets, into $JOB_OUT
# The pictures stay beside $JOB_OUT on the PC.
set -eo pipefail
cd "$(dirname "$0")/.."
AFTER=9576d716ee357d24ebc615bf1c444fa0f7085036 HELIO=crates/renderer/helio
path() { if command -v cygpath > /dev/null; then cygpath -m "$1"; else echo "$1"; fi; }
ALL="$(path "$(dirname "$JOB_OUT")")/levels"
# What `just test-crate-release installed_plugins` selects.
SELECT="--release -p installed_plugins -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features scenedb_impl/gpu"
BENCH="cargo test $SELECT --test gpu_local"
export HELIO_SHADER_HOT_RELOAD=0 WGPU_BACKEND=vulkan UPSCALER_BENCH_MODES=native,quality,performance
level() { # <side> <name> <project> <level> <view> <bursts>
  local o="$ALL/$1/$2"; mkdir -p "$o"
  PULSAR_BENCH_OUT="$o" PULSAR_BENCH_PROJECT="$3" PULSAR_BENCH_LEVEL="$4" UPSCALER_BENCH_VIEW="$5" UPSCALER_BENCH_BURSTS="$6" \
    UPSCALER_BENCH_OBJECT=car UPSCALER_BENCH_OBJECT_END=14.6,0.05,-30 \
    timeout -k 5 420 $BENCH upscaler_bench::upscalers_on_a_level -- --ignored --nocapture > "$o/log.txt" 2>&1 || echo "FAILED: $1 $2"
  echo "== $1 $2 $(date +%T)"; grep -aE '^(tsr|adapter|The level)|panicked|test result: .* 1 passed' "$o/log.txt" | cut -c1-220 || true
}
case $1 in
  build)
    if [ "$2" = after ]; then
      git -C $HELIO fetch -q origin claude/project-thread-9lchi4
      git -C $HELIO checkout -q --detach $AFTER
    fi
    git -C $HELIO log -1 --format="$2: Helio %h %s"
    cargo build $SELECT --lib
    $BENCH --no-run ;;
  draw)
    P="$(path "$PWD")/assets/examples"; D=D:/pulsar-builds/projects
    git -C $HELIO log -1 --format="$2: Helio %h %s"
    # The first run (job 3727) drew all four levels. The forest's own camera saw no trees there, so it gets the one of
    # jobs/forest in Pulsar-Benchmarks. Two rounds of main: how far two runs of one version are apart.
    V=40.288,161.231,62,-0.289,0.0
    for side in $([ "$2" = after ] && echo after after2 || echo before before2); do
      level "$side" impostors "$D/voxel-reference-project" scene/impostor_forest.level "" still,strafe
      level "$side" forest "$D/forest-ref" scene/forest_ref_foliage.level $V still,strafe
      level "$side" forest_sets "$D/forest-ref" scene/forest_ref_sets.level $V still,strafe
    done ;;
  compare)
    for f in "$ALL"/*/*/log.txt; do d="${f%/log.txt}"; mkdir -p "$JOB_OUT/logs"; cp "$f" "$JOB_OUT/logs/$(basename "$(dirname "$d")")-$(basename "$d").txt"; done
    TSR_LEVELS="$ALL" TSR_SHEETS="$(path "$JOB_OUT")/sheets" $BENCH compare_bursts -- --ignored --nocapture ;;
esac
