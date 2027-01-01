//! Level geometry in the level editor: the shell with every installed plugin,
//! the component building its generated part through the editor's construct
//! pump, and the editor's own undo, save, load and duplicate over it.

use crate::common::session::session;

use engine_backend::scene::level_instances::InternalPart;
use engine_backend::scene::{EditorConstructPump, SceneWorldExt as _, Transform};
use geometry_kernel::Operation;
use installed_plugins::geometry_plugin::geometry_editor::{ai_tools, target};
use pulsar_scenedb::Entity;
use serde_json::{json, Value};
use ui_level_editor::commands::{execute_command, SceneCommand};
use ui_level_editor::extend;
use ui_level_editor::scene_edit::{components, level_io, objects};
use ui_level_editor::LevelEditorState;

struct Level {
    state: LevelEditorState,
    pump: EditorConstructPump,
}

impl Level {
    fn new() -> Self {
        Self {
            state: LevelEditorState::new(),
            pump: EditorConstructPump::new(),
        }
    }

    fn pump(&self) {
        self.pump.pump(&self.state.scene.shared_scene());
    }

    fn block(&mut self) -> String {
        let result = extend::create(&mut self.state, "geometry.block");
        assert!(result.changed, "{}", result.no_op_reason);
        self.pump();
        result.affected_ids[0].clone()
    }

    /// The generated parts and their owners' ids.
    fn parts(&self) -> Vec<(Entity, String)> {
        let world = self.state.scene.world();
        world
            .query::<&InternalPart>()
            .map(|(part, p)| {
                let owner = world.stable_id_of(p.owner).unwrap_or_default().to_string();
                (part, owner)
            })
            .collect()
    }

    fn classes(&self, part: Entity) -> Vec<String> {
        let world = self.state.scene.world();
        let id = world.stable_id_of(part).unwrap().to_string();
        components::get_component_class_names(&world, &id)
    }
}

#[test]
fn a_block_builds_a_hidden_part_with_a_mesh_and_a_collider() {
    let _session = session();
    let mut level = Level::new();
    let id = level.block();
    let parts = level.parts();
    assert_eq!(parts.len(), 1);
    assert_eq!(parts[0].1, id);
    assert_eq!(
        level.classes(parts[0].0),
        ["StaticMeshComponent", "ColliderComponent"]
    );
    // The part is not a row of the Hierarchy.
    let (rows, _) = objects::get_hierarchy_projection(&level.state.scene.world());
    assert_eq!(rows.len(), 1);

    assert!(level.state.scene.undo());
    level.pump();
    assert!(level.parts().is_empty(), "undo takes the part with it");
}

#[test]
fn an_edit_replaces_the_part_and_undo_brings_the_shape_back() {
    let _session = session();
    let mut level = Level::new();
    let id = level.block();
    let before = target::find(&level.state, &id).unwrap();
    let old_part = level.parts()[0].0;

    let op = Operation::Hollow { thickness: 0.2 };
    target::edit(&mut level.state, &id, &op).unwrap();
    level.pump();
    let after = target::find(&level.state, &id).unwrap();
    assert!(after.shape.faces().len() > before.shape.faces().len());
    let parts = level.parts();
    assert_eq!(parts.len(), 1, "one part, replaced");
    assert_ne!(parts[0].0, old_part);

    assert!(level.state.scene.undo());
    level.pump();
    let restored = target::find(&level.state, &id).unwrap();
    assert_eq!(*restored.shape, *before.shape);
    assert_eq!(level.parts().len(), 1);
}

#[test]
fn a_duplicated_shape_has_its_own_part_and_a_removed_one_none() {
    let _session = session();
    let mut level = Level::new();
    let id = level.block();
    let copy = execute_command(
        &mut level.state,
        SceneCommand::DuplicateObject {
            source_id: id.clone(),
            count: 1,
            position_offset: Some([2.0, 0.0, 0.0]),
        },
    );
    assert!(copy.changed, "{}", copy.no_op_reason);
    level.pump();
    let mut owners: Vec<String> = level.parts().into_iter().map(|p| p.1).collect();
    owners.sort();
    let mut both = vec![id.clone(), copy.affected_ids[0].clone()];
    both.sort();
    assert_eq!(owners, both, "one part each");

    execute_command(&mut level.state, SceneCommand::RemoveObject { id });
    level.pump();
    assert_eq!(level.parts().len(), 1);
}

