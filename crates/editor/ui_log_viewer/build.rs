//! Refuses `mimalloc` beside a shared `std`: code inside that library allocates with the system
//! allocator, so the executable would grow and free its blocks with another one and abort.

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    let flags = std::env::var("CARGO_ENCODED_RUSTFLAGS").unwrap_or_default();
    // The last `-C prefer-dynamic` of a build counts.
    let dynamic_std = flags
        .split('\x1f')
        .filter_map(|flag| flag.trim_start_matches("-C").strip_prefix("prefer-dynamic"))
        .next_back()
        == Some("");
    assert!(
        !(dynamic_std && std::env::var_os("CARGO_FEATURE_MIMALLOC").is_some()),
        "the `mimalloc` feature needs the static bundle: --no-default-features --features \
         static-bundle,mimalloc --config .cargo/static-bundle.toml"
    );
}
