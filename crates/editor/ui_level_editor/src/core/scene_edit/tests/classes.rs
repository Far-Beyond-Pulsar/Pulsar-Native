//! Placed class instances in the editor: placement, save/load by
//! reference with overrides, migration, duplicate, history, details data.

use std::path::{Path, PathBuf};

use engine_backend::scene::{new_scene, SceneWorldExt};
use installed_plugins::lights_plugin::lights_component::LightComponent;
use pulsar_class::ClassRegistry;
use pulsar_scenedb::World;
use serde_json::{json, Value};

use super::super::{classes, components, history, level_io, objects, Transform};

fn light_json(intensity: f32) -> Value {
    let mut light = LightComponent::default();
    light.intensity.intensity = intensity;
    serde_json::to_value(light).unwrap()
}

/// A project with a `Lamp` class holding two LightComponents.
/// The fallback project root is process-wide: a test that sets it holds
/// this until it ends (panicking or not), so parallel tests don't see each
/// other's projects.
struct FallbackProjectRoot(#[expect(dead_code)] std::sync::MutexGuard<'static, ()>);

impl FallbackProjectRoot {
    fn set(root: &Path) -> Self {
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let guard = LOCK.lock().unwrap_or_else(|p| p.into_inner());
        classes::set_fallback_project_root(Some(root.to_path_buf()));
        Self(guard)
    }
}

impl Drop for FallbackProjectRoot {
    fn drop(&mut self) {
        classes::set_fallback_project_root(None);
    }
}

/// Held by tests that publish or follow class updates: a class is known by its
/// path in the project, so the Lamp of another test's project is the same one.
static CLASS_UPDATES: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

fn project_with_lamp(intensity: f32) -> (tempfile::TempDir, PathBuf) {
    let project = tempfile::tempdir().unwrap();
    let dir = project.path().join("src").join("classes").join("Lamp");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("graph_save.json"), "{}").unwrap();
    write_lamp_prefab(&dir, intensity);
    (project, dir)
}

/// Write the Lamp prefab, keeping the slot UUIDs a previous load assigned
/// (as the Blueprint editor does when it saves a class).
fn write_lamp_prefab(dir: &Path, intensity: f32) {
    let existing: Vec<Value> = std::fs::read_to_string(dir.join("prefab.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v["components"].as_array().cloned())
        .unwrap_or_default();
    let mut prefab = json!({
        "prefab_version": 1,
        "name": "Lamp",
        "components": [
            { "class_name": "LightComponent", "enabled": true, "data": light_json(intensity) },
            { "class_name": "LightComponent", "enabled": true, "data": light_json(2.0) }
        ],
        "blueprint_class": { "class_path": "", "variable_defaults": { "speed": "5.0" } }
    });
    for (i, old) in existing.iter().enumerate() {
        if let Some(id) = old.get("slot_id") {
            prefab["components"][i]["slot_id"] = id.clone();
        }
    }
    std::fs::write(dir.join("prefab.json"), prefab.to_string()).unwrap();
}

/// Slot UUID of Lamp prefab component `index` (assigned on first load).
fn slot(dir: &Path, index: usize) -> String {
    let prefab: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("prefab.json")).unwrap()).unwrap();
    prefab["components"][index]["slot_id"]
        .as_str()
        .expect("slot id assigned")
        .to_string()
}

/// The object's first enabled light instance.
fn light_instance(world: &World, id: &str) -> pulsar_scenedb::Entity {
    let owner = world.entity_for(id).unwrap();
    engine_backend::scene::attachments::enabled_components_of::<LightComponent>(world, owner)
        .first()
        .expect("LightComponent")
        .0
}

fn light(world: &World, id: &str) -> LightComponent {
    world
        .get::<LightComponent>(light_instance(world, id))
        .cloned()
        .expect("LightComponent")
}

fn children(world: &World, id: &str) -> Vec<String> {
    objects::get_children(world, id)
        .into_iter()
        .filter(|child| classes::is_generated_child(world, child))
        .collect()
}

fn place(world: &mut World, dir: &Path, x: f64) -> String {
    let transform = Transform {
        position: [x, 0.0, 0.0],
        ..Default::default()
    };
    classes::instantiate_class_dir(world, dir, &transform, None).unwrap()[0].clone()
}

#[test]
fn placing_a_class_twice_gives_two_full_instances() {
    let (_project, dir) = project_with_lamp(1.0);
    let mut scene = new_scene();
    let world = &mut scene.world;
    let a = place(world, &dir, 0.0);
    let b = place(world, &dir, 4.0);
    assert_ne!(a, b);
    for id in [&a, &b] {
        assert!(classes::is_class_root(world, id));
        assert_eq!(light(world, id).intensity.intensity, 1.0);
        let kids = children(world, id);
        assert_eq!(kids.len(), 1, "second LightComponent on a child object");
        assert_eq!(light(world, &kids[0]).intensity.intensity, 2.0);
        // The editor's component list carries the slot markers.
        let names = components::get_component_class_names(world, id);
        assert_eq!(names, ["ClassInstance", "LightComponent"]);
    }
    // Moving the root moves its generated child.
    objects::set_transform(world, &b, Some([9.0, 0.0, 0.0]), None, None);
    let kid = &children(world, &b)[0];
    let kid_entity = world.entity_for(kid).unwrap();
    assert_eq!(
        engine_backend::scene::hierarchy_transform::world_transform_of(world, kid_entity)
            .unwrap()
            .position,
        [9.0, 0.0, 0.0]
    );
}

/// What is under a part that the class makes is saved under the class's root:
/// it comes back at the same place.
#[test]
fn an_object_under_a_generated_child_is_where_it_was_after_a_reload() {
    use engine_backend::scene::hierarchy_transform::world_transform_of;

    let (project, dir) = project_with_lamp(1.0);
    let _root = FallbackProjectRoot::set(project.path());
    let registry = ClassRegistry::scan(project.path());
    let mut scene = new_scene();
    let world = &mut scene.world;
    let lamp = place(world, &dir, 4.0);
    objects::set_transform(world, &lamp, None, Some([0.0, 90.0, 0.0]), Some([2.0; 3]));
    // The class's part, moved, turned and made larger.
    let part = children(world, &lamp)[0].clone();
    objects::set_transform(
        world,
        &part,
        Some([0.0, 3.0, 1.0]),
        Some([0.0, 0.0, 90.0]),
        Some([2.0; 3]),
    );
    let mut moth = objects::get_object(world, &lamp).unwrap();
    moth.id = "moth".into();
    moth.name = "Moth".into();
    moth.children.clear();
    moth.component_instances = None;
    moth.props.clear();
    moth.transform = Transform {
        position: [1.0, 0.0, 0.0],
        ..Default::default()
    };
    objects::add_object(world, moth, Some(part));
    let at = |world: &World| world_transform_of(world, world.entity_for("moth").unwrap()).unwrap();
    let before = at(world);

    let level = project.path().join("moth.level");
    level_io::save_with_classes(world, &level, None, &registry).unwrap();
    let mut loaded = new_scene();
    level_io::load_from_file(&mut loaded.world, &level).unwrap();
    let after = at(&loaded.world);
    for axis in 0..3 {
        assert!(
            (before.position[axis] - after.position[axis]).abs() < 1.0e-4
                && (before.scale[axis] - after.scale[axis]).abs() < 1.0e-4,
            "{before:?} {after:?}"
        );
    }
    let moth = objects::get_object(&loaded.world, "moth").unwrap();
    assert_eq!(moth.parent.as_ref(), Some(&lamp));
}

