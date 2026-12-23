//! Showing the wheels where the simulation has them: a child object of the
//! vehicle for each, or a bone of its skinned mesh. The meshes plugin draws
//! them.
//!
//! A wheel is as high as the last step left it, since the body it hangs on is
//! too: physics does not smooth a body between steps. Its steering and spin
//! are, or it would seem to turn in jerks.

use std::collections::HashMap;
use std::f32::consts::{PI, TAU};
use std::sync::mpsc::Receiver;

use glam::{DMat4, DQuat, DVec3, Mat4, Quat, Vec3};
use helio_component::skinning::{SkeletalPoseAccess, mesh_pose_access, skeletal_pose_access};
use pulsar_scene_model::attachments::{self, NewInstance};
use pulsar_scene_model::hierarchy_transform::{from_matrix, to_matrix};
use pulsar_scene_model::world_ext::SceneWorldExt;
use pulsar_scene_model::{Name, Transform, TransformValue};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::{ComponentPayload, attach_component};
use serde_json::json;
use vehicles_assets::resolved::{ResolvedVehicle, WheelLook, WheelPart};

use crate::component::{VehicleWheelComponent, WHEEL_CLASS_NAME};
use crate::driver::{Link, Shown, WheelPose};
use crate::files;
use crate::problems::Problems;
use crate::session::{COLLIDER, MESH, instances_of, property, rotation, set};

/// How long a skinned mesh may take to show up before a bone counts as
/// missing, seconds.
const BONES_WITHIN: f32 = 10.0;

enum Part {
    /// Nothing shows this wheel.
    Nothing,
    Object {
        entity: Entity,
        /// From the vehicle's axes (metres) to the space its transform is in.
        to_parent: DMat4,
        /// How it is turned at rest, in the vehicle's axes.
        rest: Quat,
        /// The author's; only the place is ours.
        scale: [f32; 3],
        last: Option<TransformValue>,
    },
    Bone {
        name: String,
        /// In the mesh's order, and how it is turned at rest; once known.
        found: Option<(usize, Quat)>,
    },
}

