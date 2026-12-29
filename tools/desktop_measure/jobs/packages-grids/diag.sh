#!/usr/bin/env bash
# inside build.sh, from slots/8, no graphics card, after server.sh: issue 2932's throwaway diagnostic in memory_over_ticks, five runs, then both files back
G=/d/pulsar-builds/logs/packages-grids; J=/d/pulsar-builds/jobs/packages-grids; T=plugins/installed/tests; F="$T/memory_over_ticks.rs $T/memory_over_ticks/heap.rs"
grep -q "^run 3 exit" $G/server.log || { echo "not ready: the server tests are not over"; exit 75; }
git diff --quiet -- $F || { echo "the test files are already changed: stopped"; exit 1; }
trap 'git checkout -q -- $F; echo "put back:"; git status --short' EXIT
git log -1 --format="engine %H"
python -X utf8 - "$J/work/diag.rs" $F <<'P' || exit 1
import sys
d,m,h=sys.argv[1:]; s=open(m,encoding='utf8',newline='').read(); a='samples.push(settled_heap());'; i=s.index('fn sample('); k=s.index('Outcome {',s.index('{',i)+1); part=s[i:k]
assert part.count(a)==2,part.count(a)
open(m,'w',encoding='utf8',newline='').write(s[:i]+part.replace(a,a+' heap::diag(name);')+s[k:]); open(h,'a',encoding='utf8',newline='').write(open(d,encoding='utf8').read())
P
git diff --stat -- $F
sel=(--release -p installed_plugins -p scenedb_impl -p profiling_impl -p pulsar_workspace_hack --features scenedb_impl/gpu)
for i in 1 2 3 4 5; do cargo test "${sel[@]}" --test memory_over_ticks -- --nocapture > $G/diag-$i.txt 2>&1; echo "diag run $i exit $?"; done
exit 0
