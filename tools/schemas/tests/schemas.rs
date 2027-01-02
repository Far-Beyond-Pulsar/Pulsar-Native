use std::collections::BTreeMap;
use std::path::Path;

use schemars::{schema_for, JsonSchema, Schema};

/// `Pulsar.toml`, the project descriptor. Tables and keys not described here
/// are read by other parts of the engine.
#[derive(JsonSchema)]
#[schemars(title = "Pulsar.toml")]
#[allow(dead_code)]
struct PulsarToml {
    /// The project's identity.
    project: Option<pulsar_project::descriptor::ProjectTable>,
    /// Engine plugins turned on (`true`) or off (`false`), by id.
    plugins: Option<BTreeMap<String, bool>>,
    /// Packages the project uses, by id.
    packages: Option<BTreeMap<String, package_manager::PackageTable>>,
}

fn schemas() -> [(&'static str, Schema); 8] {
    [
        (
            "keybindings",
            schema_for!(ui_keybindings::utils::file::KeybindingsFile),
        ),
        ("language-server", schema_for!(pulsar_language::ServerFile)),
        ("pulsar", schema_for!(PulsarToml)),
        ("pulsar-package", schema_for!(package_manager::ManifestFile)),
        (
            "pulsar-plugin",
            schema_for!(pulsar_plugins::PluginDescriptor),
        ),
        (
            "regression-cases",
            schema_for!(render_regress::manifest::CasesFile),
        ),
        ("trait", schema_for!(ui_types_common::TraitAsset)),
        ("zones", pulsar_game::zones::file_schema()),
    ]
}

/// Run with `UPDATE_SCHEMAS=1` to write the files again after a change to the
/// types.
#[test]
fn the_schema_files_describe_the_types() {
    let mut stale = Vec::new();
    for (name, schema) in schemas() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("{name}.schema.json"));
        let mut schema = serde_json::to_string_pretty(&schema).unwrap();
        schema.push('\n');
        if std::env::var_os("UPDATE_SCHEMAS").is_some() {
            engine_fs::virtual_fs::save_file(&path, schema.as_bytes()).unwrap();
        }
        let file = engine_fs::virtual_fs::read_to_string(&path).unwrap_or_default();
        if file.replace("\r\n", "\n") != schema {
            stale.push(name);
        }
    }
    assert!(
        stale.is_empty(),
        "run this test with UPDATE_SCHEMAS=1: {stale:?}"
    );
}