#[test]
fn save_writes_only_overrides_and_load_follows_class_edits() {
    let (project, dir) = project_with_lamp(1.0);
    let registry = ClassRegistry::scan(project.path());
    let mut scene = new_scene();
    let world = &mut scene.world;
    let a = place(world, &dir, 0.0);
    let b = place(world, &dir, 1.0);

    // Override one value on a, and a variable.
    let entity = light_instance(world, &a);
    world
        .get_mut::<LightComponent>(entity)
        .unwrap()
        .intensity
        .intensity = 9.0;
    assert!(classes::set_variable(
        world,
        &a,
        "speed",
        json!(7.0),
        &registry
    ));

    let level = project.path().join("test.level");
    level_io::save_with_classes(world, &level, None, &registry).unwrap();
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&level).unwrap()).unwrap();

    // Generated children are not saved; roots carry only the class reference
    // and differences.
    assert_eq!(saved["objects"].as_array().unwrap().len(), 2);
    let a_components = saved["components"][&a].as_array().unwrap();
    assert_eq!(
        a_components.len(),
        1,
        "slot components are rebuilt, not saved"
    );
    let a_instance = &a_components[0]["data"];
    assert_eq!(
        a_instance["component_overrides"],
        json!({ slot(&dir, 0): { "intensity": { "intensity": 9.0 } } })
    );
    assert_eq!(a_instance["variable_overrides"], json!({ "speed": 7.0 }));
    let b_instance = &saved["components"][&b][0]["data"];
    assert!(b_instance.get("component_overrides").is_none());
    assert!(saved.get("blueprint_bindings").is_none());

    // Edit the class default, reload.
    write_lamp_prefab(&dir, 3.0);
    let mut reloaded = new_scene();
    let world = &mut reloaded.world;
    level_io::load_with_classes(world, &level, &registry).unwrap();
    assert_eq!(light(world, &a).intensity.intensity, 9.0, "override kept");
    assert_eq!(
        light(world, &b).intensity.intensity,
        3.0,
        "class edit reaches b"
    );
    assert_eq!(children(world, &a).len(), 1);
    assert_eq!(
        classes::class_instance(world, &a)
            .unwrap()
            .variable_overrides["speed"],
        json!(7.0)
    );

    // Saving again without edits writes the same overrides.
    level_io::save_with_classes(world, &level, None, &registry).unwrap();
    let again: Value = serde_json::from_str(&std::fs::read_to_string(&level).unwrap()).unwrap();
    assert_eq!(
        again["components"][&a][0]["data"],
        saved["components"][&a][0]["data"]
    );
}

#[test]
fn old_levels_migrate_on_load_and_save_without_the_old_fields() {
    let (project, _dir) = project_with_lamp(1.0);
    let registry = ClassRegistry::scan(project.path());
    let level = project.path().join("old.level");
    let object = |id: &str, ty: &str| {
        json!({
            "id": id, "name": id, "object_type": ty,
            "transform": { "position": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0] },
            "visible": true, "locked": false, "parent": null, "children": [], "scene_path": id, "props": {}
        })
    };
    std::fs::write(
        &level,
        json!({
            "version": "2.1",
            "objects": [object("dropped", "Blueprint"), object("bound", "Empty")],
            "components": {
                "dropped": [ { "class_name": "ScriptComponent", "enabled": true,
                               "data": { "script_asset": "D:/other/machine/src/classes/Lamp" } } ]
            },
            "blueprint_bindings": { "bound": [ { "class_name": "Lamp", "overrides": { "speed": 1.5 } } ] },
            "metadata": { "created": "", "modified": "", "editor_version": "" }
        })
        .to_string(),
    )
    .unwrap();

    let mut scene = new_scene();
    let world = &mut scene.world;
    level_io::load_with_classes(world, &level, &registry).unwrap();
    for id in ["dropped", "bound"] {
        assert!(classes::is_class_root(world, id), "{id} migrated");
        assert_eq!(
            light(world, id).intensity.intensity,
            1.0,
            "{id} has the class components"
        );
        assert!(!components::get_component_class_names(world, id)
            .contains(&"ScriptComponent".to_string()));
    }
    assert_eq!(
        classes::class_instance(world, "bound")
            .unwrap()
            .variable_overrides["speed"],
        json!(1.5)
    );

    level_io::save_with_classes(world, &level, None, &registry).unwrap();
    let text = std::fs::read_to_string(&level).unwrap();
    assert!(!text.contains("ScriptComponent"));
    assert!(!text.contains("blueprint_bindings"));
    assert!(!text.contains("script_asset"));
}

#[test]
fn duplicate_and_history_keep_the_class_link() {
    let (project, dir) = project_with_lamp(1.0);
    let registry = ClassRegistry::scan(project.path());
    let mut scene = new_scene();
    let world = &mut scene.world;
    let a = place(world, &dir, 0.0);
    let entity = light_instance(world, &a);
    world
        .get_mut::<LightComponent>(entity)
        .unwrap()
        .intensity
        .intensity = 6.0;

    // Class-aware duplicate: a new full instance with the same overrides.
    let copy = classes::duplicate_instance_with(world, &a, &registry).unwrap();
    assert!(classes::is_class_root(world, &copy));
    assert_eq!(light(world, &copy).intensity.intensity, 6.0);
    assert_eq!(children(world, &copy).len(), 1);

    // Without a resolvable class the plain copy still keeps the link.
    let plain = objects::duplicate_object(world, &a).unwrap();
    assert!(classes::class_instance(world, &plain).is_some());

    // Undo/redo snapshots restore roots and generated children.
    let snapshot = history::capture_history_snapshot(world);
    objects::clear(world);
    history::restore_history_snapshot(world, &snapshot).unwrap();
    assert!(classes::is_class_root(world, &a));
    assert_eq!(children(world, &a).len(), 1);
    assert_eq!(light(world, &a).intensity.intensity, 6.0);
    assert_eq!(
        classes::current_overrides(world, &a, &registry)
            .unwrap()
            .component_overrides[&slot(&dir, 0)],
        json!({ "intensity": { "intensity": 6.0 } })
    );
}

