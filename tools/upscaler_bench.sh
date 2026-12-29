#!/usr/bin/env bash
# Measures TSR and vendors' upscalers on a project's level (plugins/installed/tests/gpu_local/upscaler_bench.rs says how).
#   tools/upscaler_bench.sh <project folder> <output folder> <plugin folder>...
# A plugin folder is a checkout of an upscaler's plugin (Plugin_DLSS, Plugin_FSR). The plugins are members of
# the workspace for the run, and the checkout is left as it was found. PROFILE names a cargo profile, BUILD=1
# builds and stops there.
set -euo pipefail
project="$(cd "$1" && pwd)"; out="$2"; shift 2
cd "$(dirname "$0")/.."
copies=plugins/.project/upscaler-bench
test=plugins/installed/tests/upscaler_bench_vendors.rs
keep="$(mktemp -d)"
cp plugins/installed/Cargo.toml "$keep/installed.toml"; cp Cargo.toml "$keep/root.toml"; cp Cargo.lock "$keep/"
restore() {
  cp "$keep/root.toml" Cargo.toml
  cp "$keep/Cargo.lock" Cargo.lock
  cp "$keep/installed.toml" plugins/installed/Cargo.toml
  rm -rf "$copies" "$test" "$keep"
}
trap restore EXIT
members=""; dependencies=""; vendors=""
: > "$test"
for plugin in "$@"; do
  value() { sed -n "s/^$1 = \"\(.*\)\"/\1/p" "$plugin/pulsar-plugin.toml" | head -1; }
  id="$(value id)"; root="$(value root)"; name="${id##*.}"
  mkdir -p "$copies/$name"
  (cd "$plugin" && tar c --exclude=.git --exclude=target .) | tar x -C "$copies/$name"
  for manifest in $(cd "$copies/$name" && ls Cargo.toml */Cargo.toml); do
    members+="\"$copies/$name$(dirname "/$manifest" | sed 's|/$||')\", "
  done
  dependencies+="$root = { path = \"../../$copies/$name\" }\n"
  vendors+="${vendors:+,}$name"
  echo "use $root as _;" >> "$test"
done
printf '#[path = "%s.rs"]\nmod %s;\n' common/session session gpu_local/upscaler_bench upscaler_bench >> "$test"
sed -i "0,/^members = \[/s||members = [ $members|" Cargo.toml
sed -i "0,/^\[dev-dependencies\]/s||[dev-dependencies]\n$dependencies|" plugins/installed/Cargo.toml
select=(-p installed_plugins -p scenedb_impl -p profiling_impl --features scenedb_impl/gpu)
[ -n "${PROFILE:-}" ] && select+=(--profile "$PROFILE")
cargo build "${select[@]}" --lib --test upscaler_bench_vendors
[ "${BUILD:-0}" = 1 ] && exit 0
PULSAR_BENCH_PROJECT="$project" PULSAR_BENCH_OUT="$out" UPSCALER_BENCH_VENDORS="$vendors" \
  cargo test "${select[@]}" --test upscaler_bench_vendors -- --ignored --nocapture
