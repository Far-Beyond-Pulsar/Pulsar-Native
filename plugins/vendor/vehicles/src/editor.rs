//! What the plugin registers for the editor (the `editor` feature).

use std::sync::Arc;

use engine_backend::subsystems::render::EditorLinesRegistration;
use plugin_manager::PluginEditorProvider;
use vehicles_editor::common::viewport::GuideLines;
use vehicles_editor::{PROVIDER, VehicleFilesProvider};

pub(crate) fn build(p: &mut pulsar_plugins::PluginBuilder) {
    // `.vwheel` files.
    p.add(PluginEditorProvider {
        origin: p.origin(),
        id: PROVIDER,
        create: || {
            Arc::new(VehicleFilesProvider {
                origin: pulsar_plugins::origin!(),
            })
        },
    });
    // The size guides in an editor's own 3D view; nothing in any level.
    p.add(EditorLinesRegistration {
        origin: p.origin(),
        name: "vehicles.guides",
        new: |_| Box::new(GuideLines::default()),
    });
}
