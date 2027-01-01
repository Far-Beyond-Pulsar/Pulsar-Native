//! The build cluster's settings (Editor Settings > Build Cluster).
//!
//! Where Nebula runs the editor's bakes, cooking, packing and compiles
//! (`docs/public/docs/engine-dev/foundations/nebula.md`). They are editor
//! settings, saved in the editor's configuration folder, because the submit key
//! must never be written into a project. `NEBULA_COORDINATORS` and
//! `NEBULA_SUBMIT_KEY` are read when these are empty.

use pulsar_config::{ConfigManager, FieldType, NamespaceSchema, SchemaEntry};

pub const NS: &str = "editor";
pub const OWNER: &str = "nebula";
pub const COORDINATORS: &str = "coordinators";
pub const SUBMIT_KEY: &str = "submit_key";

pub fn register(cfg: &'static ConfigManager) {
    let text = |placeholder: &str| FieldType::TextInput {
        placeholder: Some(placeholder.to_owned()),
        multiline: false,
    };
    let schema = NamespaceSchema::new(
        "Build Cluster",
        "Run builds on a Nebula cluster instead of on this machine",
    )
    .setting(
        COORDINATORS,
        SchemaEntry::new(
            "The addresses of the cluster's coordinators, separated by commas. Leave it empty to build on this machine.",
            "",
        )
        .label("Coordinators")
        .page("Build Cluster")
        .field_type(text("10.0.0.5:7441, 10.0.0.6:7441")),
    )
    .setting(
        SUBMIT_KEY,
        SchemaEntry::new(
            "The key that lets this editor submit builds. It is kept as plain text in the editor's configuration folder, never in a project.",
            "",
        )
        .label("Submit Key")
        .page("Build Cluster")
        .field_type(text("printed by nebula keygen")),
    );
    let _ = cfg.register(NS, OWNER, schema);
}