#[test]
fn a_saved_level_holds_the_shape_and_not_the_part() {
    let _session = session();
    let mut level = Level::new();
    let id = level.block();
    let saved = target::find(&level.state, &id).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("geometry.level");
    level_io::save_to_file(&level.state.scene.world(), &path).unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("geometry:1:"));
    if let Some(at) = text.find("geometry-part-") {
        panic!(
            "the part is not saved: {}",
            &text[at.saturating_sub(300)..(at + 200).min(text.len())]
        );
    }

    let loaded = Level::new();
    level_io::load_from_file_with_editor_state(&mut loaded.state.scene.world_mut(), &path).unwrap();
    loaded.pump.request_rescan();
    loaded.pump();
    assert_eq!(
        *target::find(&loaded.state, &id).unwrap().shape,
        *saved.shape
    );
    assert_eq!(loaded.parts().len(), 1);
}

#[test]
fn a_gizmo_scale_is_taken_into_the_shape() {
    let _session = session();
    let mut level = Level::new();
    let id = level.block();
    let entity = level.state.scene.world().entity_for(&id).unwrap();
    let before = level
        .state
        .scene
        .world()
        .get::<Transform>(entity)
        .unwrap()
        .load();
    let mut scaled = before;
    scaled.scale = [2.0, 1.0, 1.0];
    {
        let mut world = level.state.scene.world_mut();
        world.get_mut::<Transform>(entity).unwrap().set(scaled);
        for bake in extend::transform_bakes() {
            (bake.bake)(&mut world, entity, &before);
        }
        let now = world.get::<Transform>(entity).unwrap().load();
        assert_eq!(now.scale, [1.0; 3]);
    }
    let shape = target::find(&level.state, &id).unwrap().shape;
    let width = shape
        .vertices()
        .values()
        .map(|p| p[0])
        .fold(f32::MIN, f32::max);
    assert_eq!(width, 2.0, "a 2 m block doubled is 4 m, about the origin");
}

#[test]
fn the_assistants_tools_are_registered() {
    let _session = session();
    assert!(pulsar_plugins::contributions()
        .iter()
        .any(|c| c.category == "editor.ai_tools" && c.id == ai_tools::AI_TOOL_NAMESPACE));
}

/// A level the assistant's tools reach, with a project on disk.
struct ToolLevel {
    project: tempfile::TempDir,
    path: std::path::PathBuf,
    state: std::sync::Arc<parking_lot::RwLock<LevelEditorState>>,
}

impl ToolLevel {
    fn new() -> Self {
        let project = tempfile::tempdir().unwrap();
        engine_state::EngineContext::new().set_global();
        engine_state::set_project_path(project.path().display().to_string());
        let path = project.path().join("geometry.level");
        std::fs::write(&path, "{}").unwrap();
        let state = std::sync::Arc::new(parking_lot::RwLock::new(LevelEditorState::new()));
        state.write().scene.current_scene = Some(path.clone());
        ui_level_editor::ai_sessions::register_editor(&state);
        Self {
            project,
            path,
            state,
        }
    }

    fn call(&self, tool: &str, args: Value) -> Result<Value, String> {
        ui_level_editor::ai_tools::execute_ai_tool(&self.path, tool, args)
            .map_err(|e| e.to_string())
    }

    fn ok(&self, tool: &str, args: Value) -> Value {
        self.call(tool, args)
            .unwrap_or_else(|e| panic!("{tool}: {e}"))
    }

    fn block(&self) -> String {
        let made = self.ok(
            "level_editor_create_geometry",
            json!({ "shape": { "kind": "block", "size": [4.0, 3.0, 4.0] } }),
        );
        made["ids"][0].as_str().unwrap().to_string()
    }

    fn shapes(&self) -> Vec<String> {
        target::all(&self.state.read())
            .into_iter()
            .map(|t| t.id)
            .collect()
    }

    fn undo(&self) {
        assert!(self.state.write().scene.undo());
    }

    fn selected(&self) -> Vec<String> {
        self.state.read().scene.selected_objects()
    }
}

impl Drop for ToolLevel {
    fn drop(&mut self) {
        ui_level_editor::ai_sessions::unregister_editor(&self.state);
    }
}

#[test]
fn join_split_and_detach_are_each_one_undo_step_and_keep_the_selection() {
    let _session = session();
    let level = ToolLevel::new();
    let (a, b) = (level.block(), level.block());
    let mut both = vec![a.clone(), b.clone()];
    both.sort();

    let joined = level.ok(
        "level_editor_combine_geometry",
        json!({ "action": "join", "ids": [a, b] }),
    );
    assert_eq!(joined["changed"], json!([a]));
    assert_eq!(joined["removed"], json!([b]));
    assert_eq!(level.shapes(), [a.clone()]);
    level.undo();
    assert_eq!(level.shapes(), both, "one step brings both back");
    let faces = |id: &str| {
        target::find(&level.state.read(), id)
            .unwrap()
            .shape
            .faces()
            .len()
    };
    assert_eq!((faces(&a), faces(&b)), (6, 6));

    let split = level.ok(
        "level_editor_combine_geometry",
        json!({ "action": "split", "ids": [a] }),
    );
    assert_eq!(split["made"].as_array().unwrap().len(), 1);
    assert_eq!(level.shapes().len(), 3);
    level.undo();
    assert_eq!(level.shapes(), both);
    assert_eq!(faces(&a), 6);

    let refused = level.call(
        "level_editor_combine_geometry",
        json!({ "action": "detach", "ids": [a], "faces": [99] }),
    );
    assert!(refused.unwrap_err().contains("no face"));
    assert_eq!(level.shapes(), both);

    // What the person has selected stays.
    {
        let state = level.state.write();
        ui_level_editor::scene_edit::objects::select_objects(
            &mut state.scene.world_mut(),
            std::slice::from_ref(&b),
        );
    }
    level.ok(
        "level_editor_combine_geometry",
        json!({ "action": "detach", "ids": [a], "faces": [0] }),
    );
    assert_eq!(level.selected(), [b.clone()]);
}