#[test]
fn details_view_marks_overrides_and_reverts_them() {
    let (project, dir) = project_with_lamp(1.0);
    let registry = ClassRegistry::scan(project.path());
    let mut scene = new_scene();
    let world = &mut scene.world;
    let a = place(world, &dir, 0.0);
    let entity = light_instance(world, &a);
    world
        .get_mut::<LightComponent>(entity)
        .unwrap()
        .intensity
        .intensity = 9.0;
    classes::set_variable(world, &a, "speed", json!(8.0), &registry);

    let view = classes::class_instance_view(world, &a, &registry).unwrap();
    assert!(view.resolved);
    assert_eq!(view.class_name, "Lamp");
    let speed = view.variables.iter().find(|v| v.name == "speed").unwrap();
    assert!(speed.overridden);
    assert_eq!(speed.value, json!(8.0));
    assert_eq!(view.slots.len(), 2);
    let root_slot = &view.slots[0];
    assert_eq!(root_slot.object_id.as_deref(), Some(a.as_str()));
    assert_eq!(root_slot.overridden.len(), 1);
    assert_eq!(root_slot.overridden[0].path, "intensity.intensity");
    assert_eq!(root_slot.overridden[0].default, json!(1.0));
    assert!(view.slots[1].overridden.is_empty());

    assert!(classes::revert_slot(
        world,
        &a,
        &slot(&dir, 0),
        Some("intensity.intensity"),
        &registry
    ));
    assert_eq!(light(world, &a).intensity.intensity, 1.0);
    assert!(classes::revert_variable(world, &a, "speed", &registry));
    let view = classes::class_instance_view(world, &a, &registry).unwrap();
    assert!(view.slots.iter().all(|s| s.overridden.is_empty()));
    assert!(view.variables.iter().all(|v| !v.overridden));
}

// The details panel, undo capture and variable edits run on the UI thread and
// use the definition each instance was built from. With the class's files gone
// they still answer: nothing of theirs reads them.
#[test]
fn a_built_instance_is_described_without_its_class_files() {
    let (project, dir) = project_with_lamp(1.0);
    let registry = ClassRegistry::scan(project.path());
    let mut scene = new_scene();
    let world = &mut scene.world;
    let a = place(world, &dir, 0.0);
    let entity = light_instance(world, &a);
    world
        .get_mut::<LightComponent>(entity)
        .unwrap()
        .intensity
        .intensity = 9.0;
    let variables = classes::built_definition_of(world, &a)
        .unwrap()
        .class_variables();
    let from_disk = classes::class_instance_view(world, &a, &registry).unwrap();
    let folded = classes::folded_class_instance(world, &a, &registry).unwrap();
    let first_slot = slot(&dir, 0);

    std::fs::remove_dir_all(&dir).unwrap();

    let view = classes::built_instance_view(world, &a, &variables).unwrap();
    assert_eq!(view, from_disk);
    let built = classes::folded_built_instance(world, &a).unwrap();
    assert_eq!(built.class, folded.class);
    assert_eq!(built.component_overrides, folded.component_overrides);
    assert_eq!(built.variable_overrides, folded.variable_overrides);
    let defaults = classes::built_slot_defaults(world, &a).unwrap();
    assert!(defaults.values().any(|slot| slot.slot_id == first_slot));
    assert_eq!(
        classes::set_variable_built(world, &a, "speed", json!(8.0)),
        Some(true)
    );
    assert_eq!(
        classes::class_instance(world, &a)
            .unwrap()
            .variable_overrides["speed"],
        json!(8.0)
    );
}

/// Publishing `AssetUpdated` for a class rebuilds every placed
/// instance from the new definition, keeping each instance's overrides
/// (including unsaved edits), and queues the event for a running game.
#[test]
fn class_asset_updates_rebuild_placed_instances() {
    use crate::core::asset_updates;
    use crate::state::LevelEditorState;
    use plugin_editor_api::{publish_asset_updated, AssetKind, AssetUpdated};

    let _alone = CLASS_UPDATES.lock();
    let (_project, dir) = project_with_lamp(1.0);
    let state = std::sync::Arc::new(parking_lot::RwLock::new(LevelEditorState::new()));
    let (a, b) = {
        let st = state.read();
        let mut world = st.scene.world_mut();
        let a = place(&mut world, &dir, 0.0);
        let b = place(&mut world, &dir, 1.0);
        // An unsaved edit on a.
        let entity = light_instance(&world, &a);
        world
            .get_mut::<LightComponent>(entity)
            .unwrap()
            .intensity
            .intensity = 9.0;
        (a, b)
    };
    state.write().play.pie.active = true;
    // Both of the editor's subscriptions, as the level editor holds them.
    let _subscription = asset_updates::subscribe_class_updates(state.clone());
    let _reloads = asset_updates::subscribe_asset_reloads(state.clone());

    // The Blueprint editor saves the class with a new default, then publishes.
    write_lamp_prefab(&dir, 3.0);
    let event = AssetUpdated::new(AssetKind::Blueprint).with_path(dir.clone());
    publish_asset_updated(event.clone());

    let st = state.read();
    let world = st.scene.world();
    assert_eq!(
        light(&world, &a).intensity.intensity,
        9.0,
        "the instance's own edit is kept"
    );
    assert_eq!(
        light(&world, &b).intensity.intensity,
        3.0,
        "the new class default reaches b"
    );
    assert_eq!(
        children(&world, &a).len(),
        1,
        "generated children rebuilt, not duplicated"
    );
    assert_eq!(
        st.play.pie.pending_asset_updates,
        [event.clone()],
        "forwarded to the running game"
    );
    assert_eq!(st.scene.class_updates, 1, "rebuilt once");
    drop(world);
    drop(st);
    // The all-kinds reload leaves classes to the class subscription, which
    // also does the editor's bookkeeping.
    assert_eq!(asset_updates::handle_asset_reload(&state, &event), 0);
}

/// A class edit reaches every placed instance's LIVE components: after
/// `AssetUpdated`, both instances' lights (root and generated child) have
/// the new color, and so does the light row each one uploads for the
/// renderer's scene join (`LightSourceRow`, derived on every write), with
/// nothing armed, marked or drained.
#[test]
fn class_color_edit_reaches_live_lights_and_their_render_rows() {
    use crate::core::asset_updates;
    use crate::state::LevelEditorState;
    use plugin_editor_api::{AssetKind, AssetUpdated};

    let (_project, dir) = project_with_lamp(1.0);
    let state = std::sync::Arc::new(parking_lot::RwLock::new(LevelEditorState::new()));
    let (a, b) = {
        let st = state.read();
        let mut world = st.scene.world_mut();
        let a = place(&mut world, &dir, 0.0);
        let b = place(&mut world, &dir, 4.0);
        (a, b)
    };
    let classes_before = state.read().scene.class_updates;

    // The class's lights turn red.
    let mut prefab: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("prefab.json")).unwrap()).unwrap();
    for component in prefab["components"].as_array_mut().unwrap() {
        component["data"]["color"]["color"] = json!([1.0, 0.0, 0.0, 1.0]);
    }
    std::fs::write(dir.join("prefab.json"), prefab.to_string()).unwrap();
    let touched = asset_updates::handle_asset_update(
        &state,
        &AssetUpdated::new(AssetKind::Blueprint).with_path(dir.clone()),
    );
    assert!(!touched.is_empty());
    assert_ne!(
        state.read().scene.class_updates,
        classes_before,
        "the editor is woken"
    );

    let st = state.read();
    let world = st.scene.world();
    for id in [&a, &b] {
        let kids = children(&world, id);
        assert_eq!(kids.len(), 1);
        for object in [id, &kids[0]] {
            let live = light(&world, object);
            assert_eq!(
                live.color.color,
                [1.0, 0.0, 0.0, 1.0],
                "{object}: live light"
            );
            let row = installed_plugins::lights_plugin::lights_component::LightSourceRow::of(&live);
            assert_eq!(
                row.color_intensity[..3],
                [1.0, 0.0, 0.0],
                "{object}: the uploaded light row"
            );
        }
    }
}

