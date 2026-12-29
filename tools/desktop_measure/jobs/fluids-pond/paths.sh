# the shared libraries the programs load: the slot's release folder and Rust's own
rel=$(cygpath "$CARGO_TARGET_DIR")/release
export PATH="$rel:$(cygpath "$(rustc --print target-libdir)"):$PATH"
built() { grep -o '"executable":"[^"]*"' /d/pulsar-builds/fluids-pond/logs/build-all.json | cut -d'"' -f4 | sed 's/\\\\/\//g' | grep "$1" | tail -1; }
