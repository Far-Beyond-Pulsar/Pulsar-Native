#!/usr/bin/env bash
# Check that a packaged editor works: unpack it away from the checkout, start it with a clean library
# path and let it open a project. It fails when a library or part of the engine SDK is missing, when the
# editor ends or panics, and when the project's level is not open in time.
#
#   scripts/smoke-release.sh <archive>
#
# It also says how large the package is and how long the editor took to open the level, on a line of its
# own, in the job's summary and, with PULSAR_MEASURE_DIR set, in a file there. An archive over
# PULSAR_MAX_ARCHIVE_MB (350) fails.
#
# With PULSAR_FAILURE_DIR set, a failure leaves the editor's log and what the editor's data folder has of
# logs and crash reports there.
# It needs a graphics driver, for which a software one will do, and on Linux without a display xvfb-run.
set -euo pipefail
if [ "$(uname)" = Linux ] && [ -z "${DISPLAY:-}${WAYLAND_DISPLAY:-}" ]; then
  exec xvfb-run -a -s "-screen 0 1280x720x24" "$0" "$@"
fi
archive="$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"
# Absolute, as the script changes folder.
keep=${PULSAR_FAILURE_DIR:-}
command -v cygpath > /dev/null && [ -n "$keep" ] && keep=$(cygpath -u "$keep")
[[ -z "$keep" || "$keep" = /* ]] || keep="$PWD/$keep"
measure=${PULSAR_MEASURE_DIR:-}
command -v cygpath > /dev/null && [ -n "$measure" ] && measure=$(cygpath -u "$measure")
[[ -z "$measure" || "$measure" = /* ]] || measure="$PWD/$measure"
archive_bytes=$(wc -c < "$archive" | tr -d ' ')
largest_mb=${PULSAR_MAX_ARCHIVE_MB:-350}
if [ "$archive_bytes" -gt $((largest_mb * 1000000)) ]; then
  echo "the package is $((archive_bytes / 1000000)) MB, over the limit of $largest_mb MB: find what grew," \
    "or raise PULSAR_MAX_ARCHIVE_MB in scripts/smoke-release.sh" >&2
  # The largest files it holds, by their unpacked size.
  {
    case "$archive" in
      *.tar.gz) tar -tvzf "$archive" | awk '{ print $3, $NF }' ;;
      *.zip) command -v unzip > /dev/null && unzip -l "$archive" | awk 'NF >= 4 && $1 ~ /^[0-9]+$/ { print $1, $NF }' ;;
    esac | sort -rn | head -20 >&2
  } || true
  exit 1
fi
dir=$(mktemp -d)
editor=""
finish() {
  if [ -n "$editor" ]; then
    kill "$editor" 2> /dev/null || true
    wait "$editor" 2> /dev/null || true
  fi
  cd /
  # Windows frees the files of a stopped program a moment later.
  rm -rf -- "${dir:?}" 2> /dev/null || { sleep 5; rm -rf -- "${dir:?}" 2> /dev/null; } || true
}
trap finish EXIT
project="$(cd "$(dirname "$0")/.." && pwd)/assets/examples/voxel_blocks"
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

# The sample games a first project starts from.
examples="$(dirname "$manifest")/examples"
for sample in coin_run first_person platformer_2d; do
  [ -f "$examples/$sample/Pulsar.toml" ] || { echo "the archive has no sample $sample" >&2; exit 1; }
done

# A library named by a path of the machine that built it is found here and on no other Mac.
if [ "$(uname)" = Darwin ]; then
  programs="$root/$(dirname "$entry")"
  strangers=$(otool -L "$programs"/pulsar_engine "$programs"/*.dylib | grep '^[[:space:]]' |
    grep -v '^[[:space:]]*\(@rpath/\|/usr/lib/\|/System/\)' | sort -u || true)
  if [ -n "$strangers" ]; then
    echo "the package loads libraries from outside itself:" >&2
    echo "$strangers" >&2
    exit 1
  fi
fi

# Before the editor writes anything into it.
unpacked_kb=$(du -sk . | cut -f1)

# A copy, because the editor writes into the project it has open.
cp -R "$project" "$dir/project"
opened="$dir/project"
command -v cygpath > /dev/null && opened=$(cygpath -m "$opened")

log="$dir/run.log"
start=()
if [[ "$entry" == *.exe ]]; then
  # Only the system folders on PATH: nothing from the Rust toolchain or the target directory.
  start=(env "PATH=/c/Windows/System32:/c/Windows")
else
  start=(env -u LD_LIBRARY_PATH -u DYLD_LIBRARY_PATH)
fi
cd "$root"
"${start[@]}" "./$entry" --verbose --skip-compatibility-notice --trust-project --project-path "$opened" > "$log" 2>&1 &
editor=$!

# The editor's data folder (`ProjectDirs::from("com", "Pulsar", "Pulsar_Engine")`).
data_folder() {
  case "$(uname)" in
    Darwin) echo "$HOME/Library/Application Support/com.Pulsar.Pulsar_Engine" ;;
    Linux) echo "${XDG_DATA_HOME:-$HOME/.local/share}/pulsar_engine" ;;
    *) command -v cygpath > /dev/null && echo "$(cygpath -u "${APPDATA:-}")/Pulsar/Pulsar_Engine/data" ;;
  esac
}
keep_what_it_wrote() {
  [ -n "$keep" ] || return 0
  mkdir -p "$keep"
  cp -- "$log" "$keep/editor-run.log" || true
  data=$(data_folder) || return 0
  for folder in logs sessions crash-reports; do
    if [ -d "$data/$folder" ]; then cp -R -- "$data/$folder" "$keep/" || true; fi
  done
}

fail() {
  keep_what_it_wrote
  # The lines that say what happened, then the end of the log.
  # A panic's message is on the line after its place.
  grep -aE -A1 "ERROR|panicked at" "$log" | grep -av "Slow UI work\|UI thread" | head -40 | cut -c1-400 >&2 || true
  echo "..." >&2
  tail -40 "$log" | cut -c1-400 >&2
  echo "$1" >&2
  exit 1
}

# The level opens within seconds. A machine without a graphics card is slow, so it gets minutes. Then the
# editor has to live for a while with it, drawing.
# The test of this script shortens both.
level_wait=${PULSAR_SMOKE_LEVEL_WAIT:-300}
alive_after=${PULSAR_SMOKE_ALIVE_AFTER:-30}
opened_at=""
SECONDS=0
while :; do
  if ! kill -0 "$editor" 2> /dev/null; then
    status=0
    wait "$editor" || status=$?
    editor=""
    fail "the packaged editor ended by itself, exit status $status"
  fi
  if grep -aqE "panicked at" "$log"; then fail "the packaged editor panicked"; fi
  if [ -z "$opened_at" ] && grep -aq "Scene loaded from: " "$log"; then
    opened_at=$SECONDS
    echo "the project's level is open after $opened_at s"
  fi
  if [ -n "$opened_at" ] && [ $((SECONDS - opened_at)) -ge "$alive_after" ]; then break; fi
  if [ -z "$opened_at" ] && [ "$SECONDS" -ge "$level_wait" ]; then
    fail "the packaged editor did not open the project within $level_wait s"
  fi
  sleep 1
done
grep -a "Engine device: " "$log" | head -1 | cut -c1-300 || true
echo "the packaged editor opened a project and still runs"

measured="${archive##*/}: archive $((archive_bytes / 1000000)) MB, unpacked $((unpacked_kb / 1000)) MB, level open after $opened_at s"
echo "$measured"
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then echo "- $measured" >> "$GITHUB_STEP_SUMMARY"; fi
if [ -n "$measure" ]; then
  mkdir -p "$measure"
  printf '{"archive": "%s", "archive_bytes": %s, "unpacked_bytes": %s, "level_open_seconds": %s}\n' \
    "${archive##*/}" "$archive_bytes" "$((unpacked_kb * 1024))" "$opened_at" > "$measure/${archive##*/}.json"
fi
