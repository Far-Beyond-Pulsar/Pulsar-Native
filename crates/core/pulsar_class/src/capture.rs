//! A class's prefab made from objects that are already in a world.
//!
//! One selected object with components becomes the class's root: its
//! components are the root's, and what is under it becomes the class's child
//! objects. Anything else (several objects, or one without components such as
//! a folder) gets an empty root in the middle of them, with each object as a
//! child.
//!
//! A class holds objects through their components, so an object without any
//! (a folder, an empty) is not kept: what is under it keeps its place in the
//! world and moves up to the nearest object that is.

use pulsar_scene_model::hierarchy_transform::{local_for_world, world_transform_of};
use pulsar_scene_model::{Name, SceneWorldExt, Transform, TransformValue};
use pulsar_scenedb::{Entity, World};
use serde_json::{json, Map, Value};

use crate::overrides::split_meta;
use crate::plan::LocalTransform;
use crate::prefab::{new_slot_id, PrefabAsset, PrefabComponent};
use crate::world::{component_records, is_class_root, is_generated_child};
use crate::{NAME_KEY, PARENT_INDEX_KEY, SAME_OBJECT_KEY, TRANSFORM_KEY};

/// What [`capture_prefab`] made.
#[derive(Debug)]
pub struct Captured {
    /// The class's components. `name` is left to the caller.
    pub prefab: PrefabAsset,
    /// Where an instance goes to stand where the objects do, relative to
    /// `parent`.
    pub transform: TransformValue,
    /// The object an instance goes under: the one all the captured objects are
    /// under, if there is one.
    pub parent: Option<Entity>,
    /// Objects without components that the class does not keep.
    pub dropped: usize,
}

/// Why objects cannot be made into a class.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureError {
    /// No object, or none with a component.
    Empty,
    /// One of them is, or belongs to, a placed class: a class cannot hold
    /// another one.
    ContainsClass,
}

impl std::fmt::Display for CaptureError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Empty => "The selected objects have no components to make a class from",
            Self::ContainsClass => {
                "The selection holds a placed class, and a class cannot contain another class"
            }
        })
    }
}

impl std::error::Error for CaptureError {}

/// The prefab of a class made from `roots` and everything under them. No root
/// may be under another one.
pub fn capture_prefab(world: &World, roots: &[Entity]) -> Result<Captured, CaptureError> {
    let holds_class = |root: Entity| {
        std::iter::once(root)
            .chain(world.descendants_of(Some(root)))
            .any(|e| is_class_root(world, e) || is_generated_child(world, e))
    };
    if roots.iter().any(|&root| holds_class(root)) {
        return Err(CaptureError::ContainsClass);
    }
    let &[first, ..] = roots else {
        return Err(CaptureError::Empty);
    };
    let parent = world.parent_of(first);
    let parent = parent.filter(|_| roots.iter().all(|&r| world.parent_of(r) == parent));

    let mut capture = Capture {
        world,
        prefab: PrefabAsset {
            prefab_version: 1,
            ..Default::default()
        },
        dropped: 0,
    };
    let single = (roots.len() == 1 && !component_records(world, first).is_empty()).then_some(first);
    let transform = match single {
        Some(root) => {
            capture.add_components(root, None);
            let anchor = Anchor::Object(root);
            for child in world.children_of(Some(root)) {
                capture.add_object(child, anchor, None);
            }
            local_of(world, root)
        }
        None => {
            let pose = |root: Entity| match parent {
                Some(_) => local_of(world, root),
                None => world_of(world, root),
            };
            let mut centre = TransformValue::default();
            for (axis, value) in centre.position.iter_mut().enumerate() {
                *value =
                    roots.iter().map(|&r| pose(r).position[axis]).sum::<f64>() / roots.len() as f64;
            }
            let anchor = Anchor::Centre {
                parent,
                position: centre.position,
            };
            for &root in roots {
                capture.add_object(root, anchor, None);
            }
            centre
        }
    };
    if capture.prefab.components.is_empty() {
        return Err(CaptureError::Empty);
    }
    Ok(Captured {
        prefab: capture.prefab,
        transform,
        parent,
        dropped: capture.dropped,
    })
}

