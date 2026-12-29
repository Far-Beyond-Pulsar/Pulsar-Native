#!/usr/bin/env bash
# after.sh: builds both test programs at the checked-out commit; the fluids one is kept as soon as it is there. Through build.sh from slots/6
S=/d/pulsar-builds/fluids-sea
cargo test --release -p installed_plugins --test fluids_render --no-run > $S/logs/build-after.log 2>&1 || { tail -30 $S/logs/build-after.log; exit 1; }
bash $S/keep.sh after $S/logs/build-after.log > $S/logs/keep-after.log 2>&1; touch $S/bin/after/fluids-ready
cargo test --release -p installed_plugins --test render_acceptance --no-run > $S/logs/build-acceptance.log 2>&1 || { tail -30 $S/logs/build-acceptance.log; exit 1; }
bash $S/keep.sh after $S/logs/build-acceptance.log > $S/logs/keep-acceptance.log 2>&1; touch $S/bin/after/acceptance-ready
