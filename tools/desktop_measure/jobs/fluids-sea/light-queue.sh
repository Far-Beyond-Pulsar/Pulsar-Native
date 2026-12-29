#!/usr/bin/env bash
# light-queue.sh: fa23a5b8e after everything else of fluid-sea: waits until no fluid-sea job waits or runs (two looks in a row), builds, then runs light.sh
# in the place of the 6deade7b1 job that it replaces (queued 12:03:50, never started)
S=/d/pulsar-builds/fluids-sea; L=/d/pulsar-builds/locks; quiet=0
while [ $quiet -lt 3 ]; do
  if cat $L/queue-gpu/* $L/queue-gpu/*/* $L/queue-build/* $L/queue-build/*/* $L/*.lock/owner 2>/dev/null | grep -q "^fluid-sea "; then quiet=0; else quiet=$((quiet+1)); fi
  sleep 20
done
echo "the earlier fluid jobs have ended, $(date '+%F %T')"
cd /d/pulsar-builds/slots/6 && bash $L/build.sh fluid-sea bash $S/build-light.sh && [ -e $S/bin/light-ready ] || exit 1
LOCK_SINCE="2026-12-28 12:03:50" bash $L/gpu.sh fluid-sea bash $S/light.sh