/// Reverting a class-slot property and setting/reverting a class variable
/// go through the normal command path, so undo brings the override back.
#[test]
fn reverts_and_variable_edits_are_undoable_commands() {
    use crate::commands::{execute_command, SceneCommand};
    use crate::state::LevelEditorState;

    let (project, dir) = project_with_lamp(1.0);
    let _root = FallbackProjectRoot::set(project.path());
    let mut state = LevelEditorState::new();
    let a = {
        let mut world = state.scene.world_mut();
        let a = place(&mut world, &dir, 0.0);
        let entity = light_instance(&world, &a);
        world
            .get_mut::<LightComponent>(entity)
            .unwrap()
            .intensity
            .intensity = 9.0;
        a
    };
    let index = components::get_component_class_names(&state.scene.world(), &a)
        .iter()
        .position(|c| c == "LightComponent")
        .unwrap();

    // Revert the slot property to the class default.
    let result = execute_command(
        &mut state,
        SceneCommand::RevertComponentProperty {
            targets: vec![(a.clone(), index)],
            class_name: "LightComponent".into(),
            prop_name: "intensity".into(),
        },
    );
    assert!(result.changed, "{}", result.no_op_reason);
    assert_eq!(light(&state.scene.world(), &a).intensity.intensity, 1.0);
    state.scene.undo();
    assert_eq!(
        light(&state.scene.world(), &a).intensity.intensity,
        9.0,
        "undo restores the override"
    );

    // Class variable: set, revert, undo.
    execute_command(
        &mut state,
        SceneCommand::SetClassVariable {
            id: a.clone(),
            name: "speed".into(),
            value: Some(json!(8.0)),
        },
    );
    assert_eq!(
        classes::class_instance(&state.scene.world(), &a)
            .unwrap()
            .variable_overrides["speed"],
        json!(8.0)
    );
    execute_command(
        &mut state,
        SceneCommand::SetClassVariable {
            id: a.clone(),
            name: "speed".into(),
            value: None,
        },
    );
    assert!(classes::class_instance(&state.scene.world(), &a)
        .unwrap()
        .variable_overrides
        .is_empty());
    state.scene.undo();
    assert_eq!(
        classes::class_instance(&state.scene.world(), &a)
            .unwrap()
            .variable_overrides["speed"],
        json!(8.0)
    );
}

/// A class rebuild lands between an edit and its undo. Undo restores
/// the instance's own overrides but builds it from the class as it is now:
/// nothing of the old definition comes back, and redo works the same way.
/// "Reset all" on the class card changes nothing until its question is
/// answered with yes, and is then one undo step.
#[gpui::test]
fn resetting_all_overrides_asks_first(cx: &mut gpui::TestAppContext) {
    use crate::state::LevelEditorState;
    use crate::ui::properties::object_type_fields::ObjectTypeFieldsSection;

    let (project, dir) = project_with_lamp(1.0);
    let _root = FallbackProjectRoot::set(project.path());
    let mut state = LevelEditorState::new();
    let id = {
        let mut world = state.scene.world_mut();
        let id = place(&mut world, &dir, 0.0);
        let entity = light_instance(&world, &id);
        world
            .get_mut::<LightComponent>(entity)
            .unwrap()
            .intensity
            .intensity = 9.0;
        id
    };
    state.scene.select_object(Some(id.clone()));
    let scene = state.scene.scene.clone();
    let state = std::sync::Arc::new(parking_lot::RwLock::new(state));
    let intensity = || light(&state.read().scene.world(), &id).intensity.intensity;

    cx.update(ui::init);
    // The section reads the class's variables on an editor task.
    cx.executor().allow_parking();
    let (section, cx) = cx.add_window_view(|window, cx| {
        ObjectTypeFieldsSection::new(id.clone(), scene, state.clone(), window, cx)
    });
    for (answer, left) in [("escape", 9.0), ("enter", 1.0)] {
        section.update_in(cx, |section, window, cx| {
            section.ask_reset_class_overrides(&id, "Lamp", window, cx);
            assert!(section.confirm.is_open(cx));
        });
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        assert_eq!(intensity(), 9.0, "asking changes nothing");
        cx.simulate_keystrokes(answer);
        assert!(!section.read_with(cx, |section, cx| section.confirm.is_open(cx)));
        assert_eq!(intensity(), left, "after {answer}");
    }
    state.write().scene.undo();
    assert_eq!(intensity(), 9.0, "one undo brings the changes back");
}

// Revert, Reset all, duplicate and undo run on the UI thread. With the class's
// files gone they still work from the definition the instances were built from.
#[test]
fn class_edits_and_undo_work_without_the_class_files() {
    use crate::commands::{execute_command, SceneCommand};
    use crate::state::LevelEditorState;

    let (project, dir) = project_with_lamp(1.0);
    let _root = FallbackProjectRoot::set(project.path());
    let mut state = LevelEditorState::new();
    let a = place(&mut state.scene.world_mut(), &dir, 0.0);
    let first_slot = slot(&dir, 0);
    let edit = |state: &mut LevelEditorState| {
        let mut world = state.scene.world_mut();
        let entity = light_instance(&world, &a);
        world
            .get_mut::<LightComponent>(entity)
            .unwrap()
            .intensity
            .intensity = 9.0;
    };
    let intensity = |state: &LevelEditorState| light(&state.scene.world(), &a).intensity.intensity;
    let run = |state: &mut LevelEditorState, command: SceneCommand| {
        let result = execute_command(state, command);
        assert!(result.changed, "{}", result.no_op_reason);
        result
    };

    std::fs::remove_dir_all(&dir).unwrap();

    edit(&mut state);
    run(
        &mut state,
        SceneCommand::RevertClassSlot {
            id: a.clone(),
            slot_id: first_slot,
            path: None,
        },
    );
    assert_eq!(intensity(&state), 1.0, "the slot is reverted");

    edit(&mut state);
    run(
        &mut state,
        SceneCommand::ResetClassOverrides { id: a.clone() },
    );
    assert_eq!(intensity(&state), 1.0, "everything is reset");
    assert!(state.scene.undo());
    assert_eq!(intensity(&state), 9.0, "undo brings the override back");

    let copy = run(
        &mut state,
        SceneCommand::DuplicateObject {
            source_id: a.clone(),
            count: 1,
            position_offset: None,
        },
    )
    .affected_ids[0]
        .clone();
    assert_eq!(children(&state.scene.world(), &copy).len(), 1);
    assert_eq!(light(&state.scene.world(), &copy).intensity.intensity, 9.0);

    // Deleting every instance leaves the history its own definition.
    run(&mut state, SceneCommand::RemoveObject { id: copy });
    run(&mut state, SceneCommand::RemoveObject { id: a.clone() });
    assert!(state.scene.undo());
    assert_eq!(children(&state.scene.world(), &a).len(), 1, "built again");
    assert_eq!(intensity(&state), 9.0);
}

