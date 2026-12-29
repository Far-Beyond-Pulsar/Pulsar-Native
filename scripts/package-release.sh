#!/usr/bin/env bash
# Build the editor for release and package it with everything it needs beside it.
#
# The release format is one archive per platform: the editor (every installed plugin linked into the
# executable), the shared framework libraries, the implementation libraries the editor loads at run
# time, Rust's std library, and on Windows DirectML (docs/public/docs/engine-dev/foundations/plugin-system.md, "Linked mode" and
# "Shared libraries"). Whatever publishes the editor builds it through this script, so there is one
# list of what ships.
#
#   scripts/package-release.sh --platform <name> [--target <triple>] [--out <dir>] [--skip-build]
#
# Without --target it builds for this machine, in the target directory's ordinary release folder.
# On Linux run it through scripts/in-linux-container.
#
# Environment:
#   SDK_DIR   a fetched shared-library SDK; the build then runs under `cargo sdk exec`
#
# Writes one archive and its .sha256 to <out>, with a manifest.json listing every file and its hash.
# The layouts are the ones Hubs released before the packages already install (docs/public/docs/engine-dev/building/ci.md):
#   Windows  pulsar_engine-<platform>.zip      one folder
#   Linux    pulsar_engine-<platform>.tar.gz   files at the top
#   macOS    pulsar_engine-<platform>.app.zip  Pulsar.app at the top, manifest in Contents/Resources
set -euo pipefail

target=""
platform=""
out="release-artifacts"
build=true
while [ $# -gt 0 ]; do
  case "$1" in
    --target) target="$2"; shift 2 ;;
    --platform) platform="$2"; shift 2 ;;
    --out) out="$2"; shift 2 ;;
    --skip-build) build=false; shift ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done
[ -n "$platform" ] || { echo "--platform is required" >&2; exit 2; }
cross_arg=()
if [ -n "$target" ]; then cross_arg=(--target "$target"); else target=$(rustc -vV | sed -n 's/^host: //p'); fi

if [[ "$target" == *linux* ]] && [ -z "${ORT_LIB_PATH:-}" ]; then
  echo "on Linux, run this through scripts/in-linux-container" >&2
  exit 2
fi

root="$(cd "$(dirname "$0")/.." && pwd)"
cd "$root"

# The libraries linked by the editor, then the implementation libraries nothing depends on: the editor
# loads those from beside itself, so they are built in the same cargo invocation (one feature set) and
# are listed by hand. A new shared library is added here.
libraries=(wgpui_dylib ui_dylib helio_dylib reflection_dylib scenedb_api profiling_api)
implementations=(profiling_impl scenedb_impl)

exe=""
case "$target" in
  *windows*) prefix=""; ext="dll"; exe=".exe" ;;
  *apple*) prefix="lib"; ext="dylib" ;;
  *) prefix="lib"; ext="so" ;;
esac

if $build; then
  args=(build --release --locked ${cross_arg[@]+"${cross_arg[@]}"} -p pulsar_engine)
  for implementation in "${implementations[@]}"; do args+=(-p "$implementation"); done
  args+=(-p pulsar_workspace_hack --features "pulsar_engine/link-plugins,scenedb_impl/gpu")
  if [ -n "${SDK_DIR:-}" ]; then
    cargo sdk exec --sdk "$SDK_DIR" -- cargo "${args[@]}"
  else
    cargo "${args[@]}"
  fi
fi

built="${CARGO_TARGET_DIR:-$root/target}${cross_arg[1]:+/$target}/release"
command -v cygpath > /dev/null && built=$(cygpath -u "$built")
version=$(sed -n '/^\[package\]/,/^\[/{s/^version *= *"\(.*\)"/\1/p;}' crates/core/engine/Cargo.toml | head -1)
stage=$(mktemp -d)
trap 'rm -rf -- "${stage:?}"' EXIT
folder="pulsar_engine-$platform"

# `package` is what the manifest's paths are relative to, `docs` where the manifest and texts go.
if [[ "$target" == *apple* ]]; then
  package="$stage/$folder/Pulsar.app"
  bin="$package/Contents/MacOS"
  docs="$package/Contents/Resources"
  mkdir -p "$bin" "$docs"
  cp assets/images/logo_sqrkl_mac.icns "$docs/Pulsar.icns"
  cat > "$package/Contents/Info.plist" <<PLIST
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleName</key><string>Pulsar</string>
  <key>CFBundleIdentifier</key><string>dev.pulsar.engine</string>
  <key>CFBundleExecutable</key><string>pulsar_engine</string>
  <key>CFBundleIconFile</key><string>Pulsar</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>$version</string>
  <key>CFBundleVersion</key><string>$version</string>
  <key>LSMinimumSystemVersion</key><string>12.0</string>
  <key>NSHighResolutionCapable</key><true/>
