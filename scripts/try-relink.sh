set -euo pipefail
stage=$PWD/st; mkdir -p "$stage"; ditto -x -k pkg/*.zip app; package=$PWD/app/Pulsar.app; bin=$package/Contents/MacOS; target=aarch64-apple-darwin
need() { [ -f "$1" ] || { echo "missing $1" >&2; exit 1; }; cp "$1" "$bin/"; }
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
ls -l "$bin"; mkdir out; ditto -c -k --keepParent "$package" out/pulsar_engine-macos-arm64.app.zip