/// The skinned mesh whose bones are wheels.
struct Skin {
    object: Entity,
    /// Whoever poses it, once it has loaded.
    posed: Option<(&'static SkeletalPoseAccess, Entity)>,
    ids: Option<Receiver<HashMap<String, String>>>,
    waited: f32,
    done: bool,
}

/// The wheels of one vehicle as they are shown.
pub struct Show {
    parts: Vec<Part>,
    /// What the vehicle's file calls them.
    names: Vec<String>,
    skin: Option<Skin>,
    /// Seconds since the step before the last one ended.
    clock: f32,
}

/// The object below `vehicle` that shows `look`.
fn object_for(world: &World, vehicle: Entity, look: &WheelLook) -> Option<Entity> {
    let below = world.descendants_of(Some(vehicle));
    let says = |object: &&Entity| {
        instances_of(world, **object, WHEEL_CLASS_NAME)
            .filter_map(|instance| world.get::<VehicleWheelComponent>(instance))
            .any(|marker| marker.wheel == look.name)
    };
    let said = below.iter().find(says).copied();
    said.or_else(|| {
        let WheelPart::Object(name) = &look.part else {
            return None;
        };
        let called = |object: &&Entity| world.get::<Name>(**object).is_some_and(|n| n.0 == *name);
        below.iter().find(called).copied()
    })
}

/// Every object that shows a wheel of `vehicle`.
pub fn objects(world: &World, object: Entity, vehicle: &ResolvedVehicle) -> Vec<Entity> {
    let looks = vehicle.wheels.iter();
    looks
        .filter_map(|look| object_for(world, object, look))
        .collect()
}

/// Whether anything on or below `object` draws.
fn draws(world: &World, object: Entity) -> bool {
    let below = world.descendants_of(Some(object));
    let mut all = std::iter::once(object).chain(below);
    all.any(|object| {
        attachments::instances(world, object)
            .into_iter()
            .any(|instance| {
                let Some(meta) = attachments::meta(world, instance) else {
                    return false;
                };
                if meta.class_name != MESH {
                    // Not ours to know: a skinned mesh, a sprite, a particle.
                    return meta.class_name != WHEEL_CLASS_NAME && meta.class_name != COLLIDER;
                }
                let mesh = property(world, instance, MESH, "mesh_asset");
                mesh.is_some_and(|mesh| mesh.as_str().is_some_and(|mesh| !mesh.is_empty()))
            })
    })
}

/// From the vehicle's axes to the space the transform of `part`, below it, is
/// in.
fn to_parent(world: &World, vehicle: Entity, part: Entity) -> Option<DMat4> {
    let scale = world.get::<Transform>(vehicle)?.load().scale;
    let mut chain = DMat4::IDENTITY;
    let mut at = world.parent_of(part)?;
    while at != vehicle {
        chain = to_matrix(&world.get::<Transform>(at)?.load()) * chain;
        at = world.parent_of(at)?;
    }
    let to_car = DMat4::from_scale(DVec3::from(scale.map(f64::from))) * chain;
    (to_car.determinant().abs() > 1.0e-12).then(|| to_car.inverse())
}

fn turn_of(matrix: &DMat4) -> DQuat {
    matrix.to_scale_rotation_translation().1
}

impl Show {
    /// Find what shows each wheel of `object`. `rests`: how each was turned at
    /// rest, for one that has turned since; filled in for the others.
    pub fn new(
        world: &mut World,
        object: Entity,
        name: &str,
        vehicle: &ResolvedVehicle,
        rests: &mut Vec<[f32; 4]>,
        problems: &mut Problems,
    ) -> Self {
        let mut parts = Vec::with_capacity(vehicle.wheels.len());
        for (index, look) in vehicle.wheels.iter().enumerate() {
            let Some(entity) = object_for(world, object, look) else {
                parts.push(match &look.part {
                    WheelPart::Bone(bone) => Part::Bone {
                        name: bone.clone(),
                        found: None,
                    },
                    WheelPart::Object(part) => {
                        problems.no_part(name, &look.name, part, false);
                        Part::Nothing
                    }
                });
                // Keeps the places of the others.
                if rests.len() <= index {
                    rests.push(Quat::IDENTITY.to_array());
                }
                continue;
            };
            let part = world
                .get::<Name>(entity)
                .map_or_else(String::new, |n| n.0.clone());
            dress(world, entity, look, &part, name, problems);
            let to_parent = to_parent(world, object, entity).unwrap_or(DMat4::IDENTITY);
            let own = world
                .get::<Transform>(entity)
                .map(|t| t.load())
                .unwrap_or_default();
            if rests.len() <= index {
                let rest = turn_of(&to_parent).inverse() * rotation(&own);
                rests.push(rest.as_quat().to_array());
            }
            let rest = Quat::from_array(rests[index]);
            let rest = if rest.is_finite() && rest.length() > 0.5 {
                rest.normalize()
            } else {
                Quat::IDENTITY
            };
            parts.push(Part::Object {
                entity,
                to_parent,
                rest,
                scale: own.scale,
                last: None,
            });
        }
        Self {
            skin: parts
                .iter()
                .any(|part| matches!(part, Part::Bone { .. }))
                .then(|| Skin {
                    object,
                    posed: None,
                    ids: None,
                    waited: 0.0,
                    done: false,
                }),
            parts,
            names: vehicle
                .wheels
                .iter()
                .map(|look| look.name.clone())
                .collect(),
            clock: 0.0,
        }
    }

    /// `seconds` later, after `steps` more steps: whether there may be
    /// anything to move.
    pub fn advance(&mut self, seconds: f32, steps: u64, step: f32) -> bool {
        let before = self.clock;
        self.clock = (self.clock + seconds - steps as f32 * step).clamp(0.0, step.max(0.0));
        steps > 0 || self.clock != before || self.skin.as_ref().is_some_and(|skin| !skin.done)
    }

