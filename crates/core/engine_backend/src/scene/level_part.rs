//! One object of a level file with all that is in it, to be put into a world
//! again under other ids: how a player's machine makes a copy of a level's
//! object that the server made while playing.

use std::collections::HashSet;
use std::sync::Arc;

use pulsar_class::copied_child_id;
use pulsar_scene::format::SceneFile;
use pulsar_scenedb::{Entity, World};
use serde_json::Value;

use super::level_streaming::part_of;
use super::runtime_level::{PreparedLevelFile, RuntimeLevel, RuntimeLevelError};
use super::SceneWorldExt as _;

/// An object of a level and what is in it, as the level's file has them.
pub struct LevelPart {
    level: PreparedLevelFile,
    /// The id of the object, and of the one it is in.
    root: String,
    parent: Option<String>,
}

impl PreparedLevelFile {
    /// This level without the objects `ids` and what is in them.
    pub fn without(&self, ids: &HashSet<&str>) -> Self {
        if ids.is_empty() {
            return self.clone();
        }
        let mut gone = HashSet::new();
        let mut objects = Vec::new();
        // Parents come before children.
        for object in &self.file.objects {
            let parent = object.parent.as_deref();
            if ids.contains(object.id.as_str()) || parent.is_some_and(|it| gone.contains(it)) {
                gone.insert(object.id.as_str());
            } else {
                objects.push(object.clone());
            }
        }
        let components = objects.iter().filter_map(|object| {
            let records = self.file.components.get(&object.id)?;
            Some((object.id.clone(), records.clone()))
        });
        let components = Value::Object(components.collect());
        let mut level = self.clone();
        level.file = Arc::new(part_of(&self.file, objects, components));
        level
    }

    /// The object `id` of this level, with all that is in it.
    pub fn part(&self, id: &str) -> Option<LevelPart> {
        let mut root = self.file.objects.iter().find(|obj| obj.id == id)?.clone();
        let parent = root.parent.take();
        let mut inside = HashSet::from([id]);
        let mut objects = vec![root];
        // Parents come before children.
        for object in &self.file.objects {
            let parent = object.parent.as_deref();
            if object.id != id && parent.is_some_and(|parent| inside.contains(parent)) {
                inside.insert(&object.id);
                objects.push(object.clone());
            }
        }
        let components = objects.iter().filter_map(|object| {
            let records = self.file.components.get(&object.id)?;
            Some((object.id.clone(), records.clone()))
        });
        let components = Value::Object(components.collect());
        let mut level = self.clone();
        level.file = Arc::new(part_of(&self.file, objects, components));
        Some(LevelPart {
            level,
            root: id.to_owned(),
            parent,
        })
    }
}

impl LevelPart {
    /// The object with the id `id`, in what the level has it in; `prefix` is
    /// what comes before the level's ids in `world`.
    pub fn place(
        &self,
        world: &mut World,
        prefix: &str,
        id: &str,
    ) -> Result<Option<Entity>, RuntimeLevelError> {
        let named = |object: &str| {
            if object == self.root {
                id.to_owned()
            } else {
                copied_child_id(id, &format!("{prefix}{object}"))
            }
        };
        let mut file = SceneFile::clone(&self.level.file);
        for object in &mut file.objects {
            object.id = named(&object.id);
            object.parent = object.parent.as_deref().map(named);
        }
        if let Some(components) = file.components.as_object_mut() {
            let renamed = std::mem::take(components).into_iter();
            *components = renamed.map(|(id, records)| (named(&id), records)).collect();
        }
        let mut level = self.level.clone();
        level.file = Arc::new(file);
        RuntimeLevel::apply_prepared(level, world)?;
        let Some(copy) = world.entity_for(id) else {
            return Ok(None);
        };
        let parent = match &self.parent {
            Some(parent) => world.entity_for(&format!("{prefix}{parent}")),
            // A sublevel's objects are in the one that shows it.
            None => (prefix.strip_suffix('/')).and_then(|owner| world.entity_for(owner)),
        };
        if parent.is_some() {
            // Its transform is relative to what it is in already.
            let _ = world.reparent(copy, parent);
        }
        Ok(Some(copy))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::Transform;

    #[test]
    fn a_part_is_the_object_with_what_is_in_it_and_nothing_else() {
        let object = |id: &str, parent: Option<&str>, x: f64| {
            serde_json::json!({
                "id": id, "name": id, "object_type": "Empty", "parent": parent,
                "transform": { "position": [x, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0] },
            })
        };
        let level = serde_json::json!({
            "version": "2.2",
            "objects": [
                object("camp", None, 100.0),
                object("guard", Some("camp"), 5.0),
                object("hand", Some("guard"), 1.0),
                object("sword", Some("hand"), 0.5),
                object("fire", Some("camp"), 2.0),
            ],
        });
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.level");
        std::fs::write(&path, level.to_string()).unwrap();
        let level = RuntimeLevel::prepare(&path, &pulsar_class::ClassRegistry::default()).unwrap();

        let mut world = crate::scene::new_scene().world;
        RuntimeLevel::apply_prepared(level.clone(), &mut world).unwrap();
        let guard = level.part("guard").unwrap();
        let copy = guard.place(&mut world, "", "guard_2").unwrap().unwrap();
        assert!(level.part("dragon").is_none());

        assert_eq!(world.parent_of(copy), world.entity_for("camp"));
        let place = |world: &World, object: Entity| {
            let transform = world.get::<Transform>(object).unwrap();
            transform.load().position[0]
        };
        assert_eq!(place(&world, copy), 5.0);
        let hand = world.entity_for("guard_2:hand").unwrap();
        let sword = world.entity_for("guard_2:sword").unwrap();
        assert_eq!(world.parent_of(hand), Some(copy));
        assert_eq!(world.parent_of(sword), Some(hand));
        assert_eq!(world.descendants_of(None).len(), 5 + 3);
    }
}
