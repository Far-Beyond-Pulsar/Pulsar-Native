//! Settings of the editor's UI framework (Editor Settings > UI).

use pulsar_config::{ConfigManager, FieldType, NamespaceSchema, SchemaEntry};

pub const NS: &str = "editor";
pub const OWNER: &str = "ui";
/// Draw and present windows on the framework's compositor thread.
pub const COMPOSITOR_THREAD: &str = "compositor_thread";

pub fn register(cfg: &'static ConfigManager) {
    let schema = NamespaceSchema::new("UI", "How the editor's interface is drawn").setting(
        COMPOSITOR_THREAD,
        SchemaEntry::new(
            "Present windows from a separate thread, so neither the interface nor the 3D viewport waits for the display or for each other. Windows only.",
            true,
        )
        .label("Compositor thread")
        .page("UI")
        .field_type(FieldType::Checkbox)
        .requires_restart(),
    );
    let _ = cfg.register(NS, OWNER, schema);
}