    /// Where the wheels are now. Objects are added to `moves`, bones driven.
    pub fn pose(
        &mut self,
        world: &mut World,
        link: &Link,
        seconds: f32,
        name: &str,
        problems: &mut Problems,
        moves: &mut Vec<(Entity, TransformValue)>,
    ) {
        if let Some(skin) = &mut self.skin {
            skin.find(world, &mut self.parts);
        }
        self.miss(seconds, name, problems);
        let clock = self.clock;
        let part = |shown: &Shown| {
            if shown.seconds > 0.0 {
                clock / shown.seconds
            } else {
                1.0
            }
        };
        let posed = self.skin.as_ref().and_then(|skin| skin.posed);
        let mut bones = Vec::new();
        link.look(|shown| {
            let part = part(shown);
            for (index, show) in self.parts.iter_mut().enumerate() {
                let now = shown.pose(index);
                let (steer, angle) = between(shown.before[index], now, shown.seconds, part);
                let spec = &link.spec.wheels[index];
                let up = spec.suspension.up * (now.compression - spec.suspension.droop);
                let place = spec.mount + up;
                let turn = Quat::from_rotation_y(-steer) * Quat::from_rotation_x(-angle);
                match show {
                    Part::Nothing | Part::Bone { found: None, .. } => {}
                    Part::Bone {
                        found: Some((bone, rest)),
                        ..
                    } => {
                        let matrix = Mat4::from_rotation_translation(turn * *rest, place);
                        bones.push((*bone, matrix.to_cols_array_2d()));
                    }
                    Part::Object {
                        entity,
                        to_parent,
                        rest,
                        scale,
                        last,
                    } => {
                        let turned = turn_of(to_parent) * (turn * *rest).as_dquat();
                        let mut value = from_matrix(DMat4::from_rotation_translation(
                            turned.normalize(),
                            to_parent.transform_point3(place.as_dvec3()),
                        ));
                        value.scale = *scale;
                        if last.replace(value) != Some(value) {
                            moves.push((*entity, value));
                        }
                    }
                }
            }
        });
        if let (Some((access, instance)), false) = (posed, bones.is_empty()) {
            (access.drive_bones)(world, instance, bones);
        }
    }

    /// Say which bones are not there, once the mesh has had its time.
    fn miss(&mut self, seconds: f32, name: &str, problems: &mut Problems) {
        let Some(skin) = &mut self.skin else {
            return;
        };
        if skin.done {
            return;
        }
        skin.waited += seconds;
        let all = |part: &Part| !matches!(part, Part::Bone { found: None, .. });
        skin.done = self.parts.iter().all(all);
        if !skin.done && skin.waited > BONES_WITHIN {
            skin.done = true;
            for (index, part) in self.parts.iter().enumerate() {
                if let Part::Bone {
                    name: bone,
                    found: None,
                } = part
                {
                    problems.no_part(name, &self.names[index], bone, true);
                }
            }
        }
    }

