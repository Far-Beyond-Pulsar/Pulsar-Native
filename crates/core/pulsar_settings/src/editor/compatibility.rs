//! The startup compatibility notice's settings (Editor Settings > Startup).
//!
//! The notice lists the known issues matching this machine
//! (`ui_loading_screen`). "Don't show this again" adds their ids here, so only
//! an issue that is not listed opens it again.

use pulsar_config::{ConfigManager, FieldType, NamespaceSchema, SchemaEntry};

pub const NS: &str = "editor";
pub const OWNER: &str = "compatibility";
/// Comma-separated ids of the issues the notice no longer shows.
pub const DISMISSED_ISSUES: &str = "dismissed_issues";

pub fn register(cfg: &'static ConfigManager) {
    let schema = NamespaceSchema::new("Startup", "What the editor shows while it starts").setting(
        DISMISSED_ISSUES,
        SchemaEntry::new(
            "Known compatibility issues the startup notice no longer shows, as comma-separated issue ids. Clear it to see them again.",
            "",
        )
        .label("Dismissed compatibility notices")
        .page("Startup")
        .field_type(FieldType::TextInput {
            placeholder: None,
            multiline: false,
        }),
    );
    let _ = cfg.register(NS, OWNER, schema);
}
