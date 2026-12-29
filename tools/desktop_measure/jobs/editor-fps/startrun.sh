# startrun.sh <build> <plain|curtains> <n>, inside gpu.sh, from slots/7: one start on Vulkan (phase_start); what the pipeline cache held and what the log says of the device
main() { J=/d/pulsar-builds/jobs/editor-fps; k=$1; s=$2; n=$3; t=$k-$s-$n; F=/d/pulsar-builds/target-2/pulsar; c=$F/pipeline_cache.vulkan.bin; D=$J/starts; mkdir -p $D; [ -e $c ] && b=$(stat -c '%s %y' $c | cut -c1-28) || b="no file"
  JOB_VULKAN=1 JOB_RT=1 JOB_DARK=1 JOB_SCENE=$s JOB_KEPT=$k JOB_TAG=$t JOB_PROJECT=D:/pulsar-builds/projects/voxel-reference-project bash $J/runref.sh start > $D/$t.log 2>&1; r=$?
  l="$(cygpath "$(grep -h 'log folder' $D/$t.log | tail -1 | sed 's/.*log folder //')")/engine.log"; cp -p "$l" $D/$t-engine.log; e=$D/$t-engine.log
  echo "$(date '+%F %T') $t: exit $r, cache before: $b; loaded $(grep -m1 -o 'driver pipeline cache: [0-9]* bytes loaded' $e || echo nothing), pipelines over 0.5 s: $(grep -oE 'pipeline .* took [0-9]+ ms' $e | grep -oE '[0-9]+ ms' | awk '$1>500' | wc -l); lost: $(grep -ciE 'device lost|device is lost' $e); $(grep -h ' START ' $D/$t.log | cut -c1-200)"; grep -hE "editor closed|Traceback" $D/$t.log | head -2; }
main "$@"; exit
