//! The build cluster's settings (Editor Settings > Build Cluster).
//!
//! Where Nebula runs the editor's bakes, cooking, packing and compiles
//! (`docs/public/docs/engine-dev/foundations/nebula.md`). They are editor
//! settings, because the submit key must never be written into a project. The
//! key is a secret ([`super::is_secret`]): it is kept in the operating system's
//! credential store, not in a settings file. `NEBULA_COORDINATORS` and
//! `NEBULA_SUBMIT_KEY` are read when these are empty.

use pulsar_config::{ConfigManager, FieldType, NamespaceSchema, SchemaEntry};

pub const NS: &str = "editor";
pub const OWNER: &str = "nebula";
pub const COORDINATORS: &str = "coordinators";
pub const SUBMIT_KEY: &str = "submit_key";
pub const RUSTC: &str = "nebula_rustc";
/// The page of Editor Settings that holds them.
pub const PAGE: &str = "Build Cluster";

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
        .page(PAGE)
        .field_type(text("10.0.0.5:7440, 10.0.0.6:7440")),
    )
    .setting(
        SUBMIT_KEY,
        SchemaEntry::new(
            "The key that lets this editor submit builds. It is kept in your operating system's credential store, never in a file.",
            "",
        )
        .label("Submit Key")
        .page(PAGE)
        .field_type(text("printed by nebula keygen")),
    )
    .setting(
        RUSTC,
        SchemaEntry::new(
            "The program that sends compiles to the cluster. Leave it empty to use the one beside the editor. It must be of the same Nebula version as the cluster.",
            "",
        )
        .label("nebula-rustc")
        .page(PAGE)
        .field_type(text("C:/nebula/nebula-rustc.exe")),
    );
    let _ = cfg.register(NS, OWNER, schema);
}