// What history holds of a class is not used once the class was updated, even
// with none of it placed: undo reads the class as it is now.
#[test]
fn undoing_a_delete_after_a_class_update_builds_the_updated_class() {
    use crate::commands::{execute_command, SceneCommand};
    use crate::state::LevelEditorState;
    use plugin_editor_api::{AssetKind, AssetUpdated};

    let (project, dir) = project_with_lamp(1.0);
    let _root = FallbackProjectRoot::set(project.path());
    let mut state = LevelEditorState::new();
    let a = place(&mut state.scene.world_mut(), &dir, 0.0);
    let result = execute_command(&mut state, SceneCommand::RemoveObject { id: a.clone() });
    assert!(result.changed, "{}", result.no_op_reason);

    write_lamp_prefab(&dir, 3.0);
    let update = AssetUpdated::new(AssetKind::Blueprint).with_path(dir.clone());
    classes::apply_class_asset_update(&mut state.scene.world_mut(), &update);

    assert!(state.scene.undo());
    assert_eq!(light(&state.scene.world(), &a).intensity.intensity, 3.0);
}

#[test]
fn undo_past_a_class_rebuild_keeps_the_current_class() {
    use crate::commands::{execute_command, SceneCommand};
    use crate::state::LevelEditorState;
    use plugin_editor_api::{AssetKind, AssetUpdated};

    let (project, dir) = project_with_lamp(1.0);
    let _root = FallbackProjectRoot::set(project.path());
    let mut state = LevelEditorState::new();
    let a = place(&mut state.scene.world_mut(), &dir, 0.0);
    // An override, through an undoable command.
    let result = execute_command(
        &mut state,
        SceneCommand::SetClassVariable {
            id: a.clone(),
            name: "speed".into(),
            value: Some(json!(8.0)),
        },
    );
    assert!(result.changed, "{}", result.no_op_reason);

    // The class is saved with a new default; placed instances rebuild.
    write_lamp_prefab(&dir, 3.0);
    let update = AssetUpdated::new(AssetKind::Blueprint).with_path(dir.clone());
    assert!(!classes::apply_class_asset_update(&mut state.scene.world_mut(), &update).is_empty());
    assert_eq!(light(&state.scene.world(), &a).intensity.intensity, 3.0);

    // Undo the override, past the rebuild.
    assert!(state.scene.undo());
    {
        let world = state.scene.world();
        assert!(
            classes::class_instance(&world, &a)
                .unwrap()
                .variable_overrides
                .is_empty(),
            "the override is undone"
        );
        assert_eq!(
            light(&world, &a).intensity.intensity,
            3.0,
            "still built from the current class, not the one the edit saw"
        );
        assert_eq!(
            children(&world, &a).len(),
            1,
            "children rebuilt, not duplicated"
        );
    }
    assert!(state.scene.redo());
    {
        let world = state.scene.world();
        assert_eq!(
            classes::class_instance(&world, &a)
                .unwrap()
                .variable_overrides["speed"],
            json!(8.0),
            "redo reapplies the override"
        );
        assert_eq!(light(&world, &a).intensity.intensity, 3.0);
        assert_eq!(children(&world, &a).len(), 1);
    }
}

/// Two open levels with instances of one class. Rebuilding the first
/// must not make the second diff its instances against the new definition
/// (which would turn the old defaults into overrides and keep them).
#[test]
fn a_class_update_reaches_every_open_level() {
    use plugin_editor_api::{AssetKind, AssetUpdated};

    let (_project, dir) = project_with_lamp(1.0);
    let mut first = new_scene();
    let mut second = new_scene();
    let a = place(&mut first.world, &dir, 0.0);
    let b = place(&mut second.world, &dir, 0.0);

    write_lamp_prefab(&dir, 3.0);
    let update = AssetUpdated::new(AssetKind::Blueprint).with_path(dir.clone());
    classes::apply_class_asset_update(&mut first.world, &update);
    classes::apply_class_asset_update(&mut second.world, &update);
    assert_eq!(light(&first.world, &a).intensity.intensity, 3.0);
    assert_eq!(
        light(&second.world, &b).intensity.intensity,
        3.0,
        "the second level's instance gets the new default too"
    );
}

/// The hierarchy shows a placed class as one class object: its generated
/// children are class-owned; `ClassInstance` is not offered as a component.
#[test]
fn placed_classes_are_class_objects_with_owned_children() {
    let (_project, dir) = project_with_lamp(1.0);
    let mut scene = new_scene();
    let world = &mut scene.world;
    let a = place(world, &dir, 0.0);
    let kids = children(world, &a);
    assert!(classes::is_class_root(world, &a));
    assert!(kids.iter().all(|k| classes::is_generated_child(world, k)));
    assert!(!classes::is_generated_child(world, &a));
    // Slot ids are UUIDs, resolved into placement handles.
    let slot0 = slot(&dir, 0);
    assert!(pulsar_class::is_slot_uuid(&slot0));
    let root = world.entity_for(&a).unwrap();
    let placement = pulsar_class::world::placement(world, root);
    let handle = placement.handle(&slot0).unwrap().entity;
    assert_eq!(
        engine_backend::scene::attachments::owner_of(world, handle),
        Some(root),
        "a root slot is a component instance on the root"
    );
}

/// Stop restores the editor world exactly as it was before the first
/// Play, including removing objects scripts spawned during Play
/// (`world::spawn` builds class instances with runtime StableIds) and
/// undoing gameplay edits; a second Play while running keeps the pre-Play
/// snapshot.
#[test]
fn stop_restores_the_pre_play_world_and_removes_runtime_spawns() {
    use crate::state::LevelEditorState;
    use engine_backend::scene::{ObjectType, SpawnObject};

    let (_project, dir) = project_with_lamp(1.0);
    // A class of components alone: two languages of this test binary claim the
    // graph file (this crate's test language and the linked Blueprints).
    std::fs::remove_file(dir.join("graph_save.json")).unwrap();
    let mut state = LevelEditorState::new();
    let a = place(&mut state.scene.world_mut(), &dir, 0.0);
    let describe = |state: &LevelEditorState| {
        let world = state.scene.world();
        let mut objects: Vec<String> = objects::get_all_objects(&world)
            .into_iter()
            .map(|o| {
                format!(
                    "{} {:?} {:?} {:?}",
                    o.id,
                    o.parent,
                    o.transform.position,
                    components::get_component_class_names(&world, &o.id)
                )
            })
            .collect();
        objects.sort();
        (objects, light(&world, &a).intensity.intensity)
    };
    let before = describe(&state);
    let entities_before = state.scene.world().query::<()>().count();

    state.scene.enter_play_mode();
    {
        let mut world = state.scene.world_mut();
        // Gameplay moves the lamp and dims it.
        objects::set_transform(&world, &a, Some([5.0, 0.0, 0.0]), None, None);
        let entity = light_instance(&world, &a);
        world
            .get_mut::<LightComponent>(entity)
            .unwrap()
            .intensity
            .intensity = 0.25;
        // A script spawns a Lamp at runtime, and another under the first.
        let def = classes::registry_for_class_dir(&dir)
            .by_name("Lamp")
            .unwrap()
            .load_definition()
            .unwrap();
        for (id, parent) in [("Lamp_rt1", None), ("Lamp_rt2", Some(entity))] {
            let reserved = world.spawn();
            let spec = SpawnObject {
                stable_id: Some(id.into()),
                name: "Lamp".into(),
                parent,
                transform: Default::default(),
                visibility: Default::default(),
                object_type: ObjectType::Blueprint,
            };
            pulsar_class::world::instantiate_class_into(
                &mut world,
                &def,
                Default::default(),
                spec,
                reserved,
            )
            .unwrap();
        }
        // A native actor spawns bare entities: one with a light, one
        // with nothing.
        let bare = world.spawn();
        world.insert(bare, LightComponent::default());
        world.spawn();
    }
    let entity_count = |state: &LevelEditorState| state.scene.world().query::<()>().count();
    // Play again while running (a hot reload): the snapshot stays.
    state.scene.enter_play_mode();
    assert_ne!(describe(&state), before);

    state.scene.exit_play_mode();
    assert_eq!(describe(&state), before, "the editor world is back exactly");
    let world = state.scene.world();
    assert!(
        world.entity_for("Lamp_rt1").is_none() && world.entity_for("Lamp_rt2").is_none(),
        "runtime spawns are gone"
    );
    drop(world);
    assert!(!state.scene.has_play_snapshot());
    assert_eq!(
        entity_count(&state),
        entities_before,
        "entities spawned without a StableId are gone"
    );
}

