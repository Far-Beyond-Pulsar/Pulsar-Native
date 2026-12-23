//! A component class in a plugin library. Like every editor plugin, it links
//! its own static copy of the engine's world crates; its registration reaches
//! the host only once it attaches to the host's world runtime.

include!("../../widget.rs");

// The editor's plugin contract: the entry point the plugin manager calls to
// attach this library's world crates to the editor's runtimes.
pulsar_world_registry::export_world_runtime_attach!();

/// Whether the registry this library sees holds the class.
#[no_mangle]
pub extern "C" fn plugin_registry_has_widget() -> bool {
    pulsar_world_registry::registered_world_component_classes().any(|class| class == "PluginWidget")
}

/// The widget's component id as this library sees it.
#[no_mangle]
pub extern "C" fn plugin_widget_component_id() -> u64 {
    pulsar_scenedb::component_id::<PluginWidget>().0 as u64
}

/// A hash of this library's `TypeId` for an engine type, to tell whether
/// the host's `TypeId`s are the same as this library's.
#[no_mangle]
pub extern "C" fn plugin_engine_type_hash() -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    std::any::TypeId::of::<pulsar_scenedb::World>().hash(&mut hasher);
    hasher.finish()
}

// The same plugin through the root build: a descriptor and a build, linked
// statically by `installed!` or, as here, exported from the library.
pulsar_plugins::installed!("pulsar-plugin.toml", build);
pulsar_plugins::export_library!();

/// A class this plugin registers through its build.
#[engine_class_derive::engine_class(
    category = "Plugin",
    default,
    clone,
    debug,
    serialize,
    deserialize,
    no_register
)]
pub struct LibraryWidget {
    #[property]
    pub level: i32,
}

#[engine_class_derive::world_component]
impl LibraryWidget {}

/// A companion that offers to work on every import.
struct LibraryCompanion;

impl plugin_editor_api::ImportCompanion for LibraryCompanion {
    fn id(&self) -> &'static str {
        "test.library_companion"
    }
    fn offer(&self, _: &plugin_editor_api::ImportProbe) -> Option<plugin_editor_api::ImportOffer> {
        Some(plugin_editor_api::ImportOffer {
            label: "Library".into(),
            description: String::new(),
            default_enabled: true,
        })
    }
    fn run(
        &self,
        _: &plugin_editor_api::ImportCompanionContext,
    ) -> Result<Vec<plugin_editor_api::CompanionOutput>, String> {
        Ok(Vec::new())
    }
}

/// Everything the plugin registers.
pub fn build(p: &mut pulsar_plugins::PluginBuilder) {
    use pulsar_world_registry::WorldComponentClass as _;
    let origin = p.origin();
    p.add(pulsar_world_registry::WorldComponentRegistration {
        origin,
        ..LibraryWidget::REGISTRATION
    });
    p.add(asset_import::ImportCompanionRegistration {
        origin,
        companion: &LibraryCompanion,
    });
}
