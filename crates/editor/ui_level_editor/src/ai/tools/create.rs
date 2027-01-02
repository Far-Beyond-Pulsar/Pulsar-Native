//! The Create menu's entries and the World Settings' starter setups, as the
//! plugins register them ([`crate::extend::CreateEntry`],
//! [`crate::extend::EnvironmentPreset`]). The tools run the registration's own
//! function, so they do what the button does.

use super::*;
use crate::scene_edit::create::{create, create_at};
use tool_registry_macros::tool;

/// List what this project can add to a level in one step: the create entries
/// (the Create menu and the World Settings' add buttons) and the starter
/// setups of the World Settings. Pass an `id` to level_editor_create_entry.
///
/// An entry with `menu_label` is in the Create menu, one with
/// `environment_label` is an add button of the World Settings. `offered:
/// false` means that button is disabled for the level as it is now. What is
/// listed depends on the project's plugins.
#[tool(category = "level_editor", effect = "read_only")]
pub fn level_editor_list_create_entries(ctx: &ToolContext) -> Result<Value> {
    let state_arc = open_scene(ctx)?;
    let state = state_arc.read();
    let world = state.scene.world();
    let entries: Vec<Value> = crate::extend::create_entries()
        .into_iter()
        .map(|entry| {
            let mut item = json!({ "id": entry.id });
            if let Some(label) = entry.menu_label {
                item["menu_label"] = json!(label());
            }
            if let Some(label) = entry.environment_label {
                item["environment_label"] = json!(label());
            }
            if let Some(offered) = entry.offered {
                item["offered"] = json!(offered(&world));
            }
            item
        })
        .collect();
    let presets: Vec<Value> = crate::extend::environment_presets()
        .into_iter()
        .map(|preset| json!({ "id": preset.id, "label": (preset.label)() }))
        .collect();
    Ok(json!({ "entries": entries, "presets": presets }))
}

