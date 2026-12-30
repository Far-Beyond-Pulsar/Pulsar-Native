# steps.sh build | editor | package | game: the four steps of the job, from the root of the checkout.
set -eo pipefail
export R="$(cygpath -m "$CARGO_TARGET_DIR")/release"; LIBS="$(cygpath -m "$(rustc --print target-libdir)")"; PATH="$(cygpath "$R"):$(cygpath "$LIBS"):$PATH"
PY=$(command -v python || command -v python3); PKG="$(cygpath -m "${TMPDIR:-${TMP:-/tmp}}")/animated_menu_package"
case "$1" in
build) cargo build --release --locked -p pulsar_engine -p pulsar_package -p profiling_impl -p scenedb_impl -p pulsar_workspace_hack --features "pulsar_engine/link-plugins,scenedb_impl/gpu" ;;
# What a look finds does not keep the next steps from running; `game` fails for all of them.
editor) "$PY" -u job/look.py editor "$R/pulsar_engine.exe" "$LIBS" || touch "$JOB_OUT/editor-went-wrong" ;;
package) rm -rf "$PKG"; mkdir -p "$PKG"; cp -R job/project "$PKG/project"; E=0
    PULSAR_SDK="$(cygpath -m "$PWD")" CARGO_TARGET_DIR="$PKG/target" RUST_LOG=warn "$R/pulsar.exe" package --project "$PKG/project" --out "$PKG/out" --profile shipping --report "$JOB_OUT/package.json" > "$JOB_OUT/package.txt" 2>&1 || E=$?
    grep -v "phase:" "$JOB_OUT/package.txt" | tail -12 | cut -c1-600; rm -rf "$PKG/target" "$PKG/project"; [ $E = 0 ]; ls -la "$PKG/out" ;;
game) E=0; GAME="$(find "$PKG/out" -maxdepth 1 -name "*_game.exe" | head -1)"; [ -n "$GAME" ] || { echo "no game program"; ls "$PKG/out"; exit 1; }
    # Its own folder has every library it needs, so it gets the plain search path.
    PATH="$(cygpath "$WINDIR")/System32:$(cygpath "$WINDIR"):$(dirname "$(command -v "$PY")")" "$PY" -u job/look.py game "$(cygpath -m "$GAME")" || E=$?
    rm -rf "$PKG"; [ $E = 0 ] && [ ! -e "$JOB_OUT/editor-went-wrong" ] ;;
esac
