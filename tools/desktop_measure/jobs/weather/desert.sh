#!/usr/bin/env bash
# desert.sh, slot 2: run.sh's first part again (the copied project had no .pulsar folder); the editor in kept/editor-fps-desert is the same. Changes no code, commits nothing.
B=/d/pulsar-builds; J=$B/jobs/editor-fps; O=$B/results/weather; mkdir -p $O/pictures; cd $B/slots/2 || exit 1; export B J O; eval "$(sed -n '/^pics() /,/^all() /p' $B/jobs/weather/run.sh | sed '$d')"; all() { pics weather weather voxel_red_desert; }; export -f pics all
LOCK_SINCE='2026-12-29 13:49:18' bash $B/locks/gpu.sh desert-dust-and-mist-pictures bash -c all 2>&1 | grep -v '^\[lock'; echo "desert done $(date +%T)"