/// What the call runs, found before the level is locked.
enum Chosen {
    Entry(&'static crate::extend::CreateEntry),
    Preset(&'static crate::extend::EnvironmentPreset),
}

fn choose(entry: Option<String>, preset: Option<String>) -> Result<Chosen> {
    match (entry, preset) {
        (Some(id), None) => crate::extend::create_entry(&id)
            .map(Chosen::Entry)
            .ok_or_else(|| {
                let ids: Vec<_> = crate::extend::create_entries()
                    .iter()
                    .map(|entry| entry.id)
                    .collect();
                anyhow!(
                    "No create entry '{id}', so nothing was changed. This project has: {}",
                    ids.join(", ")
                )
            }),
        (None, Some(id)) => {
            let presets = crate::extend::environment_presets();
            let ids: Vec<_> = presets.iter().map(|preset| preset.id).collect();
            presets
                .into_iter()
                .find(|preset| preset.id == id)
                .map(Chosen::Preset)
                .ok_or_else(|| {
                    anyhow!(
                        "No starter setup '{id}', so nothing was changed. This project has: {}",
                        if ids.is_empty() {
                            "none".to_string()
                        } else {
                            ids.join(", ")
                        }
                    )
                })
        }
        _ => bail!("Pass exactly one of `entry` or `preset`; nothing was changed"),
    }
}

/// Run one create entry or starter setup, as its button does. Ids come from
/// level_editor_list_create_entries.
///
/// An entry adds what it names and selects it. A starter setup may change
/// several things and is then several undo steps: `undo_steps` in the answer
/// says how many level_editor_undo takes to take the call back.
///
/// # Arguments
/// * `entry` - Id of a create entry. Give this or `preset`.
/// * `preset` - Id of a starter setup. Give this or `entry`.
/// * `position` - Where to put what an `entry` adds, [x, y, z] in metres. Without it, the origin. Not for a `preset`.
#[tool(category = "level_editor", effect = "writes")]
pub fn level_editor_create_entry(
    ctx: &ToolContext,
    entry: Option<String>,
    preset: Option<String>,
    position: Option<[f64; 3]>,
) -> Result<Value> {
    if position.is_some() && preset.is_some() {
        bail!("A starter setup takes no `position`; nothing was changed");
    }
    if position.is_some_and(|p| p.iter().any(|v| !v.is_finite())) {
        bail!("`position` must be three finite numbers; nothing was changed");
    }
    let chosen = choose(entry, preset)?;
    let state_arc = edit_scene(ctx)?;
    let mut state = state_arc.write();
    // An add button that is not in the Create menu is disabled while not offered.
    if let Chosen::Entry(entry) = &chosen {
        let disabled = entry.menu_label.is_none()
            && entry
                .offered
                .is_some_and(|offered| !offered(&state.scene.world()));
        if disabled {
            bail!(
                "'{}' is not offered for this level as it is now (its button is disabled), \
                 so nothing was changed",
                entry.id
            );
        }
    }
    let steps_before = state.scene.recorded_steps;
    let result = match chosen {
        Chosen::Entry(entry) => match position {
            Some(position) => create_at(&mut state, entry.id, position),
            None => create(&mut state, entry.id, None),
        },
        Chosen::Preset(preset) => (preset.apply)(&mut state),
    };
    let undo_steps = state.scene.recorded_steps - steps_before;
    if !result.changed && undo_steps == 0 {
        return Ok(command_json(&result));
    }
    Ok(json!({
        "changed": true,
        "affected_ids": result.affected_ids,
        "undo_steps": undo_steps,
        "selected_object_id": scene_edit::objects::get_selected_object_id(&state.scene.world()),
    }))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::super::super::sessions;
    use super::super::execute_ai_tool;
    use super::*;

    /// A test setup of two commands.
    const TWO_STEPS: &str = "test.two_steps";

    pulsar_plugins::inventory::submit! {
        crate::extend::EnvironmentPreset {
            origin: pulsar_plugins::engine_origin!(),
            id: TWO_STEPS,
            label: || "Two steps".to_string(),
            order: 0,
            apply: |state| {
                crate::extend::create(state, "empty");
                crate::extend::create(state, "folder");
                CommandResult::ok(Vec::new())
            },
        }
    }

    struct Open {
        state: StateArc,
        level: PathBuf,
        _dir: tempfile::TempDir,
        _registry: std::sync::MutexGuard<'static, ()>,
    }

    impl Open {
        fn new() -> Self {
            let registry = sessions::registry_lock();
            let dir = tempfile::tempdir().unwrap();
            let level = dir.path().join("Create.level");
            std::fs::write(&level, "{}").unwrap();
            let state: StateArc = Arc::new(parking_lot::RwLock::new(LevelEditorState::new()));
            state.write().scene.current_scene = Some(level.clone());
            sessions::register_editor(&state);
            Self {
                state,
                level,
                _dir: dir,
                _registry: registry,
            }
        }

        fn call(&self, args: Value) -> Value {
            execute_ai_tool(&self.level, "level_editor_create_entry", args).unwrap()
        }

        fn refused(&self, args: Value) -> String {
            let refused = execute_ai_tool(&self.level, "level_editor_create_entry", args);
            let error = refused.expect_err("refused").to_string();
            assert_eq!(self.object_count(), 0, "{error}");
            error
        }

        fn object_count(&self) -> usize {
            scene_edit::objects::get_all_objects(&self.state.read().scene.world()).len()
        }

        fn undo(&self, steps: u64) {
            for _ in 0..steps {
                assert!(self.state.write().scene.undo());
            }
        }
    }

    impl Drop for Open {
        fn drop(&mut self) {
            sessions::unregister_editor(&self.state);
        }
    }

    #[test]
    fn the_list_names_the_entries_and_setups() {
        let open = Open::new();
        let listed =
            execute_ai_tool(&open.level, "level_editor_list_create_entries", json!({})).unwrap();
        let ids = |key: &str| -> Vec<String> {
            listed[key]
                .as_array()
                .unwrap()
                .iter()
                .map(|item| item["id"].as_str().unwrap().to_string())
                .collect()
        };
        assert_eq!(ids("entries"), ["empty", "folder", "camera"]);
        assert!(ids("presets").contains(&TWO_STEPS.to_string()));
    }

    #[test]
    fn an_entry_is_added_where_asked_as_one_undo_step() {
        let open = Open::new();
        let made = open.call(json!({ "entry": "empty", "position": [1.0, 2.0, 3.0] }));
        assert_eq!(made["undo_steps"], 1);
        assert_eq!(made["selected_object_id"], made["affected_ids"][0]);
        let id = made["affected_ids"][0].as_str().unwrap();
        let object = require_object(&open.state.read(), id).unwrap();
        assert_eq!(object.transform.position, [1.0, 2.0, 3.0]);

        open.undo(1);
        assert_eq!(open.object_count(), 0);
        assert!(!open.state.read().scene.can_undo());
    }

    #[test]
    fn a_setup_says_how_many_undo_steps_it_made() {
        let open = Open::new();
        let made = open.call(json!({ "preset": TWO_STEPS }));
        assert_eq!(made["undo_steps"], 2);
        assert_eq!(open.object_count(), 2);
        open.undo(2);
        assert_eq!(open.object_count(), 0);
        assert!(!open.state.read().scene.can_undo());
    }

    #[test]
    fn a_refused_call_changes_nothing() {
        let open = Open::new();
        for args in [json!({}), json!({ "entry": "empty", "preset": TWO_STEPS })] {
            assert!(open.refused(args).contains("exactly one"));
        }
        let unknown = open.refused(json!({ "entry": "dragon" }));
        assert!(unknown.contains("camera"), "{unknown}");
        assert!(open
            .refused(json!({ "preset": "dragon" }))
            .contains(TWO_STEPS));
        assert!(open
            .refused(json!({ "preset": TWO_STEPS, "position": [0.0, 0.0, 0.0] }))
            .contains("position"));

        open.state.write().scene.enter_play_mode();
        assert!(open
            .refused(json!({ "entry": "empty" }))
            .contains("Play-In-Editor is running"));
    }
}
