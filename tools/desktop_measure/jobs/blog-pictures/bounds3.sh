#!/usr/bin/env bash
# inside gpu.sh, from slots/1: the three shots, in a hidden window.
J=D:/pulsar-builds/jobs/blog-pictures
grep -q PREPARED /d/pulsar-builds/jobs/blog-pictures/logs/bounds-build3.log || { echo "not prepared yet, leaving the line"; exit 3; }
export HELIO_SHADER_FROM_DISK=1 HELIO_VG_STRESS_SKIP_PROVISION=1 VG_STRESS_SHOTS=$J/shots-bounds.json VG_STRESS_CAPTURE=$J/out/bounds VG_STRESS_CAPTURE_RES=1920x1080 VG_STRESS_CAPTURE_WAIT_MIN=5
export PATH="$(cygpath "$(rustc --print target-libdir)"):$PATH"
timeout 600 /d/pulsar-builds/jobs/blog-pictures/run-bounds/vg_stress.exe > /d/pulsar-builds/jobs/blog-pictures/logs/bounds.log 2>&1; echo "vg_stress ended $?"; tail -5 /d/pulsar-builds/jobs/blog-pictures/logs/bounds.log
