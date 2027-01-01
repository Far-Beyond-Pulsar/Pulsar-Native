#!/usr/bin/env bash
# Put what a failed test run left behind in one folder, for CI to upload: the results, the images of a
# frame that differed from a full render, and the images and logs tests wrote in target/tmp.
#
#   scripts/collect-failure-artifacts.sh [folder]   default: target/failure-artifacts
set -euo pipefail
cd "$(git rev-parse --show-toplevel)"

target=${CARGO_TARGET_DIR:-target}
out=${1:-target/failure-artifacts}
mkdir -p "$out"

for file in "$target/nextest/ci/junit.xml" "$target/nextest/ci/run-info.json"; do
  if [ -f "$file" ]; then cp -- "$file" "$out/"; fi
done

# `gpui::headless::compare_frames` writes live.png, truth.png and diff.png under a `target/layer-flicker`
# folder beside the crate it tests. The build folders are not searched: they hold hundreds of thousands
# of files.
{
  if [ -d "$target/layer-flicker" ]; then echo "$target/layer-flicker"; fi
  find . \( -name .git -o -path ./target -o -name node_modules \) -prune -o \
    -type d -path '*/target/layer-flicker' -print
} | while IFS= read -r folder; do
  name=${folder#./}
  mkdir -p "$out/render-differences"
  cp -R -- "$folder" "$out/render-differences/${name//\//_}"
done

if [ -d "$target/tmp" ]; then
  find "$target/tmp" -type f \( -name '*.png' -o -name '*.log' \) -size -20M | while IFS= read -r file; do
    kept="$out/tmp/${file#"$target/tmp/"}"
    mkdir -p "$(dirname "$kept")"
    cp -- "$file" "$kept"
  done
fi
