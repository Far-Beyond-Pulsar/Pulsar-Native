#!/usr/bin/env bash
# Pack the debug symbols of a release as assets (release.yml, `upload-release`). It fails when a package is
# there and its symbols are not: crash dumps from its users could not be read.
#
#   scripts/pack-symbols.sh <folder of symbols-engine-* folders> <folder of the release's assets>
set -euo pipefail
[ $# = 2 ] || { echo "usage: $0 <symbols> <assets>" >&2; exit 2; }
symbols=$(cd "$1" 2> /dev/null && pwd) || symbols=$1
assets=$(cd "$2" && pwd)

# pack <platform> <archive ending> <symbol files> <name in the asset>
pack() {
  [ -f "$assets/pulsar_engine-$1.$2" ] || return 0
  folder="$symbols/symbols-engine-$1"
  if ! compgen -G "$folder/$3" > /dev/null || [ ! -f "$folder/builds.txt" ]; then
    echo "::error::the $1 package has no debug symbols in $folder" >&2
    exit 1
  fi
  # The names leave out the engine's platform words, which an old Hub looks for.
  asset="pulsar-symbols-$4.zip"
  (cd "$folder" && zip -q -r "$assets/$asset" .)
  (cd "$assets" && sha256sum "$asset" > "$asset.sha256")
}

pack windows-x86_64 zip '*.pdb' win-x64
pack windows-arm64 zip '*.pdb' win-arm64
pack linux-x86_64 tar.gz '*.debug' gnu-x64
pack linux-arm64 tar.gz '*.debug' gnu-arm64
pack macos-arm64 app.zip 'pulsar_engine' darwin-arm64