</dict>
</plist>
PLIST
  entry="Contents/MacOS/pulsar_engine"
else
  package="$stage/$folder"
  bin="$package"
  docs="$package"
  mkdir -p "$bin"
  entry="pulsar_engine$exe"
fi

need() {
  [ -f "$1" ] || { echo "missing from the build: $1" >&2; exit 1; }
  cp "$1" "$bin/"
}

need "$built/pulsar_engine$exe"
for name in "${libraries[@]}" "${implementations[@]}"; do
  need "$built/$prefix$name.$ext"
done

# std is linked dynamically (`-C prefer-dynamic`), so the toolchain's copy for this target ships too.
libdir=$(rustc --print target-libdir --target "$target")
command -v cygpath > /dev/null && libdir=$(cygpath -u "$libdir")
shopt -s nullglob
std=("$libdir/${prefix}std-"*".$ext")
[ ${#std[@]} -eq 1 ] || { echo "expected one std library in $libdir, found ${#std[@]}" >&2; exit 1; }
need "${std[0]}"

if [[ "$target" == x86_64-pc-windows-* ]]; then
  need "$built/DirectML.dll"
elif [[ "$target" == *windows* ]] && [ -f "$built/DirectML.dll" ]; then
  cp "$built/DirectML.dll" "$bin/"
fi

# Not every distribution has these, or this version of them.
if [[ "$target" == *linux* ]]; then
  need "$ORT_LIB_PATH/libonnxruntime.so.1"
  need /usr/lib64/libcrypto.so.3
  need /usr/lib64/libssl.so.3
  needs="It needs glibc 2.28 or newer, libstdc++, X11, fontconfig, ALSA, udev, zlib, xkbcommon and a Vulkan driver."
fi

cp LICENSE.md "$docs/"
if [[ "$target" == *apple* ]]; then
  start="open Pulsar.app --args --project-path <project folder>"
else
  start="./pulsar_engine$exe --project-path <project folder>"
fi
cat > "$docs/README.txt" <<README
Pulsar Engine $version ($platform)

Keep the editor and the libraries beside it together: it does not start without them.
Every plugin is built into the executable.
${needs:-}

Open a project:

    $start

A blank project: https://github.com/Far-Beyond-Pulsar/Template-Blank
README

sha() {
  if command -v sha256sum > /dev/null; then sha256sum "$1" | cut -d' ' -f1; else shasum -a 256 "$1" | cut -d' ' -f1; fi
}

# manifest.json: what an installer (the Hub) checks and runs.
(
  cd "$package"
  files=()
  while IFS= read -r file; do files+=("${file#./}"); done < <(find . -type f ! -name manifest.json | LC_ALL=C sort)
  {
    echo "{"
    echo "  \"name\": \"pulsar_engine\","
    echo "  \"version\": \"$version\","
    echo "  \"platform\": \"$platform\","
    echo "  \"target\": \"$target\","
    echo "  \"commit\": \"$(git -C "$root" rev-parse HEAD)\","
    echo "  \"rustc\": \"$(cd "$root" && rustc --version)\","
    echo "  \"entry\": \"$entry\","
    echo "  \"files\": ["
    separator=""
    for file in "${files[@]}"; do
      printf '%s    {"path": "%s", "size": %s, "sha256": "%s"}' "$separator" "$file" "$(wc -c < "$file" | tr -d ' ')" "$(sha "$file")"
      separator=$',\n'
    done
    printf '\n  ]\n}\n'
  } > "$docs/manifest.json"
)

mkdir -p "$out"
out=$(cd "$out" && pwd)
case "$target" in
  *windows*)
    archive="$folder.zip"
    rm -f -- "$out/$archive"
    if command -v 7z > /dev/null; then
      (cd "$stage" && 7z a -tzip -bd "$(cygpath -w "$out/$archive")" "$folder" > /dev/null)
    else
      # Windows' own tar writes zip archives; Git's GNU tar does not.
      (cd "$stage" && "$(cygpath -u "$SYSTEMROOT")/System32/tar.exe" -a -cf "$(cygpath -w "$out/$archive")" "$folder")
    fi
    ;;
  *apple*)
    archive="$folder.app.zip"
    rm -f -- "$out/$archive"
    ditto -c -k --keepParent "$package" "$out/$archive"
    ;;
  *)
    archive="$folder.tar.gz"
    (cd "$package" && tar -czf "$out/$archive" -- *)
    ;;
esac
(cd "$out" && echo "$(sha "$archive")  $archive" > "$archive.sha256")
echo "packaged $out/$archive"
ls -l "$bin"
