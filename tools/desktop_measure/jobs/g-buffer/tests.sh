#!/usr/bin/env bash
# tests.sh, slot 4, "smaller-g-buffer-tests" (incoming/gbuffer-prototype/README-2.md, step 4): the terrain's, the bounced light's and the sky's tests that need a real card, at the prototype 0d467dee in a debug build with the README's own commands; what fails there runs on main b3971558 too. Commits nothing.
B=/d/pulsar-builds; O=$B/results/g-buffer/tests; SEL="-p helio-pass-voxel-planet -p helio-pass-gi -p helio-pass-sky -p scenedb_impl -p profiling_impl --features scenedb_impl/telemetry"; T="--test chunks --test clouds --test volumes --test voxel_pass_graph --test foliage_on_voxels --test probes --test air_light --test cloud_trace_gpu --test sky_radiance_gpu"; mkdir -p $O; cd $B/slots/4 || exit 1; export B O SEL T
build() { local LOG=$B/logs/build-g-buffer-tests-$2.log; [ -z "$(git status --short)" ] || { echo "slot 4 has changes"; git status --short; return 1; }; git fetch -q origin main claude/project-thread-xr5irx; git checkout -q --detach $1 && git submodule sync -q --recursive && git submodule update --init --recursive -q || return 1; echo "$2: $(git log -1 --format='%H %s')" | tee -a $O/commits.txt
  cargo build --tests --lib $SEL > $LOG 2>&1 || { grep -E '^error' -A12 $LOG | head -40; tail -n 3 $LOG; return 1; }; touch $O/$2.built; }
run() { local o=$O/tests-$1.txt; shift; HELIO_SHADER_HOT_RELOAD=0 timeout -k 5 7200 cargo test --no-fail-fast $SEL $T "$@" > $o 2>&1; echo "$(basename $o): exit $? $(date +%T)"; sed 's/\x1b\[[0-9;]*m//g' $o | tr -d '\r' | grep -aE '^ +Running|^test result|FAILED|panicked|skipp' | cut -c1-220; }
export -f build run; l() { grep -v '^\[lock'; }
bash $B/locks/build.sh smaller-g-buffer-tests bash -c 'build 0d467dee b' 2>&1 | l; [ -e $O/b.built ] || { echo "g-buffer tests done"; exit 1; }
bash $B/locks/gpu.sh smaller-g-buffer-tests bash -c 'run b' 2>&1 | l
F=$(sed 's/\x1b\[[0-9;]*m//g' $O/tests-b.txt | tr -d '\r' | sed -n '/^failures:$/,/^test result/p' | grep -oE '^    [A-Za-z0-9_:]+$' | sort -u | tr '\n' ' '); export F; echo "failed on b: ${F:-none}"
[ -z "$F" ] || { bash $B/locks/build.sh smaller-g-buffer-tests bash -c 'build b3971558 a' 2>&1 | l; bash $B/locks/gpu.sh smaller-g-buffer-tests bash -c 'run a -- $F' 2>&1 | l; }
echo "g-buffer tests done $(date +%T)"
