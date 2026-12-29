//! Level geometry in the level editor: the shell with every installed plugin,
//! the component building its generated part through the editor's construct
//! pump, and the editor's own undo, save, load and duplicate over it.

use engine_backend::scene::level_instances::InternalPart;
use engine_backend::scene::{EditorConstructPump, SceneWorldExt as _, Transform};
use geometry_kernel::Operation;
use installed_plugins::geometry_plugin::geometry_editor::{ai_tools, target};
use pulsar_scenedb::Entity;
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
    let _session = crate::session::session();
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
    let _session = crate::session::session();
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
    let _session = crate::session::session();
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
    let _session = crate::session::session();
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
    let _session = crate::session::session();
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
    let _session = crate::session::session();
    assert!(pulsar_plugins::contributions()
        .iter()
        .any(|c| c.category == "editor.ai_tools" && c.id == ai_tools::AI_TOOL_NAMESPACE));
}
