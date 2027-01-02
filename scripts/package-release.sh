#!/usr/bin/env bash
# Build the editor for release and package it with everything it needs beside it.
#
# The release format is one archive per platform: the editor (every installed plugin linked into the
# executable), the shared framework libraries, the implementation libraries the editor loads at run
# time, Rust's std library, on Windows DirectML (docs/public/docs/engine-dev/foundations/plugin-system.md, "Linked mode" and
# "Shared libraries"), and the engine SDK that games are built from, in sdk/ beside the editor
# (docs/public/docs/engine-dev/building/game-build.md). Whatever publishes the editor builds it through this script, so there is one
# list of what ships.
#
#   scripts/package-release.sh --platform <name> [--target <triple>] [--out <dir>] [--symbols <dir>] [--skip-build]
#
# On Linux and macOS the packaged programs are stripped of their symbol tables. With --symbols, what reads
# their crash dumps goes into <dir>, with a builds.txt that names each build. (Windows has it in .pdb files
# beside the build.)
#
# Without --target it builds for this machine, in the target directory's ordinary release folder.
# On Linux run it through scripts/in-linux-container.
#
# Environment:
#   SDK_DIR   a fetched shared-library SDK; the build then runs under `cargo sdk exec`
#   the credentials of scripts/sign-release.sh, to sign the Windows and macOS packages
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
symbols=""
build=true
while [ $# -gt 0 ]; do
  case "$1" in
    --target) target="$2"; shift 2 ;;
    --platform) platform="$2"; shift 2 ;;
    --out) out="$2"; shift 2 ;;
    --symbols) symbols="$2"; shift 2 ;;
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

# shellcheck source=scripts/sign-release.sh
source scripts/sign-release.sh
# Still readable here, no longer inherited by cargo or anything it runs.
export -n "${SIGNING_VARIABLES[@]}"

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

stage=$(mktemp -d)
finish() {
  rm -rf -- "${stage:?}"
  # After a failed build too: stopping waits for the crates still being saved, which die with the container.
  if [ "${RUSTC_WRAPPER:-}" = sccache ]; then sccache --show-stats && sccache --stop-server > /dev/null || true; fi
}
trap finish EXIT

if $build; then
  args=(build --release --locked ${cross_arg[@]+"${cross_arg[@]}"} -p pulsar_engine)
  for implementation in "${implementations[@]}"; do args+=(-p "$implementation"); done
  args+=(-p pulsar_workspace_hack --features "pulsar_engine/link-plugins,scenedb_impl/gpu")
  if [ -n "${SDK_DIR:-}" ]; then
    cargo sdk exec --sdk "$SDK_DIR" -- cargo "${args[@]}"
  else
    cargo "${args[@]}"
  fi
  # The compiler wrapper that sends compiles to a build cluster: the editor looks for it beside itself.
  # It is of Nebula's own workspace, and stands alone, without the engine's shared std.
  RUSTFLAGS="" cargo build --release --locked ${cross_arg[@]+"${cross_arg[@]}"} -p nebula-rustc \
    --manifest-path crates/external/nebula/Cargo.toml --target-dir "${CARGO_TARGET_DIR:-$root/target}/nebula"
fi

built="${CARGO_TARGET_DIR:-$root/target}${cross_arg[1]:+/$target}/release"
command -v cygpath > /dev/null && built=$(cygpath -u "$built")
wrapper="${CARGO_TARGET_DIR:-$root/target}/nebula${cross_arg[1]:+/$target}/release"
command -v cygpath > /dev/null && wrapper=$(cygpath -u "$wrapper")
version=$(sed -n '/^\[package\]/,/^\[/{s/^version *= *"\(.*\)"/\1/p;}' crates/core/engine/Cargo.toml | head -1)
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
need "$wrapper/nebula-rustc$exe"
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

