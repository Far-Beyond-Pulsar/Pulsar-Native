#!/usr/bin/env bash
# inside build.sh, from slots/8, only after the editor try: input_plugin 33's event budgets and memory_over_ticks. $1 = tag of the input commit
G=/d/pulsar-builds/logs/packages-grids; sel=(--release -p installed_plugins -p scenedb_impl -p profiling_impl -p pulsar_workspace_hack --features scenedb_impl/gpu)
git -C plugins/vendor/input_plugin log -1 --format="input_plugin %H %s"
runs() { local name=$1 n=$2; shift 2; for i in $(seq "$n"); do echo "=== $name run $i"; cargo test "${sel[@]}" "$@" > "$G/$name-$i.txt" 2>&1; echo "$name run $i exit $?"; done; }
case "$1" in
 budgets) runs "budgets-$2" "$3" --test plugin_contracts event_budgets:: -- --nocapture --test-threads=1 ;;
 memory) runs memory 5 --test memory_over_ticks -- --nocapture ;;
esac
