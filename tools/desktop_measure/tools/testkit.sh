# testkit.sh: sourced by jobs that keep test programs and run them later. Needs B (D:/pulsar-builds) and S (the checkout's number).
kit_make() { # <name in kept/> <package> <tests...>: builds them in release with the libraries they load and keeps both
  local K=$B/kept/$1 LOG=$B/logs/build-$1.log p=$2 R=$(cygpath "$CARGO_TARGET_DIR")/release t= n e f; shift 2; [ -e $K/commit.txt ] && return 0; for n in "$@"; do t="$t --test $n"; done
  just test-crate-release $p $t --no-run > $LOG 2>&1 || { grep -E '^error' -A12 $LOG | head -40; tail -n 3 $LOG; return 1; }
  mkdir -p $K; cp $R/*.dll $K/; for f in $R/deps/*.dll; do n=$(basename $f); [ ! -e $K/$n ] || [ ! $f -nt $R/$n ] || cp $f $K/; done
  grep -oE '\(.*\.exe\)' $LOG | tr -d '()' | tr '\\' '/' | while read e; do e=$(cygpath "$e"); [ -e "$e" ] || e=$B/slots/$S/$e; n=$(basename "$e"); cp "$e" $K/${n%-*}.exe; done
  for n in "$@"; do python -I $B/tools/agree.py "$(cygpath -m $K)" $n.exe scenedb_impl.dll profiling_impl.dll | cut -c1-200; [ ${PIPESTATUS[0]} = 0 ] || { echo "$n: program and libraries do not belong together"; return 1; }; done; git rev-parse HEAD > $K/commit.txt; echo "$(basename $K) built $(date +%T)"; }
kit_run() { # <name in kept/> <test> <folder to run in> <output file> [arguments]
  local K=$B/kept/$1 n=$2 d=$3 o=$4; shift 4; [ -e $K/commit.txt ] || { echo "$n: no program"; return; }; ( cd $d; PATH="$K:$LIB:$PATH" timeout -k 5 3600 $K/$n.exe --nocapture --test-threads=1 "$@" > $o 2>&1; echo "== $(basename $o .txt): exit $? $(date +%T) $(grep -aE '^test result' $o)" ); grep -aE 'FAILED|panicked|skipp' $o | sort | uniq -c | cut -c1-250 | head -20; }
kit_api() { export WGPU_BACKEND=$1 HELIO_SHADER_HOT_RELOAD=0 LIB=$(cygpath "$(rustc --print target-libdir)"); unset VK_LOADER_DRIVERS_DISABLE; [ $1 = vulkan ] || export VK_LOADER_DRIVERS_DISABLE='*'; }
export -f kit_make kit_run kit_api