/// Instances are built from the class's typed
/// template. An override diff in the nested (`#[sub_props]`) shape lands on
/// the reflected property without a decode, every instance shares one
/// template, and a placed instance carries the override.
#[test]
fn instances_are_built_from_the_typed_template() {
    let (_project, dir) = project_with_lamp(1.0);
    let registry = classes::registry_for_class_dir(&dir);
    let def = registry.by_name("Lamp").unwrap().load_definition().unwrap();
    let template = pulsar_class::template(&def);
    assert!(std::sync::Arc::ptr_eq(
        &template,
        &pulsar_class::template(&def)
    ));

    let mut value: Box<dyn std::any::Any + Send + Sync> = Box::new(LightComponent::default());
    assert!(pulsar_class::template::apply_diff(
        "LightComponent",
        value.as_mut(),
        &json!({ "intensity": { "intensity": 5.0 } }),
    ));
    assert_eq!(
        value
            .downcast_ref::<LightComponent>()
            .unwrap()
            .intensity
            .intensity,
        5.0
    );
    assert!(
        !pulsar_class::template::apply_diff(
            "LightComponent",
            value.as_mut(),
            &json!({ "no_such_field": 1 }),
        ),
        "a diff reflection cannot place falls back to a decode"
    );

    let first = slot(&dir, 0);
    match template.slot_value(&first, Some(&json!({ "intensity": { "intensity": 7.0 } }))) {
        Some(pulsar_world_registry::InstanceValue::Value(value)) => assert_eq!(
            value
                .downcast_ref::<LightComponent>()
                .unwrap()
                .intensity
                .intensity,
            7.0
        ),
        _ => panic!("a typed value"),
    }
    assert_eq!(
        template
            .default_property(&first, "intensity")
            .and_then(|v| v.downcast_ref::<f32>().copied()),
        Some(1.0)
    );

    let mut scene = new_scene();
    let world = &mut scene.world;
    let id = place(world, &dir, 0.0);
    let root = world.entity_for(&id).unwrap();
    let mut instance = pulsar_class::world::class_instance_of(world, root).unwrap();
    instance
        .component_overrides
        .insert(first, json!({ "intensity": { "intensity": 9.0 } }));
    pulsar_class::world::store_class_instance(world, root, &instance);
    classes::rebuild_instance(world, &id, &registry).unwrap();
    assert_eq!(light(world, &id).intensity.intensity, 9.0);
}

/// Play hands the shared world to the
/// game's session, so the editor's construct pump is suspended; Stop
/// restores the snapshot and resumes it with one rescan (the restore's mass
/// component add/remove is not a storm of `construct`s). A second Play while
/// running (a hot reload) keeps it suspended. The lifecycle half, with a
/// class that has a `construct`, is `plugins/installed/tests/projects/lifecycle.rs`.
#[test]
fn play_suspends_the_construct_pump_and_stop_resumes_it_with_a_rescan() {
    use crate::state::LevelEditorState;

    let (_project, dir) = project_with_lamp(1.0);
    // A class of components alone: two languages of this test binary claim the
    // graph file (this crate's test language and the linked Blueprints).
    std::fs::remove_file(dir.join("graph_save.json")).unwrap();
    let mut state = LevelEditorState::new();
    place(&mut state.scene.world_mut(), &dir, 0.0);
    let pump = state.scene.construct_pump.clone();
    assert!(!pump.is_suspended());
    assert_eq!(pump.kind(), pulsar_world_registry::SessionKind::Editor);
    assert!(!pump.with_session(|s| s.rescan_pending()));

    state.scene.enter_play_mode();
    assert!(pump.is_suspended(), "the game's session owns the world");
    state.scene.enter_play_mode();
    assert!(pump.is_suspended(), "a hot reload keeps it suspended");

    state.scene.exit_play_mode();
    assert!(!pump.is_suspended());
    assert!(
        pump.with_session(|s| s.rescan_pending()),
        "the restore is one rescan"
    );
    // The domain's clones (the tool-query copy) share the one pump.
    assert!(state
        .scene
        .clone_for_tool_query()
        .construct_pump
        .kind()
        .is_editor());
}

/// Another program changes an override of a placed class. What a file cannot
/// say, that an object is under one the class made, must not become an edit.
#[test]
fn a_placed_class_follows_its_file() {
    use super::outside::{elsewhere, report};
    use super::regions::Editor;
    use crate::scene_edit::outside::Report;

    let (project, dir) = project_with_lamp(1.0);
    let _root = FallbackProjectRoot::set(project.path());
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let (lamp, under_made) = {
        let state = editor.state.read();
        let mut world = state.scene.world_mut();
        let lamp = place(&mut world, &dir, 0.0);
        let made = children(&world, &lamp).remove(0);
        let under_made = objects::add_folder(&mut world, "Under the made one", Some(made));
        objects::add_folder(&mut world, "Under the lamp", Some(lamp.clone()));
        (lamp, under_made)
    };
    editor.save();
    elsewhere(&editor.level, |world| {
        let entity = light_instance(world, &lamp);
        world
            .get_mut::<LightComponent>(entity)
            .unwrap()
            .intensity
            .intensity = 9.0;
    });
    assert_eq!(report(&editor, &[]), Report::default());
    {
        let state = editor.state.read();
        let world = state.scene.world();
        assert_eq!(light(&world, &lamp).intensity.intensity, 9.0);
        let made = children(&world, &lamp);
        assert_eq!(made.len(), 1, "built again, not once more");
        assert_eq!(light(&world, &made[0]).intensity.intensity, 2.0);
        let kept = objects::get_object(&world, &under_made).unwrap();
        assert_eq!(kept.parent, Some(lamp), "where its file has it");
    }

    let texts = || {
        let parts = std::fs::read_dir(level_files::objects_folder(&editor.level)).unwrap();
        let files = parts.flat_map(|part| std::fs::read_dir(part.unwrap().path()).unwrap());
        let texts = files.map(|file| std::fs::read_to_string(file.unwrap().path()).unwrap());
        texts.collect::<std::collections::BTreeSet<_>>()
    };
    let before = texts();
    editor.save();
    assert_eq!(texts(), before, "nothing is left to save");
}