/// What a child object's transform is relative to.
#[derive(Clone, Copy)]
enum Anchor {
    /// An object the class keeps.
    Object(Entity),
    /// The empty root: `position` in the space of `parent` (the world's when
    /// `None`), unturned and unscaled.
    Centre {
        parent: Option<Entity>,
        position: [f64; 3],
    },
}

struct Capture<'a> {
    world: &'a World,
    prefab: PrefabAsset,
    dropped: usize,
}

impl Capture<'_> {
    /// Add `entity` and what is under it as child objects. `host` is the
    /// prefab index of the object `anchor` became, `None` for the root.
    fn add_object(&mut self, entity: Entity, anchor: Anchor, host: Option<usize>) {
        let (anchor, host) = if component_records(self.world, entity).is_empty() {
            self.dropped += 1;
            (anchor, host)
        } else {
            let local = self.relative(entity, anchor);
            let index = self.add_components(entity, Some((local, host)));
            (Anchor::Object(entity), Some(index))
        };
        for child in self.world.children_of(Some(entity)) {
            self.add_object(child, anchor, host);
        }
    }

    fn relative(&self, entity: Entity, anchor: Anchor) -> TransformValue {
        let world = self.world;
        match anchor {
            Anchor::Object(at) if world.parent_of(entity) == Some(at) => local_of(world, entity),
            Anchor::Object(at) => local_for_world(world, Some(at), &world_of(world, entity)),
            Anchor::Centre { parent, position } => {
                let mut local = if world.parent_of(entity) == parent {
                    match parent {
                        Some(_) => local_of(world, entity),
                        None => world_of(world, entity),
                    }
                } else {
                    local_for_world(world, parent, &world_of(world, entity))
                };
                for (axis, offset) in local.position.iter_mut().zip(position) {
                    *axis -= offset;
                }
                local
            }
        }
    }

    /// Add `entity`'s components: the root's when `child` is `None`, else
    /// those of a child object at that transform under that host. Returns the
    /// prefab index of the first.
    fn add_components(
        &mut self,
        entity: Entity,
        child: Option<(TransformValue, Option<usize>)>,
    ) -> usize {
        let offset = self.prefab.components.len();
        let name = self.world.get::<Name>(entity).map(|name| name.0.clone());
        let first_slot = new_slot_id();
        for (index, record) in component_records(self.world, entity)
            .into_iter()
            .enumerate()
        {
            let (meta, mut data) = split_meta(&record.data);
            let mut keys = Map::new();
            // The component's parent on its own object.
            let within = meta.get(PARENT_INDEX_KEY).and_then(Value::as_u64);
            if let Some(within) = within {
                keys.insert(PARENT_INDEX_KEY.into(), json!(offset as u64 + within));
            }
            if let Some((local, host)) = &child {
                let local = LocalTransform {
                    position: local.position,
                    rotation: local.rotation,
                    scale: local.scale,
                };
                keys.insert(TRANSFORM_KEY.into(), local.to_value());
                if let Some(host) = host {
                    keys.insert(PARENT_INDEX_KEY.into(), json!(host));
                }
                if index == 0 {
                    if let Some(name) = &name {
                        keys.insert(NAME_KEY.into(), json!(name));
                    }
                } else {
                    keys.insert(SAME_OBJECT_KEY.into(), json!(first_slot));
                }
            }
            if !keys.is_empty() {
                match data.as_object_mut() {
                    Some(map) => map.extend(keys),
                    None => data = Value::Object(keys),
                }
            }
            self.prefab.components.push(PrefabComponent {
                slot_id: if index == 0 {
                    first_slot.clone()
                } else {
                    new_slot_id()
                },
                class_name: record.class_name,
                enabled: record.enabled,
                data,
            });
        }
        offset
    }
}

fn local_of(world: &World, entity: Entity) -> TransformValue {
    world
        .get::<Transform>(entity)
        .map(|t| t.load())
        .unwrap_or_default()
}

fn world_of(world: &World, entity: Entity) -> TransformValue {
    world_transform_of(world, entity).unwrap_or_default()
}
