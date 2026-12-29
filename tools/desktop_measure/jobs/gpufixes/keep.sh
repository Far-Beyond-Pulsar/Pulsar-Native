#!/usr/bin/env bash
# keep.sh <label> [exe...]: from slots/4, inside build.sh. The named release programs (or all) and every release library -> kept/gpufixes-<label>
set -e; out=/d/pulsar-builds/kept/gpufixes-$1; shift; [ ! -e "$out" ] || { echo "$out exists"; exit 1; }
mkdir -p "$out"; cd /d/pulsar-builds/target-4/release
if [ $# -gt 0 ]; then for e in "$@"; do cp "$e" "$out/"; done; else cp ./*.exe "$out/"; [ -z "$(ls examples/*.exe 2>/dev/null)" ] || cp examples/*.exe "$out/"; fi
cp ./*.dll "$out/"; ls "$out" | wc -l; du -sh "$out"
