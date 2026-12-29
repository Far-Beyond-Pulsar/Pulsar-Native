#!/usr/bin/env bash
# pg.sh sync | add : my helper with the private home of slot 8
cd /d/pulsar-builds/slots/8; L=/d/pulsar-builds/locks; . $L/env.sh; . $L/home.sh
export PATH="/d/pulsar-builds/target-8/release:$(cygpath "$(rustc --print target-libdir)"):$PATH"
P=D:/pulsar-builds/projects/packages-grids-talk; E=/d/pulsar-builds/target-8/release/examples/packages_grids.exe
case "$1" in
 sync) $E sync D:/pulsar-builds/slots/8 $P ;;
 add) $E add "D:/pulsar-builds/home-8/AppData/Roaming/Pulsar/Pulsar_Engine/data/packages" D:/pulsar-builds/jobs/packages-grids/github $P acme/talk ;;
 allow) PULSAR_SDK=D:/pulsar-builds/slots/8 /d/pulsar-builds/target-8/release/pulsar.exe allow acme.talk --yes --project $P ;;
esac
