#!/usr/bin/env bash
# Check that a packaged editor loads: unpack it away from the checkout and start it with a clean
# library path. Without a project the editor quits by itself (or is stopped after a minute); what
# fails here is a library missing from the archive, or an engine SDK that is not all there.
#
#   scripts/smoke-release.sh <archive>
set -euo pipefail
archive="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
dir=$(mktemp -d)
trap 'cd /; rm -rf -- "${dir:?}"' EXIT
mkdir "$dir/package"
cd "$dir/package"

case "$archive" in
  *.tar.gz) tar -xzf "$archive" ;;
  *.zip)
    if command -v unzip > /dev/null; then unzip -q "$archive"; else 7z x -bd "$(cygpath -w "$archive")" > /dev/null; fi ;;
  *) echo "not a package: $archive" >&2; exit 2 ;;
esac

# The layouts of package-release.sh: files at the top, in one folder, or in an app bundle.
manifest=""
for candidate in manifest.json */manifest.json *.app/Contents/Resources/manifest.json; do
  if [ -f "$candidate" ]; then manifest="$candidate"; break; fi
done
[ -n "$manifest" ] || { echo "the archive holds no manifest.json" >&2; exit 1; }
root=$(dirname "$manifest")
root=${root%/Contents/Resources}
entry=$(sed -n 's/.*"entry": "\(.*\)",/\1/p' "$manifest")
[ -f "$root/$entry" ] || { echo "the archive has no $entry" >&2; exit 1; }

# The SDK games are built from: its index, and a manifest for every package the index lists.
sdk="$root/$(dirname "$entry")/sdk"
[ -f "$sdk/pulsar-sdk.json" ] || { echo "the archive has no engine SDK" >&2; exit 1; }
packages=0
while IFS= read -r package; do
  [ -f "$sdk/$package/Cargo.toml" ] || { echo "the engine SDK has no $package/Cargo.toml" >&2; exit 1; }
  packages=$((packages + 1))
done < <(sed -n 's/^ *"dir": "\(.*\)",\{0,1\}\r\{0,1\}$/\1/p' "$sdk/pulsar-sdk.json")
[ "$packages" -gt 0 ] || { echo "the engine SDK lists no packages" >&2; exit 1; }
echo "engine SDK: $packages packages"

# Found before PATH is narrowed: Windows' own `timeout` is a different program.
limit=$(command -v timeout || true)
runner=()
if [ -n "$limit" ]; then runner=("$limit" 60); fi

log="$dir/run.log"
status=0
if [[ "$entry" == *.exe ]]; then
  # Only the system folders on PATH: nothing from the Rust toolchain or the target directory.
  (cd "$root" && PATH="/c/Windows/System32:/c/Windows" ${runner[@]+"${runner[@]}"} "./$entry") > "$log" 2>&1 || status=$?
else
  (cd "$root" && env -u LD_LIBRARY_PATH -u DYLD_LIBRARY_PATH ${runner[@]+"${runner[@]}"} "./$entry") > "$log" 2>&1 || status=$?
fi
tail -20 "$log" || true
echo "exit status: $status"
# 127: a missing library (Linux, and Git Bash for 0xC0000135); 134: dyld aborts on macOS.
if [ "$status" = 127 ] || [ "$status" = 126 ] || { [ "$status" = 134 ] && grep -qi "library not loaded" "$log"; } ||
  grep -qiE "error while loading shared libraries|library not loaded|implementation library .* did not load" "$log"; then
  echo "the packaged editor does not load" >&2
  exit 1
fi