# The symbol tables are a large part of every program and nothing needs them to run, so they are not in
# the package. Only what is built here: the other libraries are as their makers shipped them. Before the
# macOS libraries are changed and signed below.
if [[ "$target" != *windows* ]]; then
  stripped=(pulsar_engine nebula-rustc)
  for name in "${libraries[@]}" "${implementations[@]}"; do stripped+=("$prefix$name.$ext"); done
  if [ -n "$symbols" ]; then
    mkdir -p "$symbols"
    echo "commit $(git -C "$root" rev-parse HEAD)" > "$symbols/builds.txt"
  fi
  for name in "${stripped[@]}"; do
    file="$bin/$name"
    chmod u+w "$file"
    if [[ "$target" == *apple* ]]; then
      # The whole file: atos reads it, and its UUID is the one a crash report names.
      if [ -n "$symbols" ]; then
        cp "$file" "$symbols/$name"
        build=$(dwarfdump --uuid "$file" | awk '{print $2}' | tr -d - | tr '[:upper:]' '[:lower:]')
        echo "$build $name" >> "$symbols/builds.txt"
      fi
      strip -x "$file"
      codesign --force --sign - "$file" # stripping broke the signature
    else
      if [ -n "$symbols" ]; then
        objcopy --only-keep-debug "$file" "$symbols/$name.debug"
        build=$(readelf -n "$file" | sed -n 's/.*Build ID: //p')
        echo "${build:-unknown} $name.debug" >> "$symbols/builds.txt"
      fi
      strip --strip-all "$file" # the dynamic symbols, which loading needs, stay
    fi
  done
fi

