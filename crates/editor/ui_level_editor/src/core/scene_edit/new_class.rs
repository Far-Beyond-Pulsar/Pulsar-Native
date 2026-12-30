//! Making a class from objects that are in the level.
//!
//! In three steps, so that no file is touched on the UI thread: [`plan`] reads
//! the objects, [`write()`] makes the class folder (on a writer thread), and
//! [`replace_with_instance`] swaps the objects for an instance of the class,
//! which is the only part undo takes back. The class stays in the project.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use engine_backend::scene::{level_instances, SceneWorldExt};
use plugin_editor_api::FileTypeDefinition;
use pulsar_class::prefab::PrefabAsset;
use pulsar_class::{ClassInstance, ClassRegistry, ClassTemplate};
use pulsar_scenedb::{Entity, World};

use super::{objects, ObjectId, Transform};

/// A class that is about to be made from objects of the level.
pub struct PlannedClass {
    /// The objects it is made from.
    pub ids: Vec<ObjectId>,
    /// What to call it, before it is told apart from the project's classes.
    pub name: String,
    pub prefab: PrefabAsset,
    /// Where the instance that replaces the objects goes, under `parent`.
    pub transform: Transform,
    pub parent: Option<ObjectId>,
    /// Objects without components that the class does not keep.
    pub dropped: usize,
}

/// The class that `ids` and everything under them make. No object of `ids`
/// may be under another one.
pub fn plan(world: &World, ids: &[ObjectId]) -> Result<PlannedClass, String> {
    let roots: Vec<Entity> = ids.iter().filter_map(|id| world.entity_for(id)).collect();
    if roots.len() != ids.len() {
        return Err("A selected object is not in the level anymore".to_string());
    }
    let of_level_instance = |root: &Entity| {
        std::iter::once(*root)
            .chain(world.descendants_of(Some(*root)))
            .any(|entity| level_instances::is_member(world, entity))
    };
    if roots.iter().any(of_level_instance) {
        return Err("A class cannot be made from the contents of a level instance".to_string());
    }
    let captured = pulsar_class::capture_prefab(world, &roots).map_err(|e| e.to_string())?;
    let name = match ids {
        [only] => objects::get_object_name(world, only).unwrap_or_default(),
        _ => String::new(),
    };
    Ok(PlannedClass {
        ids: ids.to_vec(),
        name: class_name_from(&name),
        prefab: captured.prefab,
        transform: captured.transform.into(),
        parent: captured
            .parent
            .and_then(|entity| world.stable_id_of(entity))
            .map(str::to_string),
        dropped: captured.dropped,
    })
}

/// `name` as a class name: its words run together, each capitalized
/// ("street lamp 2" is `StreetLamp2`).
pub fn class_name_from(name: &str) -> String {
    let mut out = String::new();
    for word in name.split(|c: char| !c.is_alphanumeric()) {
        let mut chars = word.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.extend(chars);
        }
    }
    match out.chars().next() {
        None => "NewClass".to_string(),
        Some(first) if first.is_numeric() => format!("Class{out}"),
        Some(_) => out,
    }
}

/// `name`, numbered until no class of the project has it.
fn free_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    std::iter::once(name.to_string())
        .chain((2..).map(|number| format!("{name}{number}")))
        .find(|candidate| !taken(candidate))
        .expect("an unbounded range")
}

/// Make the folder of a class with `prefab` in the project at `project_root`,
/// and return it. `file_type` is the content browser's class type, so that the
/// folder is what its New makes. Reads and writes files.
pub fn write(
    project_root: &Path,
    file_type: Option<&FileTypeDefinition>,
    name: &str,
    mut prefab: PrefabAsset,
) -> Result<PathBuf, String> {
    let classes = pulsar_class::registry::classes_dir(project_root);
    engine_fs::virtual_fs::create_dir_all(&classes).map_err(|e| e.to_string())?;
    let registry = ClassRegistry::scan(project_root);
    let extension = pulsar_class::CLASS_DIR_EXTENSION;
    let dir_of = |name: &str| classes.join(format!("{name}.{extension}"));
    let name = free_name(name, |candidate| {
        registry.by_name(candidate).is_some()
            || engine_fs::virtual_fs::exists(&dir_of(candidate)).unwrap_or(false)
    });
    let dir = match file_type {
        Some(file_type) => file_type.create_asset(&classes, Some(&name), |_| false)?,
        None => {
            let dir = dir_of(&name);
            engine_fs::virtual_fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            dir
        }
    };
    pulsar_class::id::ensure_class_id(&dir);
    prefab.name = name;
    prefab.save_to_dir(&dir)?;
    Ok(dir)
}