/// What the class made belongs to the placed class, not to the folder that both are
/// in, so neither does what is under it.
#[test]
fn what_is_under_a_made_object_stays_when_the_folder_around_the_class_goes() {
    use super::outside::report;
    use super::regions::Editor;
    use crate::scene_edit::outside::Report;

    let (project, dir) = project_with_lamp(1.0);
    let _root = FallbackProjectRoot::set(project.path());
    let folder = tempfile::tempdir().unwrap();
    let editor = Editor::new(folder.path(), true);
    let (around, lamp, made, under_made) = {
        let state = editor.state.read();
        let mut world = state.scene.world_mut();
        let around = objects::add_folder(&mut world, "Around", None);
        let lamp = place(&mut world, &dir, 0.0);
        let moved = objects::reparent_object(&mut world, &lamp, Some(around.clone()));
        assert!(moved.is_some());
        let made = children(&world, &lamp).remove(0);
        let under_made = objects::add_folder(&mut world, "Under the made one", Some(made.clone()));
        (around, lamp, made, under_made)
    };
    editor.save();
    let file_of = |id: &str| {
        let parts = std::fs::read_dir(level_files::objects_folder(&editor.level)).unwrap();
        let mut files = parts.map(|part| part.unwrap().path().join(format!("{id}.object")));
        files.find(|file| file.exists()).unwrap()
    };
    let saved = std::fs::read_to_string(file_of(&under_made)).unwrap();
    std::fs::remove_file(file_of(&around)).unwrap();
    assert_eq!(report(&editor, &[]), Report::default());

    let parent_of = |id: &str| {
        let state = editor.state.read();
        let object = objects::get_object(&state.scene.world(), id);
        object.expect("only the folder goes").parent
    };
    assert_eq!(parent_of(&lamp), None);
    assert_eq!(parent_of(&under_made), Some(made));
    editor.save();
    assert_eq!(
        std::fs::read_to_string(file_of(&under_made)).unwrap(),
        saved
    );
}

/// "Apply to class" moves an instance's value into the class, the other
/// instances follow, and one undo step takes back the file and the level.
#[test]
fn applying_an_override_to_the_class_is_one_undo_step() {
    use super::super::apply_class;
    use crate::state::LevelEditorState;
    use pulsar_class::ApplySelection;

    let _alone = CLASS_UPDATES.lock();
    let (_project, dir) = project_with_lamp(1.0);
    // A class of components alone: two languages of this test binary claim the
    // graph file (this crate's test language and the linked Blueprints).
    std::fs::remove_file(dir.join("graph_save.json")).unwrap();
    let mut state = LevelEditorState::new();
    let (a, b) = {
        let mut world = state.scene.world_mut();
        let a = place(&mut world, &dir, 0.0);
        let b = place(&mut world, &dir, 1.0);
        let entity = light_instance(&world, &a);
        world
            .get_mut::<LightComponent>(entity)
            .unwrap()
            .intensity
            .intensity = 9.0;
        (a, b)
    };
    let intensity =
        |state: &LevelEditorState, id: &str| light(&state.scene.world(), id).intensity.intensity;

    let planned = apply_class::plan(&state.scene.world(), &a, &ApplySelection::All, &[]).unwrap();
    assert_eq!((planned.others, planned.keep_their_own), (1, 0));
    let class = apply_class::write(&planned.class_dir, &planned.plan.change).unwrap();
    apply_class::finish(&mut state, planned, class.template().clone());
    assert_eq!(intensity(&state, &a), 9.0);
    assert_eq!(intensity(&state, &b), 9.0, "the other instance follows");

    let class_intensity = || {
        let prefab = pulsar_class::PrefabAsset::load_from_dir(&dir).unwrap();
        let data = &prefab.components[0].data;
        serde_json::from_value::<LightComponent>(data.clone())
            .unwrap()
            .intensity
            .intensity
    };
    assert_eq!(class_intensity(), 9.0);

    assert!(state.scene.undo());
    editor_task_queue::writes::wait_for_saves();
    assert_eq!(class_intensity(), 1.0);
    assert_eq!(intensity(&state, &a), 9.0, "its own value again");
    assert_eq!(intensity(&state, &b), 1.0);

    assert!(state.scene.redo());
    editor_task_queue::writes::wait_for_saves();
    assert_eq!(class_intensity(), 9.0);
    assert_eq!(intensity(&state, &b), 9.0);
}

/// The class loses a component and a property that a placed object has values
/// for. The object keeps them, the card and the Problems panel name them, a
/// save writes them, and moving or removing one is an undo step.
#[test]
fn values_that_no_longer_fit_the_class_are_kept_shown_and_resolved() {
    use crate::commands::{execute_command, SceneCommand};
    use crate::state::LevelEditorState;
    use crate::ui::class_conflict_findings;
    use crate::ui::properties::object_type_fields::conflicts::{describe, discard, held};
    use pulsar_class::{Misfit, OverridePlace};

    let (project, dir) = project_with_lamp(1.0);
    let _root = FallbackProjectRoot::set(project.path());
    let registry = ClassRegistry::scan(project.path());
    let (first, second) = (slot_after_load(&registry, &dir, 0), slot(&dir, 1));
    let level = project.path().join("town.level");
    let instance = json!({
        "class": registry.by_name("Lamp").unwrap().id.to_string(),
        "class_name": "Lamp",
        "component_overrides": {
            "lost": { "intensity": { "intensity": 9.0 } },
            first.as_str(): { "wattage": 40.0 },
        }
    });
    let object = json!({ "id": "a", "name": "Lamp a", "object_type": "Empty",
        "visible": true, "locked": false, "props": {},
        "transform": { "position": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0],
                       "scale": [1.0, 1.0, 1.0] } });
    let file = json!({ "version": "2.1", "objects": [object],
        "components": { "a": [{ "class_name": "ClassInstance", "enabled": true,
                                "data": instance }] } });
    std::fs::write(&level, file.to_string()).unwrap();

    let prepared = engine_backend::scene::RuntimeLevel::prepare(&level, &registry).unwrap();
    let found = class_conflict_findings::findings(&level, &prepared);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(
        found[0].title,
        "1 object of class Lamp has values that no longer fit it"
    );
    assert!(
        found[0].detail.contains("Lamp a (2)"),
        "{}",
        found[0].detail
    );

    let mut state = LevelEditorState::new();
    {
        let mut world = state.scene.world_mut();
        place(&mut world, &dir, 0.0);
    }
    let id = {
        let mut world = state.scene.world_mut();
        let id = place(&mut world, &dir, 1.0);
        let root = world.entity_for(&id).unwrap();
        let instance = pulsar_class::ClassInstance::from_json(&instance).unwrap();
        pulsar_class::world::store_class_instance(&mut world, root, &instance);
        classes::rebuild_instance(&mut world, &id, &registry).unwrap();
        id
    };
    let view = |state: &LevelEditorState| {
        classes::class_instance_view(&state.scene.world(), &id, &registry)
    };
    let shown = view(&state).unwrap();
    let lines: Vec<_> = shown
        .conflicts
        .iter()
        .map(|it| (it.misfit, describe(it), held(&it.value)))
        .collect();
    assert_eq!(
        lines,
        [
            (
                Misfit::PropertyGone,
                "LightComponent has no property wattage".to_string(),
                vec!["40.0".to_string()]
            ),
            (
                Misfit::ComponentGone,
                "A component the class no longer has".to_string(),
                vec!["intensity.intensity: 9.0".to_string()]
            ),
        ]
    );
    assert!(shown.slots.iter().all(|slot| slot.overridden.is_empty()));
    let lost = &shown.conflicts[1];
    let targets: Vec<&str> = lost.targets.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(targets, [second.as_str()], "the first has a value kept");

    let kept = |state: &LevelEditorState| {
        let world = state.scene.world();
        classes::folded_built_instance(&world, &id)
            .unwrap()
            .component_overrides
    };
    assert_eq!(kept(&state).len(), 2, "what a save writes");

    let moved = execute_command(
        &mut state,
        SceneCommand::MoveClassOverride {
            id: id.clone(),
            place: lost.place.clone(),
            target: second.clone(),
        },
    );
    assert!(moved.changed);
    let child = children(&state.scene.world(), &id).remove(0);
    let intensity = |state: &LevelEditorState| {
        let child = children(&state.scene.world(), &id).remove(0);
        light(&state.scene.world(), &child).intensity.intensity
    };
    assert_eq!(light(&state.scene.world(), &child).intensity.intensity, 9.0);
    assert_eq!(view(&state).unwrap().conflicts.len(), 1);
    assert!(state.scene.undo());
    assert_eq!(intensity(&state), 2.0);
    assert_eq!(view(&state).unwrap().conflicts, shown.conflicts);

    for place in [
        OverridePlace::Slot {
            slot_id: first.clone(),
            path: Some("wattage".into()),
        },
        lost.place.clone(),
    ] {
        assert!(execute_command(&mut state, discard(&id, &place)).changed);
    }
    assert!(view(&state).unwrap().conflicts.is_empty());
    assert!(kept(&state).is_empty());
}

