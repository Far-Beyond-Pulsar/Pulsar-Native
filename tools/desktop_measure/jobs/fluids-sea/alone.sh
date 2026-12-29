#!/usr/bin/env bash
# alone.sh: the canal test on DX12 three times at the old commit 6c7770fd4 (the runs at ee6ce5bd3 were dropped: replaced by 0f96cfb1e)
S=/d/pulsar-builds/fluids-sea; export RUN_LIMIT=900
for n in 1 2 3; do bash $S/run.sh before fluids_render dx12 alone/canal-before-dx12-$n run-alone-canal-before-dx12-$n a_canal_is_dry_until_it_reaches_the_sea; done
