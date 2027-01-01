#!/usr/bin/env bash
# Pack the Windows debug symbols of a release as assets (release.yml, `upload-release`). It fails when a
# Windows package is there and its symbols are not: crash dumps from its users could not be read.
#
#   scripts/pack-symbols.sh <folder of symbols-engine-* folders> <folder of the release's assets>
set -euo pipefail
[ $# = 2 ] || { echo "usage: $0 <symbols> <assets>" >&2; exit 2; }
symbols=$(cd "$1" 2> /dev/null && pwd) || symbols=$1
assets=$(cd "$2" && pwd)

for architecture in x86_64 arm64; do
  [ -f "$assets/pulsar_engine-windows-$architecture.zip" ] || continue
  folder="$symbols/symbols-engine-windows-$architecture"
  if ! compgen -G "$folder/*.pdb" > /dev/null || [ ! -f "$folder/builds.txt" ]; then
    echo "::error::the Windows $architecture package has no debug symbols in $folder" >&2
    exit 1
  fi
  # The names leave out the engine's platform words, which an old Hub looks for.
  asset="pulsar-symbols-win-${architecture/x86_64/x64}.zip"
  (cd "$folder" && zip -q "$assets/$asset" ./*.pdb ./builds.txt)
  (cd "$assets" && sha256sum "$asset" > "$asset.sha256")
done
