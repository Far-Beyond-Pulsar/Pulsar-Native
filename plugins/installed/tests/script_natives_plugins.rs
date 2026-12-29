//! Natives follow the enabled plugins, for callers that never start a script
//! runtime (the editor's compilers, checks and language servers). A test binary
//! of its own: the plugin set is process-wide.

#![expect(clippy::disallowed_methods)]

use installed_plugins as _;

use pulsar_script_vm::{NativeRegistry, TypeRegistry};

const NATIVE: &str = "ScoreComponent::of";

#[test]
fn natives_and_types_follow_the_enabled_plugins() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    std::fs::write(
        root.join("Pulsar.toml"),
        "[project]\nname = \"No Gameplay\"\nengine_version = \"nightly\"\n\
         [plugins]\n\"pulsar.gameplay\" = false\n",
    )
    .unwrap();
    let without = || pulsar_plugins::activate_project(root, engine_state::project_plugins(root));

    without();
    assert!(NativeRegistry::with_engine_natives().get(NATIVE).is_none());
    let types_without = TypeRegistry::global();

    pulsar_plugins::deactivate();
    assert!(NativeRegistry::with_engine_natives().get(NATIVE).is_some());
    let types_with = TypeRegistry::global();

    // Going back and forth keeps one registry for each set.
    without();
    assert!(NativeRegistry::with_engine_natives().get(NATIVE).is_none());
    assert!(std::ptr::eq(TypeRegistry::global(), types_without));
    pulsar_plugins::deactivate();
    NativeRegistry::with_engine_natives();
    assert!(std::ptr::eq(TypeRegistry::global(), types_with));
}
