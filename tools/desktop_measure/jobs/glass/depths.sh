#!/usr/bin/env bash
# depths.sh: view 63 of the bar as in pics.sh, with the path tracer's depth at 3, 4 and 12, 5,000 paths a pixel; each run takes its own place at the card
eval "$(sed '$d' /d/pulsar-builds/jobs/glass/pics.sh)"
for d in 3 4 12; do r view63-depth$d 63 5000 HELIO_REFERENCE_MAX_DEPTH=$d; done; echo "depths done $(date +%T)"
