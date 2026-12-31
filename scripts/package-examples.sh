#!/usr/bin/env bash
# Copy the sample games a package ships into a folder: what a new user opens first.
#
#   scripts/package-examples.sh <out>
#
# Only the files git tracks are copied, so nothing an editor wrote into a sample on this machine
# (caches, saves, generated code) ships.
set -euo pipefail
[ $# -eq 1 ] || { echo "usage: package-examples.sh <out>" >&2; exit 2; }
mkdir -p "$1"
out=$(cd "$1" && pwd)
cd "$(dirname "$0")/.."

for sample in coin_run first_person platformer_2d; do
  git ls-files -z "assets/examples/$sample" | while IFS= read -r -d '' file; do
    to="$out/${file#assets/examples/}"
    mkdir -p "$(dirname "$to")"
    cp "$file" "$to"
  done
  [ -f "$out/$sample/Pulsar.toml" ] || { echo "the sample $sample was not copied" >&2; exit 1; }
done
