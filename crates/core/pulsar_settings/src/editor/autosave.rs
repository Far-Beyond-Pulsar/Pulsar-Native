use pulsar_config::{ConfigManager, FieldType, NamespaceSchema, SchemaEntry, Validator};

pub const NS: &str = "editor";
pub const OWNER: &str = "autosave";

pub fn register(cfg: &'static ConfigManager) {
    let schema = NamespaceSchema::new("Autosave", "Recovery copies of unsaved levels")
        .setting(
            "enabled",
            SchemaEntry::new(
                "Keep a recovery copy of a level with unsaved changes, offered when the editor ended without saving",
                true,
            )
            .label("Autosave")
            .page("Autosave")
            .field_type(FieldType::Checkbox),
        )
        .setting(
            "interval_seconds",
            SchemaEntry::new("Seconds between recovery copies", 120_i64)
                .label("Interval")
                .page("Autosave")
                .field_type(FieldType::NumberInput {
                    min: Some(30.0),
                    max: Some(3600.0),
                    step: Some(30.0),
                })
                .validator(Validator::int_range(30, 3600)),
        );
    let _ = cfg.register(NS, OWNER, schema);
}
