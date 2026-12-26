//! How a texture group's textures are held in video memory: the project's `<group>_residency`
//! keys of the Texture Quality owner, and what the renderer needs to know of them.
//!
//! The keys are the Texture Quality page's (`helio_component::texture_groups` registers and reads
//! them, with the group registry); this module holds only their names and the one question
//! two crates ask without owning the groups: *is the tiled read needed?* The shader that reads
//! the scene texture table is built with the tiled path only when it is (the table's read is
//! the hot path of every kind, and a read that can be tiled costs more than one that cannot,
//! `docs/public/docs/engine-dev/memory/texture-streaming.md`, "Tiles"), and the loader of a texture asks the
//! same question before it holds one tiled, so the two cannot disagree.

use pulsar_config::{ConfigManager, ConfigValue};

/// The project settings owner of the Texture Quality page.
pub const OWNER: &str = "texture_quality";
/// What a group's id is followed by in the key that sets its residency.
pub const KEY_SUFFIX: &str = "_residency";
/// The value that holds a group's textures whole (the default: the key may be absent).
pub const WHOLE: &str = "whole";
/// The value that holds a group's textures as tiles in the shared page pool.
pub const TILED: &str = "tiled";

/// The key that sets the residency of group `group`.
pub fn key(group: &str) -> String {
    format!("{group}{KEY_SUFFIX}")
}

/// Whether any group of the project says [`TILED`]. A project that sets no residency key has none.
pub fn any_group_tiled(cfg: &ConfigManager) -> bool {
    let Some(settings) = cfg.list_settings(super::streaming::NS, OWNER) else {
        return false;
    };
    settings.iter().any(|info| {
        info.key.ends_with(KEY_SUFFIX)
            && matches!(cfg.get(super::streaming::NS, OWNER, &info.key), Ok(ConfigValue::String(value)) if value == TILED)
    })
}

/// Whether the read of the scene texture table must be able to read tiled textures: on a device
/// that cannot bind an array of textures (`binding_arrays` false) every texture that can be tiled
/// is, so always; otherwise only where a group asks for it. The one answer both the shader and
/// the loader use.
pub fn tiled_read_needed(binding_arrays: bool, cfg: &ConfigManager) -> bool {
    !binding_arrays || any_group_tiled(cfg)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsar_config::{NamespaceSchema, SchemaEntry};

    fn config(keys: &[(&str, &str)]) -> &'static ConfigManager {
        let cfg: &'static ConfigManager = Box::leak(Box::new(ConfigManager::new()));
        let mut schema = NamespaceSchema::new("Texture Quality", "");
        for group in ["color", "normal", "data"] {
            schema = schema.setting(key(group), SchemaEntry::new("residency", WHOLE));
            schema = schema.setting(
                format!("{group}_max_size"),
                SchemaEntry::new("size", -1_i64),
            );
        }
        cfg.register(super::super::streaming::NS, OWNER, schema)
            .expect("registers");
        for (name, value) in keys {
            cfg.owner_handle(super::super::streaming::NS, OWNER)
                .expect("registered")
                .set(name, value.to_string())
                .expect("sets");
        }
        cfg
    }

    #[test]
    fn a_project_with_no_residency_key_needs_the_tiled_read_only_without_binding_arrays() {
        let cfg = config(&[]);
        assert!(!any_group_tiled(cfg));
        assert!(
            !tiled_read_needed(true, cfg),
            "a device that binds arrays reads whole textures, as it always did"
        );
        assert!(
            tiled_read_needed(false, cfg),
            "a device that cannot tiles every texture that can be"
        );
        let bare: &'static ConfigManager = Box::leak(Box::new(ConfigManager::new()));
        assert!(
            !any_group_tiled(bare),
            "no owner registered: nothing is tiled"
        );
    }

    #[test]
    fn any_group_saying_tiled_needs_it_and_only_the_residency_keys_count() {
        for group in ["color", "normal", "data"] {
            let cfg = config(&[(&key(group), TILED)]);
            assert!(any_group_tiled(cfg), "{group}");
            assert!(tiled_read_needed(true, cfg));
        }
        // A key that is not a residency one, with the word, is not an opt-in.
        let cfg = config(&[("color_max_size", TILED)]);
        assert!(!any_group_tiled(cfg));
        let cfg = config(&[(&key("color"), TILED), (&key("color"), WHOLE)]);
        assert!(!any_group_tiled(cfg), "set back to whole");
        assert_eq!(key("sprites"), "sprites_residency");
    }
}
