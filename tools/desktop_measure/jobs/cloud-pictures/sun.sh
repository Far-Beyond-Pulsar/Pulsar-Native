#!/usr/bin/env bash
# sun.sh, slot 1: the two Earth flights of run.sh again with the sun really 7 and 58 degrees up (an unturned sun shines straight down, so its height is 90 degrees less its pitch)
cd /d/pulsar-builds/slots/1 || exit 1; eval "$(sed -n '/^export B=/p; /^pictures() {/,/done; }$/p' ../../jobs/cloud-pictures/run.sh)"; export -f pictures
bash $B/locks/gpu.sh cloud-pictures-low-sun bash -c 'pictures earth_sun_7_up earth_sun_58_up' 2>&1 | grep -v '^\[lock'; echo "sun done $(date +%T)"