    /// Give bones back.
    pub fn end(&self, world: &mut World) {
        let posed = self.skin.as_ref().and_then(|skin| skin.posed);
        if let Some((access, instance)) = posed
            && world.is_alive(instance)
        {
            (access.release_bones)(world, instance);
        }
    }
}

/// Give the object `entity` the wheel's mesh if it has none, and say what else
/// keeps it from being a wheel. `part` is its name.
fn dress(
    world: &mut World,
    entity: Entity,
    look: &WheelLook,
    part: &str,
    name: &str,
    problems: &mut Problems,
) {
    if !look.mesh.is_empty() && !draws(world, entity) {
        let there = instances_of(world, entity, MESH).next();
        if there.is_some() {
            set(world, entity, MESH, "mesh_asset", json!(look.mesh));
        } else {
            let data = json!({ "mesh_asset": look.mesh, "movability": "Movable" });
            let payload = ComponentPayload::Json(data);
            if let Err(error) = attach_component(world, entity, NewInstance::new(MESH), payload) {
                tracing::warn!("vehicles: `{part}` cannot be given the wheel's mesh: {error}");
            }
        }
    }
    if !draws(world, entity) {
        problems.no_mesh(name, &look.name, part);
    }
    let below = world.descendants_of(Some(entity));
    for object in std::iter::once(entity).chain(below) {
        movable(world, object);
        if instances_of(world, object, COLLIDER).any(|c| attachments::is_enabled(world, c)) {
            problems.solid_wheel(name, &look.name, part);
        }
    }
}

/// Tell the meshes plugin that the mesh of `object` moves, unless its author
/// said so already: a still mesh leaves its shadow behind.
pub(crate) fn movable(world: &mut World, object: Entity) {
    let Some(mesh) = instances_of(world, object, MESH).next() else {
        return;
    };
    let moves = property(world, mesh, MESH, "movability");
    if moves.is_some_and(|moves| moves == json!("Static") || moves == json!("Stationary")) {
        set(world, object, MESH, "movability", json!("Movable"));
    }
}

impl Skin {
    /// Find the bones not found yet: their names are in the skeleton's file.
    fn find(&mut self, world: &World, parts: &mut [Part]) {
        if self.done {
            return;
        }
        let instances = attachments::instances(world, self.object);
        let accesses = [skeletal_pose_access(), mesh_pose_access()];
        let found = accesses.into_iter().flatten().find_map(|access| {
            let mut instances = instances.iter();
            instances.find_map(|at| Some((access, *at, (access.pose)(world, *at)?)))
        });
        let Some((access, instance, pose)) = found else {
            return;
        };
        self.posed = Some((access, instance));
        let Some(mesh) = pose.mesh else {
            return;
        };
        let ids = self.ids.get_or_insert_with(|| files::bone_ids(mesh));
        let Ok(ids) = ids.try_recv() else {
            return;
        };
        for part in parts {
            let Part::Bone { name, found } = part else {
                continue;
            };
            let id = ids.get(name).unwrap_or(name);
            *found = pose
                .bone_ids
                .iter()
                .position(|bone| bone == id)
                .map(|index| {
                    let rest = Mat4::from_cols_array_2d(&pose.bone_world_pose[index]);
                    (index, rest.to_scale_rotation_translation().1)
                });
        }
    }
}

/// How a wheel is steered and turned `part` of the way (0 to 1) from the end
/// of one step to the end of the next, `seconds` long. A wheel may turn more
/// than half way round in a step, so its speed says how often.
fn between(before: WheelPose, now: WheelPose, seconds: f32, part: f32) -> (f32, f32) {
    let short = (now.angle - before.angle + PI).rem_euclid(TAU) - PI;
    let expected = 0.5 * (before.speed + now.speed) * seconds;
    let turned = short + ((expected - short) / TAU).round() * TAU;
    let steer = before.steer + (now.steer - before.steer) * part;
    // Kept small, so it loses nothing in f32.
    (steer, (before.angle + turned * part).rem_euclid(TAU))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pose(angle: f32, speed: f32) -> WheelPose {
        WheelPose {
            angle: angle.rem_euclid(TAU),
            speed,
            ..WheelPose::default()
        }
    }

    #[test]
    fn a_wheel_turns_smoothly_the_way_it_rolls() {
        let near = |a: f32, b: f32| {
            let off = (a - b + PI).rem_euclid(TAU) - PI;
            assert!(off.abs() < 1.0e-3, "{a} {b}");
        };
        // Over the end of a turn, forwards and back.
        near(between(pose(6.2, 10.0), pose(6.4, 10.0), 0.02, 0.5).1, 6.3);
        near(
            between(pose(0.1, -10.0), pose(-0.1, -10.0), 0.02, 0.5).1,
            0.0,
        );
        // Most of a turn in one step: not the short way back.
        near(
            between(pose(0.0, 300.0), pose(5.0, 300.0), 1.0 / 60.0, 0.5).1,
            2.5,
        );
        let steered = WheelPose {
            steer: 0.4,
            ..pose(0.0, 0.0)
        };
        assert_eq!(between(pose(0.0, 0.0), steered, 0.02, 0.25).0, 0.1);
    }
}
