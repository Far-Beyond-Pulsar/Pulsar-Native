#!/usr/bin/env bash
# sea2.sh: all of fluids_render at 9fd8153b3 on each API, one test at a time; the canal three times alone on DX12; where all pass, canal, wake and
# lake once more, each alone. Through gpu.sh from slots/6
S=/d/pulsar-builds/fluids-sea; export RUN_LIMIT=1800; canal=a_canal_is_dry_until_it_reaches_the_sea
for api in vulkan dx12; do
  RUN_THREADS=1 bash $S/run.sh sea2 fluids_render $api sea2-$api run-sea2-$api
  [ $api = dx12 ] && for n in 1 2 3; do bash $S/run.sh sea2 fluids_render dx12 sea2-dx12-canal-$n run-sea2-dx12-canal-$n $canal; done
  if grep -q "^test result: ok" $S/logs/run-sea2-$api.log; then
    for t in canal:$canal wake:a_boat_leaves_a_wake_on_the_sea lake:a_lake_runs_out_where_its_shore_goes; do
      [ $api:${t%%:*} = dx12:canal ] || bash $S/run.sh sea2 fluids_render $api sea2-$api-alone run-sea2-$api-alone-${t%%:*} ${t#*:}; done
  else echo "not all passed on $api: no second round of wake and lake"; fi
done
for d in sea2-vulkan sea2-dx12 sea2-dx12-canal-1 sea2-dx12-canal-2 sea2-dx12-canal-3; do echo "$d: $(bash $S/hazy.sh D:/pulsar-builds/fluids-sea/$d)"; done
touch $S/bin/sea2-tested
