#!/usr/bin/env bash
# three-tests.sh, from slots/3 (main efcfe2ee5): once the DirectX 12 tests no longer use target-3's libraries: one_owner, the settings test and issue 2875's test, each on its own
B=/d/pulsar-builds; L=$B/locks; R=$B/results/baseline-efcfe2ee5; O=$R/three; mkdir -p $O; cd $B/slots/3
until grep -qs '^test result' $R/tests-dx12/water_sun.log; do sleep 15; done; sleep 10
I="-p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features scenedb_impl/gpu"
t() { n=$1; shift; bash $L/build.sh desktop cargo test --release "$@" > $O/$n.log 2>&1; echo "$n: exit $? $(date +%T)"; grep -aE '^test (result|.*(FAILED|failed))|panicked|^error' -A2 $O/$n.log | cut -c1-300 | head -30; }
t one_owner -p one_owner -- --nocapture
t settings -p pulsar_settings $I --lib -- no_setting_of_the_owner_is_without_a_reader --nocapture
t issue2875 -p pulsar_game $I --lib -- --exact save::tests::directed::a_director_splits_a_world_and_its_servers_may_end --nocapture
