//! The project's own group (`.pulsar/project/project.toml`).

use pulsar_config::{ConfigManager, FieldType, NamespaceSchema, SchemaEntry};

pub const NS: &str = "project";
pub const OWNER: &str = "project";

pub fn register(cfg: &'static ConfigManager) {
    // Empty by default: any path here goes ahead of the usual default level
    // files (`pulsar_content::DEFAULT_LEVELS`).
    let schema = NamespaceSchema::new("Project", "Where the project starts").setting(
        "default_map",
        SchemaEntry::new(
            "Level the editor and the game open when nothing else names one, relative to the project folder. Empty uses scene/default.level",
            "",
        )
        .label("Default Map")
        .page("Project")
        .field_type(FieldType::TextInput {
            placeholder: Some("scene/default.level".into()),
            multiline: false,
        }),
    );
    let _ = cfg.register(NS, OWNER, schema);
}
