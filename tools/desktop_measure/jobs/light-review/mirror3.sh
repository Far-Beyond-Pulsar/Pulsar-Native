#!/usr/bin/env bash
# mirror3.sh, slot 1, "mirror-tests-on-main" for "Review lighting rewrite for regressions": main fb6d4ea3c with the GI plugin it pins, only vg_ray_proxies and pixel_gather, DirectX 12 and Vulkan, release; which of mirror.sh's four failing tests fail there too? Commits nothing.
export B=/d/pulsar-builds S=1; export O=$B/results/light-review/mirror MAIN=fb6d4ea3c G=plugins/vendor/gi; cd $B/slots/1 || exit 1; . $B/tools/testkit.sh
build() { local s; s=$(git status --short); [ -z "$s" ] || [ "$s" = " M $G" ] || { echo "slot 1 has changes"; echo "$s"; return 1; }; git checkout -q --detach $MAIN && git submodule update --init --recursive -q || return 1; find $G -name .git -prune -o \( -name '*.rs' -o -name '*.wgsl' \) -print | xargs touch
  echo "run 3: main $(git rev-parse HEAD), GI $(git -C $G rev-parse HEAD), status '$(git status --short)'" | tee -a $O/commits.txt; python -I $B/tools/testapi.py on $G; kit_make mirror-3 helio-pass-gi vg_ray_proxies pixel_gather; python -I $B/tools/testapi.py off $G; git status --short; }
tests() { local a t F=$B/slots/1/$G/feature; for a in dx12 vulkan; do kit_api $a; for t in vg_ray_proxies pixel_gather; do kit_run mirror-3 $t $F $O/3-$a-$t.txt; done; done; }
export -f build tests; l() { grep -v '^\[lock'; }
bash $B/locks/build.sh mirror-tests-on-main bash -c build 2>&1 | l; bash $B/locks/gpu.sh mirror-tests-on-main bash -c tests 2>&1 | l; echo "mirror 3 done $(date +%T)"