/// Put an instance of `template` in place of `ids`, and return its ids, the
/// root first. One object alone hands on its name, visibility, lock and
/// object settings. Nothing changes when the instance cannot be placed.
pub fn replace_with_instance(
    world: &mut World,
    ids: &[ObjectId],
    template: &Arc<ClassTemplate>,
    transform: &Transform,
    parent: Option<&str>,
) -> Option<Vec<ObjectId>> {
    if ids.iter().any(|id| world.entity_for(id).is_none()) {
        return None;
    }
    let replaced = match ids {
        [only] => objects::get_object(world, only),
        _ => None,
    };
    let placed = super::classes::instantiate_template(
        world,
        template,
        ClassInstance::default(),
        replaced.as_ref().map(|object| object.name.clone()),
        transform,
        parent,
    )?;
    let root = placed.first()?.clone();
    if let (Some(old), Some(mut new)) = (replaced, objects::get_object(world, &root)) {
        new.visible = old.visible;
        new.locked = old.locked;
        new.props = old.props;
        objects::update_object(world, new);
    }
    for id in ids {
        objects::remove_object(world, id);
    }
    Some(placed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn object_names_become_class_names() {
        assert_eq!(class_name_from("street lamp 2"), "StreetLamp2");
        assert_eq!(class_name_from("Cube (Copy)"), "CubeCopy");
        assert_eq!(class_name_from("3d sign"), "Class3dSign");
        assert_eq!(class_name_from("  "), "NewClass");
    }

    #[test]
    fn replacing_objects_with_a_class_is_one_undo_step() {
        use crate::commands::{execute_command, SceneCommand};
        use crate::scene_edit::{ObjectType, SceneObjectData};
        use crate::LevelEditorState;

        let mut state = LevelEditorState::new();
        let data = SceneObjectData {
            id: String::new(),
            name: "Lamp".into(),
            object_type: ObjectType::Empty,
            transform: Transform::default(),
            visible: true,
            locked: true,
            parent: None,
            children: vec![],
            scene_path: String::new(),
            props: Default::default(),
            component_instances: None,
        };
        let command = SceneCommand::AddObject {
            data,
            parent_id: None,
        };
        let original = execute_command(&mut state, command).affected_ids[0].clone();

        let template = pulsar_class::template(&pulsar_class::ClassDefinition {
            id: "test-class".into(),
            name: "Lamp".into(),
            ..Default::default()
        });
        let command = SceneCommand::ReplaceWithClass {
            ids: vec![original.clone()],
            template,
            transform: Transform::default(),
            parent_id: None,
        };
        let placed = execute_command(&mut state, command).affected_ids;
        {
            let world = state.scene.world();
            assert!(world.entity_for(&original).is_none());
            let instance = objects::get_object(&world, &placed[0]).unwrap();
            assert_eq!(instance.name, "Lamp");
            assert!(instance.locked, "the object's lock is handed on");
            assert!(crate::scene_edit::classes::is_class_root(
                &world, &placed[0]
            ));
        }

        state.scene.undo();
        let world = state.scene.world();
        assert!(world.entity_for(&original).is_some());
        assert!(world.entity_for(&placed[0]).is_none());
    }

    #[test]
    fn a_taken_class_name_is_numbered() {
        let taken = ["Lamp", "Lamp2"];
        assert_eq!(free_name("Lamp", |name| taken.contains(&name)), "Lamp3");
        assert_eq!(free_name("Door", |name| taken.contains(&name)), "Door");
    }
}