/// [`slot`] of a class nothing has loaded yet.
fn slot_after_load(registry: &ClassRegistry, dir: &Path, index: usize) -> String {
    registry.by_name("Lamp").unwrap().load_definition().unwrap();
    slot(dir, index)
}

/// The card with values that no longer fit is drawn, before and after they are
/// taken off.
#[gpui::test]
fn the_class_card_draws_values_that_no_longer_fit(cx: &mut gpui::TestAppContext) {
    use crate::state::LevelEditorState;
    use crate::ui::properties::object_type_fields::ObjectTypeFieldsSection;

    let (project, dir) = project_with_lamp(1.0);
    let _root = FallbackProjectRoot::set(project.path());
    let mut state = LevelEditorState::new();
    let id = {
        let mut world = state.scene.world_mut();
        let id = place(&mut world, &dir, 0.0);
        let root = world.entity_for(&id).unwrap();
        let mut instance = classes::class_instance(&world, &id).unwrap();
        let lost = json!({ "intensity": { "intensity": 9.0 } });
        instance.component_overrides.insert("lost".into(), lost);
        let speed = instance.variable_overrides.entry("speed".into());
        speed.or_insert(json!(8.0));
        pulsar_class::world::store_class_instance(&mut world, root, &instance);
        id
    };
    state.scene.select_object(Some(id.clone()));
    let scene = state.scene.scene.clone();
    let state = std::sync::Arc::new(parking_lot::RwLock::new(state));
    cx.update(ui::init);
    // The section reads the class's variables on an editor task.
    cx.executor().allow_parking();
    let (section, cx) = cx.add_window_view(|window, cx| {
        ObjectTypeFieldsSection::new(id.clone(), scene, state.clone(), window, cx)
    });
    let conflicts = |section: &ObjectTypeFieldsSection| {
        let view = section.class_view.as_ref();
        view.map(|view| view.conflicts.len())
    };
    let mut draw_until = |wanted: usize| {
        let started = std::time::Instant::now();
        while section.read_with(cx, |section, _| conflicts(section)) != Some(wanted) {
            assert!(started.elapsed().as_secs() < 20, "the card never shows it");
            section.update(cx, |_, cx| cx.notify());
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear());
        }
        cx.update(|window, cx| window.draw(cx).clear());
    };
    draw_until(1);
    crate::commands::execute_command(
        &mut state.write(),
        crate::commands::SceneCommand::RevertClassSlot {
            id: id.clone(),
            slot_id: "lost".into(),
            path: None,
        },
    );
    draw_until(0);
}

// An instance that was never built has its class only on disk. Selecting it
// looked the class up on the UI thread, which scans the project.
#[gpui::test]
fn selecting_an_instance_that_was_never_built_reads_no_file_on_the_ui_thread(
    cx: &mut gpui::TestAppContext,
) {
    select_an_instance_without_reading_on_the_ui_thread(cx, false);
}

#[gpui::test]
fn selecting_a_built_instance_reads_no_file_on_the_ui_thread(cx: &mut gpui::TestAppContext) {
    select_an_instance_without_reading_on_the_ui_thread(cx, true);
}

/// Open the details of a placed instance on a thread registered as the UI
/// thread, and wait for the class's card.
fn select_an_instance_without_reading_on_the_ui_thread(cx: &mut gpui::TestAppContext, built: bool) {
    use crate::state::LevelEditorState;
    use crate::ui::ObjectTypeFieldsSection;
    use editor_task_queue::{register_current_thread, ThreadRole, ThreadSpec};
    use engine_backend::scene::SceneWorldExt;

    let (project, dir) = project_with_lamp(1.0);
    let _root = FallbackProjectRoot::set(project.path());
    let mut state = LevelEditorState::new();
    let id = {
        let mut world = state.scene.world_mut();
        let id = place(&mut world, &dir, 0.0);
        if !built {
            let root = world.entity_for(&id).unwrap();
            world.remove::<pulsar_class::world::BuiltFrom>(root);
        }
        id
    };
    state.scene.select_object(Some(id.clone()));
    let scene = state.scene.scene.clone();
    let state = std::sync::Arc::new(parking_lot::RwLock::new(state));
    cx.update(ui::init);
    cx.executor().allow_parking();
    let reads_before = blocking_reads();
    let _ui = register_current_thread(ThreadSpec::new("ui", ThreadRole::Main));
    let (section, cx) = cx.add_window_view(|window, cx| {
        ObjectTypeFieldsSection::new(id.clone(), scene, state.clone(), window, cx)
    });
    cx.update(|window, cx| window.draw(cx).clear());
    assert_eq!(blocking_reads(), reads_before, "read on the UI thread");

    let started = std::time::Instant::now();
    while !section.read_with(cx, |section, _| section.class_view.is_some()) {
        assert!(started.elapsed().as_secs() < 20, "the card never arrives");
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
    }
    assert_eq!(blocking_reads(), reads_before, "read on the UI thread");
}

/// Where this process has blocked its UI thread, and how often.
fn blocking_reads() -> Vec<(String, u64)> {
    let mut reads: Vec<_> = editor_task_queue::blocking_snapshots()
        .into_iter()
        .map(|read| (format!("{} at {}", read.what, read.location), read.count))
        .collect();
    reads.sort();
    reads
}