# On macOS a library is looked for at the path it was built at, unless its name says otherwise, and no other
# Mac has that path or Homebrew's OpenSSL. So OpenSSL ships too, and every file looks beside itself.
if [[ "$target" == *apple* ]]; then
  loaded_paths() { otool -L "$1" | sed -n 's/^[[:space:]]\{1,\}\(.*\) (compatibility version.*/\1/p'; }
  for path in $(loaded_paths "$bin/pulsar_engine" | grep '/lib\(ssl\|crypto\)[^/]*$'); do need "$path"; done
  chmod u+w "$bin"/*.dylib
  # Changed outside the app bundle: signing its program there would sign the whole unfinished bundle.
  mkdir "$stage/relinked"
  for file in "$bin/pulsar_engine" "$bin"/*.dylib; do
    mv "$file" "$stage/relinked/"
    file="$stage/relinked/$(basename "$file")"
    changes=(-id "@rpath/$(basename "$file")") # ignored for the program, which has no name of its own
    for path in $(loaded_paths "$file"); do
      name=$(basename "$path")
      if [ -f "$bin/$name" ] || [ -f "$stage/relinked/$name" ]; then changes+=(-change "$path" "@rpath/$name"); fi
    done
    install_name_tool "${changes[@]}" "$file"
    # Homebrew's libraries have no search path. The others have this one already, which is an error.
    install_name_tool -add_rpath @loader_path "$file" 2> /dev/null || true
    codesign --force --sign - "$file" # the changes broke the signature
    mv "$file" "$bin/"
  done
fi

# Not every distribution has these, or this version of them.
if [[ "$target" == *linux* ]]; then
  need "$ORT_LIB_PATH/libonnxruntime.so.1"
  need /usr/lib64/libcrypto.so.3
  need /usr/lib64/libssl.so.3
  needs="It needs glibc 2.28 or newer, libstdc++, X11, fontconfig, ALSA, udev, zlib, xkbcommon and a Vulkan driver."
fi

# The engine SDK (`pulsar_project::sdk`): the sources a game is built from, where the editor looks
# for them. It is the same for every target, so the exporter is built for and run on this machine.
native() {
  if command -v cygpath > /dev/null; then cygpath -w "$1"; else printf '%s\n' "$1"; fi
}
PULSAR_SDK="$(native "$root")" cargo run --locked -p pulsar_project --bin pulsar-sdk-export -- "$(native "$bin/sdk")" "$(git -C "$root" rev-parse HEAD)"

cp LICENSE.md "$docs/"
scripts/package-examples.sh "$docs/examples"

# The licences of everything shipped: the crates the editor links, and what Cargo does not know about.
python=""
for candidate in python3 python; do
  if "$candidate" -c 'import sys; sys.exit(sys.version_info < (3, 6))' 2> /dev/null; then python=$candidate; break; fi
done
[ -n "$python" ] || { echo "the licence notices need Python 3" >&2; exit 1; }
licences="$root/crates/core/pulsar_platforms/licenses"
# Python on Windows does not read Git Bash's paths.
extra=(--extra "ONNX Runtime=$(native "$licences/onnxruntime.txt")")
extra+=(--extra "Rust standard library (MIT OR Apache-2.0)=$(native "$licences/spdx/Apache-2.0.txt")")
if [ -f "$bin/DirectML.dll" ]; then extra+=(--extra "DirectML=$(native "$licences/DirectML.txt")"); fi
if [[ "$target" == *linux* ]]; then extra+=(--extra "OpenSSL (Copyright The OpenSSL Project Authors)=$licences/spdx/Apache-2.0.txt"); fi
roots=(--root pulsar_engine --root pulsar_workspace_hack)
for implementation in "${implementations[@]}"; do roots+=(--root "$implementation"); done
"$python" -I "$(native "$root/scripts/third-party-notices.py")" --target "$target" \
  --features "pulsar_engine/link-plugins,scenedb_impl/gpu" "${roots[@]}" "${extra[@]}" \
  --out "$(native "$docs/THIRD-PARTY-NOTICES.txt")"
# The standard library's copyright notices, as the toolchain that built it states them.
rust_notices="$(rustc --print sysroot)/share/doc/rust/COPYRIGHT-library.html"
command -v cygpath > /dev/null && rust_notices=$(cygpath -u "$rust_notices")
if [ -f "$rust_notices" ]; then
  cp "$rust_notices" "$docs/RUST-STD-COPYRIGHT.html"
else
  echo "the toolchain has no $rust_notices: the notices name the standard library's licences only" >&2
fi
# Signed before manifest.json hashes them. A library another vendor signed keeps that signature.
if signing_wanted "$target"; then
  signing="$stage/signing"
  mkdir -p "$signing"
  ours=()
  for name in "${libraries[@]}" "${implementations[@]}"; do ours+=("$bin/$prefix$name.$ext"); done
  ours+=("$bin/$(basename "${std[0]}")")
  ours+=("$bin/nebula-rustc$exe")
  if [[ "$target" == *apple* ]]; then
    # codesign takes what is in Contents/MacOS for code. The SDK's sources go in Resources, with a
    # link where the editor looks for them.
    mv "$bin/sdk" "$docs/sdk"
    ln -s ../Resources/sdk "$bin/sdk"
    sign_macos_libraries "$signing" "${ours[@]}"
  else
    sign_windows "$signing" "$bin/pulsar_engine$exe" "${ours[@]}"
  fi
else
  case "$target" in
    *windows* | *apple*) echo "::warning::no signing credentials: the $platform package is not signed" ;;
  esac
fi

if [[ "$target" == *apple* ]]; then
  start="open Pulsar.app --args --project-path <project folder>"
else
  start="./pulsar_engine$exe --project-path <project folder>"
fi
cat > "$docs/README.txt" <<README
Pulsar Engine $version ($platform)

Keep the editor and the libraries beside it together: it does not start without them.
The licences of what it contains are in LICENSE.md and THIRD-PARTY-NOTICES.txt.
Every plugin is built into the executable.
The sdk folder holds the engine sources your game is built from. Building a game needs Rust
(https://rustup.rs).
${needs:-}

Open a project:

    $start

The examples folder holds three small finished games: coin_run, first_person and platformer_2d. Copy one
to a folder of your own, open the copy and press Play. None of them needs Rust.

A blank project: https://github.com/Far-Beyond-Pulsar/Template-Blank
README

shasum256=(sha256sum)
command -v sha256sum > /dev/null || shasum256=(shasum -a 256)
sha() {
  "${shasum256[@]}" "$1" | cut -d' ' -f1
}

# manifest.json: what an installer (the Hub) checks and runs.
(
  cd "$package"
  # The SDK is thousands of files: they are hashed and measured in batches, not a process each.
  # Signing the bundle rewrites its executable and this manifest is sealed into the bundle, so a
  # signed app's executable is left to its signature.
  skip=()
  if [[ "$target" == *apple* ]] && signing_wanted "$target"; then skip=(! -path "./$entry"); fi
  find . -type f ${skip[@]+"${skip[@]}"} -print0 | LC_ALL=C sort -z > "$stage/files"
  xargs -0 wc -c < "$stage/files" > "$stage/sizes"
  xargs -0 "${shasum256[@]}" < "$stage/files" > "$stage/hashes"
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
    # Every path starts with "./", which tells wc's "total" lines apart from files.
    awk '
      FNR == NR { size = $1; sub(/^ *[0-9]+ /, ""); if (index($0, "./") == 1) sizes[$0] = size; next }
      {
        hash = $1; sub(/^[0-9a-f]+ [ *]/, "")
        printf "%s    {\"path\": \"%s\", \"size\": %s, \"sha256\": \"%s\"}", separator, substr($0, 3), sizes[$0], hash
        separator = ",\n"
      }
    ' "$stage/sizes" "$stage/hashes"
    printf '\n  ]\n}\n'
  } > "$docs/manifest.json"
)

if [[ "$target" == *apple* ]] && signing_wanted "$target"; then
  sign_macos_bundle "$stage/signing" "$package"
fi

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
