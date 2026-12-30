//! The saved shape of every installed component class is recorded in
//! `component_schemas.json`. A class whose saved fields change must raise its
//! version and mark the change, so that data saved before still loads
//! (`docs/public/docs/engine-dev/scene-data/file-formats.md`).
//!
//! `PULSAR_SCHEMA_WRITE=1` rewrites the file. It still fails on a shape that
//! changed without a new version.

use std::collections::BTreeMap;
use std::path::PathBuf;

use pulsar_world_registry::schema::Field;
use serde::{Deserialize, Serialize};

// Linked, so the plugins' root crates install them here.
use installed_plugins as _;

const HOW: &str = "`PULSAR_SCHEMA_WRITE=1 cargo test -p installed_plugins \
                   --test plugin_contracts component_schemas::`";

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Shape {
    version: u32,
    /// `name: type`, a `#[sub_props]` group's fields as `group.name: type`.
    fields: Vec<String>,
}

fn list(prefix: &str, fields: &[Field], out: &mut Vec<String>) {
    for field in fields {
        let name = format!("{prefix}{}", field.name);
        out.push(format!("{name}: {}", field.ty));
        list(&format!("{name}."), field.nested, out);
    }
}

fn current() -> BTreeMap<String, Shape> {
    pulsar_world_registry::registered_world_component_classes()
        .filter_map(pulsar_world_registry::world_component)
        .map(|class| {
            let mut fields = Vec::new();
            list("", class.schema.fields, &mut fields);
            let shape = Shape {
                version: class.schema.version,
                fields,
            };
            (class.class_name.to_string(), shape)
        })
        .collect()
}

/// What a class that changed against `recorded` without a new version did.
fn unversioned(
    recorded: &BTreeMap<String, Shape>,
    current: &BTreeMap<String, Shape>,
) -> Vec<String> {
    current
        .iter()
        .filter_map(|(class, now)| {
            let before = recorded.get(class)?;
            if before == now || now.version > before.version {
                return None;
            }
            let gone = before.fields.iter().filter(|f| !now.fields.contains(f));
            let new = now.fields.iter().filter(|f| !before.fields.contains(f));
            let changes: Vec<String> = gone
                .map(|field| format!("-{field}"))
                .chain(new.map(|field| format!("+{field}")))
                .collect();
            Some(format!(
                "{class} (version {}, recorded {}): {}",
                now.version,
                before.version,
                changes.join(", ")
            ))
        })
        .collect()
}

#[test]
fn a_changed_component_shape_has_a_new_version() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/component_schemas.json");
    let current = current();
    let recorded: Option<BTreeMap<String, Shape>> = std::fs::read_to_string(&path)
        .ok()
        .map(|text| serde_json::from_str(&text).expect("component_schemas.json"));

    if let Some(recorded) = &recorded {
        let changed = unversioned(recorded, &current);
        assert!(
            changed.is_empty(),
            "These components' saved fields changed without a new version, so data saved \
             before would load wrong. Raise `#[engine_class(version = N)]` and mark each \
             change (`#[was]`, `#[removed]`, `#[added]`, `#[upgrade]`):\n{}",
            changed.join("\n")
        );
    }

    if std::env::var_os("PULSAR_SCHEMA_WRITE").is_some() {
        let mut text = serde_json::to_string_pretty(&current).unwrap();
        text.push('\n');
        std::fs::write(&path, text).unwrap();
        return;
    }
    assert_eq!(
        recorded.as_ref(),
        Some(&current),
        "component_schemas.json is out of date. Rewrite it with {HOW} and commit it."
    );
}
