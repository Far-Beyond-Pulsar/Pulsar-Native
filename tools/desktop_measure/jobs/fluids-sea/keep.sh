#!/usr/bin/env bash
# keep.sh <before|after> <build name>: copies the built test programs and the shared libraries they load
S=/d/pulsar-builds/fluids-sea; K=$S/bin/$1; mkdir -p "$K"
grep -a '"test":true' $S/logs/$2.json | grep -o '"executable":"[^"]*\.exe"' | cut -d'"' -f4 | sed 's/\\\\/\//g' | sort -u | while read -r e; do case $2:$(basename "$e") in build-units:helio_pass_cables-*|build-before:*|build-after:*|build-rest:*) cp -v "$(cygpath "$e")" "$K/";; esac; done
cp -p /d/pulsar-builds/target-6/release/*.dll "$K/"; git -C /d/pulsar-builds/slots/6 rev-parse HEAD > "$K/commit.txt"; ls -la "$K" | grep -E "impl|_api|dylib"
