use pulsar_config::{ConfigManager, FieldType, NamespaceSchema, SchemaEntry, Validator};

pub const NS: &str = "editor";
pub const OWNER: &str = "advanced";
/// How many asset preparation jobs may run at once (`asset_preparation`).
pub const ASSET_PREPARATION_JOBS: &str = "asset_preparation_jobs";

pub fn register(cfg: &'static ConfigManager) {
    let schema = NamespaceSchema::new("Advanced", "Low-level engine and editor settings")
        .setting(
            "allow_unsafe_process",
            SchemaEntry::new(
                "WARNING: Enabling this allows blueprints to execute arbitrary system commands. Only enable if you trust all blueprint sources.",
                false,
            )
            .label("Allow Shell Execution")
            .page("Advanced")
            .field_type(FieldType::Checkbox),
        )
        .setting(
            ASSET_PREPARATION_JOBS,
            SchemaEntry::new(
                "How many assets are prepared at once (impostor atlases, virtual geometry, plant cooking). The second starts only while 12 GB of memory are free.",
                1_i64,
            )
            .label("Asset Preparation Jobs")
            .page("Advanced")
            .field_type(FieldType::NumberInput {
                min: Some(1.0),
                max: Some(2.0),
                step: Some(1.0),
            })
            .validator(Validator::int_range(1, 2)),
        );

    let _ = cfg.register(NS, OWNER, schema);
}
