#!/usr/bin/env bash
# cause.sh: does WGPU_VALIDATION_INDIRECT_CALL change the pale sea on DX12? Canal test of the older builds ee6ce5bd3 (after) and 6c7770fd4
# (before), with it on and off, in turns. Unset, these test programs have it on (wgpu's default). Through gpu.sh from slots/6
S=/d/pulsar-builds/fluids-sea; export RUN_LIMIT=300
one() { export WGPU_VALIDATION_INDIRECT_CALL=$2; d=cause/$1-$2-$3; bash $S/run.sh $1 fluids_render dx12 $d run-cause-$1-$2-$3 a_canal_is_dry_until_it_reaches_the_sea | grep -E "^test |panicked|^exit"
  echo "== $1, indirect validation $2, run $3: $(bash $S/hazy.sh D:/pulsar-builds/fluids-sea/$d)"; pwsh -NoProfile -File $S/parts.ps1 D:/pulsar-builds/fluids-sea/$d canal.png | tail -4; }
one after 1 1; one after 0 1; one after 0 2; one after 1 2; one before 1 1; one before 0 1