#[test]
fn faces_are_dressed_in_one_undo_step_and_a_bad_call_changes_nothing() {
    let _session = session();
    let level = ToolLevel::new();
    let (a, b) = (level.block(), level.block());
    std::fs::create_dir_all(level.project.path().join("materials")).unwrap();
    std::fs::write(level.project.path().join("materials/Brick.mat"), "{}").unwrap();
    let materials = |id: &str| level.ok("level_editor_get_geometry", json!({ "id": id }));

    for (action, wrong) in [
        (json!({ "material": "materials/Gone.mat" }), "no material"),
        (json!({ "material": 10 }), "1 to 9"),
        (json!({ "texture": "sideways" }), "Unknown texture"),
    ] {
        let refused = level.call(
            "level_editor_dress_geometry",
            json!({ "action": action, "targets": [{ "id": a, "faces": [0] }] }),
        );
        assert!(refused.unwrap_err().contains(wrong), "{wrong}");
    }
    let refused = level.call(
        "level_editor_dress_geometry",
        json!({ "action": { "material": 2 }, "targets": [
            { "id": a, "faces": [0] }, { "id": b, "faces": [99] },
        ] }),
    );
    assert!(refused.unwrap_err().contains("no face"));
    let untouched = materials(&a);
    assert_eq!(untouched["face_list"][0]["material"], 0);

    let dressed = level.ok(
        "level_editor_dress_geometry",
        json!({ "action": { "material": "materials/Brick.mat" }, "targets": [
            { "id": a, "faces": [0] }, { "id": b, "faces": [1] },
        ] }),
    );
    assert_eq!(dressed["changed"].as_array().unwrap().len(), 2);
    assert_eq!(materials(&a)["materials"][1], "materials/Brick.mat");
    level.undo();
    assert_eq!(materials(&a), untouched, "one step took both back");
    assert_eq!(materials(&b)["face_list"][1]["material"], 0);

    level.ok(
        "level_editor_dress_geometry",
        json!({ "action": { "texture": "fit" }, "targets": [{ "id": a, "faces": [1] }] }),
    );
    assert!(materials(&a)["face_list"][1]["alignment"]["scale"].is_array());
}

#[test]
fn several_shapes_are_cut_at_once_and_written_as_meshes() {
    let _session = session();
    let level = ToolLevel::new();
    let (a, b) = (level.block(), level.block());
    level.ok(
        "level_editor_edit_geometry",
        json!({ "id": a, "operation": { "hollow": { "thickness": 0.2 } } }),
    );
    level.ok(
        "level_editor_edit_geometry",
        json!({ "id": b, "operation": { "hollow": { "thickness": 0.2 } } }),
    );
    let faces = |id: &str| {
        target::find(&level.state.read(), id)
            .unwrap()
            .shape
            .faces()
            .len()
    };
    let before = (faces(&a), faces(&b));
    let cut = level.ok(
        "level_editor_edit_geometry",
        json!({ "ids": [a, b], "operation": { "opening": {
            "corner": [-0.5, 0.5, 2.0], "across": [1.0, 0.0, 0.0],
            "up": [0.0, 1.0, 0.0], "depth": 0.5,
        } } }),
    );
    assert_eq!(cut["changed"].as_array().unwrap().len(), 2);
    assert!(faces(&a) > before.0 && faces(&b) > before.1);
    level.undo();
    assert_eq!((faces(&a), faces(&b)), before, "one step for both");

    let written = level.ok("level_editor_bake_geometry", json!({ "ids": [a] }));
    let file = written["files"][0].as_str().unwrap();
    assert_eq!(file, format!("assets/geometry/{a}.mesh"));
    assert!(level.project.path().join(file).is_file());
    let merged = level.ok("level_editor_bake_geometry", json!({}));
    assert!(merged["files"][0].as_str().unwrap().contains("merged_"));
}
