#!/usr/bin/env bash
# puts Rust's own std DLL beside each kept program
for d in /d/pulsar-builds/kept/vg-*/; do cp -n $(cygpath "$RUSTUP_HOME")/toolchains/1.99.1-x86_64-pc-windows-msvc/lib/rustlib/x86_64-pc-windows-msvc/lib/std-*.dll $d; done
