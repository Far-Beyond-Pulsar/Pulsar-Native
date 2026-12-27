//! A project plugin's build ("Build for the editor") leaves the editor out, so
//! it must still resolve, and give the shared libraries the features the editor
//! gives them: otherwise it rewrites the libraries the running editor uses.
//! Resolves this workspace with `cargo tree`; builds nothing.

use plugin_builder::shared_features_changed;

#[test]
fn a_plugin_build_resolves_and_leaves_the_shared_libraries_alone() {
    // Any plugin root stands in for a project's. A failure that names packages
    // usually means `tools/workspace_hack` is out of date (`cargo run -p hack_gen`).
    let changed = shared_features_changed(&["fog_plugin"]).expect("cargo resolves the build");
    assert!(changed.is_empty(), "{changed:#?}");
}
