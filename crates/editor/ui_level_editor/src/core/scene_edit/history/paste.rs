//! A capture put back as copies, under new object and component ids.

use std::any::Any;
use std::collections::{HashMap, HashSet};

use engine_backend::scene::attachments::ComponentInstanceId;
use engine_backend::scene::level_rules::{check_new_components, NewComponent};
use engine_backend::scene::{SceneWorldExt, TransformValue};
use pulsar_scenedb::World;
use pulsar_world_registry::{InstanceSnapshot, InstanceValue};

use super::{restore_history_delta, SceneHistorySnapshot};
use crate::scene_edit::{objects, ObjectId, SceneObjectData};

/// What a paste did.
#[derive(Default)]
pub(crate) struct PasteOutcome {
    /// The copies, parents before what is inside them.
    pub created: Vec<ObjectId>,
    /// Why components were left out (a level holds one sky).
    refused: Vec<&'static str>,
}

impl PasteOutcome {
    pub fn notice(&self) -> Option<String> {
        let mut reasons = self.refused.clone();
        reasons.dedup();
        (!reasons.is_empty()).then(|| reasons.join("\n"))
    }
}

impl SceneHistorySnapshot {
    /// The objects captured.
    pub(crate) fn object_ids(&self) -> impl Iterator<Item = &ObjectId> {
        self.objects.iter().map(|object| &object.id)
    }

    /// Add a copy of every captured object to `world`. `roots` are the objects
    /// that were copied themselves, `poses` where each was in the world, and
    /// `same_level` whether this is the level they were copied from, as it was
    /// loaded then.
    pub(crate) fn paste_into(
        &self,
        world: &mut World,
        roots: &HashSet<ObjectId>,
        poses: &HashMap<ObjectId, TransformValue>,
        same_level: bool,
    ) -> PasteOutcome {
        let captured: HashSet<&str> = self.objects.iter().map(|it| it.id.as_str()).collect();
        let mut ids: HashMap<ObjectId, ObjectId> = HashMap::new();
        let mut copies: Vec<SceneObjectData> = Vec::with_capacity(self.objects.len());
        let mut waiting: Vec<&SceneObjectData> = self.objects.iter().collect();
        // Parents first, however the capture ordered them.
        loop {
            let before = waiting.len();
            waiting.retain(|object| {
                let parent = object.parent.as_deref();
                let parent_waits = parent
                    .is_some_and(|parent| captured.contains(parent) && !ids.contains_key(parent));
                if parent_waits {
                    return true;
                }
                let is_root = roots.contains(&object.id);
                let mut copy = (*object).clone();
                match parent.and_then(|parent| ids.get(parent)) {
                    Some(parent) => copy.parent = Some(parent.clone()),
                    None => {
                        let stays = is_root
                            && same_level
                            && parent.is_some_and(|parent| world.entity_for(parent).is_some());
                        if !stays {
                            copy.parent = None;
                            if let Some(pose) = poses.get(&object.id) {
                                copy.transform = (*pose).into();
                            }
                        }
                    }
                }
                // Beside its original it has to be told apart.
                if is_root && same_level && world.entity_for(&object.id).is_some() {
                    copy.name = format!("{} (Copy)", copy.name);
                }
                copy.children = Vec::new();
                match objects::spawn_new(world, &copy) {
                    Ok(entity) => {
                        if let Some(id) = world.stable_id_of(entity) {
                            copy.id = id.to_string();
                            ids.insert(object.id.clone(), copy.id.clone());
                            copies.push(copy);
                        }
                    }
                    Err(error) => tracing::error!("Could not paste '{}': {error}", object.id),
                }
                false
            });
            if waiting.len() == before || waiting.is_empty() {
                break;
            }
        }

        let mut outcome = PasteOutcome {
            created: copies.iter().map(|copy| copy.id.clone()).collect(),
            refused: Vec::new(),
        };
        let components = self.copy_components(world, &ids, &mut outcome.refused);
        let snapshot = SceneHistorySnapshot {
            objects: copies,
            components,
            class_instances: rekeyed(&self.class_instances, &ids),
            class_held: HashMap::new(),
            class_built: rekeyed(&self.class_built, &ids),
            // Copies go after what is there.
            places: HashMap::new(),
            selection: Vec::new(),
        };
        if let Err(error) = restore_history_delta(world, &snapshot, &[]) {
            tracing::error!("Could not paste: {error}");
        }
        // What the placed classes held beyond their data.
        for (id, held) in &self.class_held {
            let Some(root) = ids.get(id).and_then(|id| world.entity_for(id)) else {
                continue;
            };
            let mut objects = vec![root];
            objects.extend(pulsar_class::world::generated_children(world, root));
            held.carry_into(world, &objects);
        }
        let copied: Vec<objects::Copied> = self
            .objects
            .iter()
            .filter_map(|object| {
                Some(objects::Copied {
                    id: object.id.clone(),
                    name: object.name.clone(),
                    copy: ids.get(&object.id)?.clone(),
                })
            })
            .collect();
        objects::relink_copies(world, &copied);
        engine_backend::scene::frames::sync_spaces(world);
        outcome
    }

    /// The captured components for the copies `ids`, each under a new id, less
    /// those the level cannot take a second of.
    fn copy_components(
        &self,
        world: &World,
        ids: &HashMap<ObjectId, ObjectId>,
        refused: &mut Vec<&'static str>,
    ) -> HashMap<ObjectId, Vec<InstanceSnapshot>> {
        let mut copied: HashMap<ObjectId, Vec<InstanceSnapshot>> = HashMap::new();
        // Checked together: two copies may not both be the level's one.
        let mut taken: Vec<InstanceSnapshot> = Vec::new();
        // In the order of the objects, so that which one is kept does not vary.
        for object in &self.objects {
            let (Some(id), Some(components)) =
                (ids.get(&object.id), self.components.get(&object.id))
            else {
                continue;
            };
            let mut kept = Vec::with_capacity(components.len());
            for component in components {
                let allowed = {
                    let planned: Vec<NewComponent<'_>> = taken
                        .iter()
                        .chain([component])
                        .filter_map(new_component)
                        .collect();
                    check_new_components(world, &planned)
                };
                match allowed {
                    Ok(()) => {
                        taken.push(component.clone());
                        kept.push(component.clone());
                    }
                    Err(reason) => refused.push(reason),
                }
            }
            let new_ids: HashMap<ComponentInstanceId, ComponentInstanceId> = kept
                .iter()
                .map(|component| (component.meta.id, ComponentInstanceId::new()))
                .collect();
            for component in &mut kept {
                component.meta.id = new_ids[&component.meta.id];
                component.meta.parent = component
                    .meta
                    .parent
                    .and_then(|parent| new_ids.get(&parent).copied());
            }
            copied.insert(id.clone(), kept);
        }
        copied
    }
}

/// `component` as the level rules are asked about it; `None` for one this build
/// cannot use, which no rule counts.
fn new_component(component: &InstanceSnapshot) -> Option<NewComponent<'_>> {
    let InstanceValue::Value(value) = &component.value else {
        return None;
    };
    Some(NewComponent {
        class_name: &component.meta.class_name,
        value: Some(value.as_ref() as &dyn Any),
        enabled: component.enabled,
    })
}

fn rekeyed<T: Clone>(
    by_id: &HashMap<ObjectId, T>,
    ids: &HashMap<ObjectId, ObjectId>,
) -> HashMap<ObjectId, T> {
    by_id
        .iter()
        .filter_map(|(id, value)| Some((ids.get(id)?.clone(), value.clone())))
        .collect()
}
