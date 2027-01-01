//! Parented transforms.
//!
//! An object's [`Transform`] is **relative to its parent** (to the world for an
//! object with none, so a flat scene is unchanged). The renderer composes each
//! object's world transform from its parent chain on the GPU (`HierarchyResolve`
//! in Helio, fed by the [`ObjectParent`](crate::ObjectParent) row), so moving a
//! parent is one row write however many objects it holds.
//!
//! This module is the CPU side of the same arithmetic, for what needs an
//! object's world pose without the GPU: gizmos, picking, camera selection,
//! reparenting without a jump, and loading a scene saved before transforms
//! were parent-relative. It uses the same Euler convention as the shaders
//! (`Quat::from_euler(YXZ, yaw = rotation[1], pitch = rotation[0], roll =
//! rotation[2])`, degrees).
//!
//! A [`Transform`] cannot hold shear, so a rotated, non-uniformly scaled
//! parent over a rotated child resolves to the nearest shear-free transform
//! (the same on the GPU and here). [`reparent_keeping_world`] says when that
//! changes how an object looks. The arithmetic is f64, as positions are.
//!
//! An object with a scale of 0 along an axis is flat, and so is what is under
//! it. Nothing can be placed in the world under it: what is written there
//! ([`local_for_world`]) counts such an axis as 1 long, so it is where it was
//! meant to be once the object has a size again.

use glam::{DMat3, DMat4, DQuat, DVec3, EulerRot};
use pulsar_scenedb::{Entity, World};
use std::collections::HashMap;

use crate::components::{Parent, Transform, TransformValue};
use crate::frames::pose::{local_matrix, pose_under, put_under};
use crate::world_ext::{SceneError, SceneWorldExt};

/// Deepest parent chain walked. Matches the GPU resolve; reparenting refuses
/// cycles, so this only bounds a corrupt world.
pub const MAX_DEPTH: usize = 64;

/// How `t` is turned.
pub(crate) fn rotation_of(t: &TransformValue) -> DQuat {
    DQuat::from_euler(
        EulerRot::YXZ,
        f64::from(t.rotation[1]).to_radians(),
        f64::from(t.rotation[0]).to_radians(),
        f64::from(t.rotation[2]).to_radians(),
    )
}

/// `rotation` as a [`TransformValue`] has it.
pub fn euler_degrees(rotation: DQuat) -> [f32; 3] {
    let (y, x, z) = rotation.to_euler(EulerRot::YXZ);
    [
        x.to_degrees() as f32,
        y.to_degrees() as f32,
        z.to_degrees() as f32,
    ]
}

/// `t` as a matrix. Of a frame's owner, `t` is only its rounded pose
/// ([`crate::frames::pose_of`]).
pub fn to_matrix(t: &TransformValue) -> DMat4 {
    DMat4::from_scale_rotation_translation(
        DVec3::from_array(t.scale.map(f64::from)),
        rotation_of(t),
        DVec3::from_array(t.position),
    )
}

/// The nearest [`Transform`] value to `m`. One that is flat along an axis has a
/// scale of 0 there and is turned as its other axes say; without any it is not
/// turned.
pub fn from_matrix(m: DMat4) -> TransformValue {
    let (mut scale, mut rotation, translation) = m.to_scale_rotation_translation();
    if !rotation.is_finite() {
        (scale, rotation) = flat_axes(DMat3::from_mat4(m));
    }
    TransformValue {
        position: translation.to_array(),
        rotation: euler_degrees(rotation),
        scale: scale.as_vec3().to_array(),
    }
}

/// The scale and rotation of axes of which some have no length: a right-handed
/// set is made of the others.
fn flat_axes(axes: DMat3) -> (DVec3, DQuat) {
    let scale = DVec3::new(
        axes.x_axis.length(),
        axes.y_axis.length(),
        axes.z_axis.length(),
    );
    let [x, y, z] = [axes.x_axis, axes.y_axis, axes.z_axis].map(DVec3::try_normalize);
    // Where two are left the third follows; where one is, any that fits does.
    let (x, y) = match (x, y, z) {
        (Some(x), Some(y), _) => (x, y),
        (Some(x), None, Some(z)) => (x, z.cross(x)),
        (None, Some(y), Some(z)) => (y.cross(z), y),
        (Some(x), None, None) => (x, x.any_orthonormal_vector()),
        (None, Some(y), None) => (y.any_orthonormal_vector(), y),
        (None, None, Some(z)) => {
            let x = z.any_orthonormal_vector();
            (x, z.cross(x))
        }
        (None, None, None) => return (scale, DQuat::IDENTITY),
    };
    // Shear leaves them not quite square.
    let y = y.reject_from_normalized(x).try_normalize();
    let y = y.unwrap_or_else(|| x.any_orthonormal_vector());
    let rotation = DQuat::from_mat3(&DMat3::from_cols(x, y, x.cross(y)));
    (scale, rotation)
}

/// The matrix taking `entity`'s space to its parent's. A frame is where its pose
/// says, which its `Transform` only has rounded.
pub fn local_matrix_of(world: &World, entity: Entity) -> Option<DMat4> {
    let transform = world.get::<Transform>(entity)?.load();
    Some(local_matrix(world, entity, &transform))
}

/// The matrix taking `entity`'s space to the world: its own transform under
/// every ancestor's. Frames are where their poses say.
pub fn world_matrix_of(world: &World, entity: Entity) -> Option<DMat4> {
    chain_matrix(world, entity, |transform| transform)
}

/// [`world_matrix_of`] with each transform of the chain as `seen` has it.
fn chain_matrix(
    world: &World,
    entity: Entity,
    seen: impl Fn(TransformValue) -> TransformValue,
) -> Option<DMat4> {
    let own = world.get::<Transform>(entity)?.load();
    let mut matrix = local_matrix(world, entity, &seen(own));
    let mut at = world.get::<Parent>(entity).map(|parent| parent.0);
    for _ in 0..MAX_DEPTH {
        let Some(parent) = at else {
            break;
        };
        let Some(transform) = world.get::<Transform>(parent) else {
            break;
        };
        matrix = local_matrix(world, parent, &seen(transform.load())) * matrix;
        at = world.get::<Parent>(parent).map(|p| p.0);
    }
    Some(matrix)
}

/// `entity`'s transform in world space. Its angles are `f32`: a point at Earth's
/// radius is up to 0.85 m from where the object and its children have it. What
/// needs a place on something large asks
/// [`world_pose_of`](crate::frames::world_pose_of).
pub fn world_transform_of(world: &World, entity: Entity) -> Option<TransformValue> {
    let own = world.get::<Transform>(entity)?.load();
    if world.get::<Parent>(entity).is_none() {
        // The world pose of an object with no parent is its stored value, not
        // a matrix round trip of it.
        return Some(own);
    }
    world_matrix_of(world, entity).map(from_matrix)
}

/// The matrix taking `parent`'s space to the world (identity for no parent).
pub fn parent_matrix(world: &World, parent: Option<Entity>) -> DMat4 {
    parent
        .and_then(|parent| world_matrix_of(world, parent))
        .unwrap_or(DMat4::IDENTITY)
}

/// The matrix taking the world to `parent`'s space. Where that is flat there is
/// none, and an axis with a scale of 0 counts as 1 long.
fn into_parent(world: &World, parent: Option<Entity>) -> DMat4 {
    let Some(parent) = parent else {
        return DMat4::IDENTITY;
    };
    let whole = |mut transform: TransformValue| {
        transform.scale = transform
            .scale
            .map(|axis| if axis == 0.0 { 1.0 } else { axis });
        transform
    };
    let into = |matrix: Option<DMat4>| matrix.map(|it| it.inverse()).filter(DMat4::is_finite);
    into(world_matrix_of(world, parent))
        .or_else(|| into(chain_matrix(world, parent, whole)))
        .unwrap_or(DMat4::IDENTITY)
}

/// The local transform that places an object under `parent` at `world_pose`.
/// Under a parent that is flat (a scale of 0) it is the one that does once the
/// parent has a scale of 1 there.
pub fn local_for_world(
    world: &World,
    parent: Option<Entity>,
    world_pose: &TransformValue,
) -> TransformValue {
    from_matrix(into_parent(world, parent) * to_matrix(world_pose))
}

/// The local transform that places `entity` at `world_pose` under its current
/// parent.
pub fn local_for_entity(
    world: &World,
    entity: Entity,
    world_pose: TransformValue,
) -> TransformValue {
    let parent = world.parent_of(entity);
    // With no parent the world pose is the local one; written as given, not
    // round-tripped through a matrix (a drag would drift its Euler angles).
    if parent.is_some() {
        local_for_world(world, parent, &world_pose)
    } else {
        world_pose
    }
}

/// Place `entity` at `world_pose` in the world: writes the local transform
/// that gives it, under its current parent. A shared write: a scene read lock
/// is enough (nothing happens if the entity has no [`Transform`]).
pub fn set_world_transform(world: &World, entity: Entity, world_pose: TransformValue) {
    let local = local_for_entity(world, entity, world_pose);
    let _ = world.shared_view().write::<Transform>(entity, local);
}

/// Write many local transforms through `&World` as one commit (per
/// [`MAX_BATCH`](pulsar_scenedb::MAX_BATCH) rows): a GPU flush uploads a
/// group move whole. Entities without a [`Transform`] are skipped.
pub fn write_transforms(world: &World, moves: &[(Entity, TransformValue)]) {
    for chunk in moves.chunks(pulsar_scenedb::MAX_BATCH) {
        // Cannot be too large: chunked to the limit.
        let _ = world.shared_view().write_batch::<Transform>(chunk);
    }
}

/// What [`reparent_keeping_world`] kept of how an object was in the world.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeptPose {
    /// It looks as it did.
    Whole,
    /// It is where it was, with other proportions or another turn: under the new
    /// parent it would have to be sheared, or it was before.
    Reshaped,
    /// The new parent has a scale of 0, so nothing under it is seen.
    Flattened,
}

/// How far an axis may be off, as a part of its length, before it shows. The
/// angles and scales of a [`Transform`] are `f32`.
const RESHAPED: f64 = 1e-3;

impl KeptPose {
    fn between(before: DMat4, after: DMat4) -> Self {
        let axes = |of: DMat4| [of.x_axis, of.y_axis, of.z_axis].map(|axis| axis.truncate());
        let longest = |of: DMat4| axes(of).map(DVec3::length).into_iter().fold(0.0, f64::max);
        let flat = |of: DMat4| axes(of).contains(&DVec3::ZERO);
        if flat(after) && !flat(before) {
            return Self::Flattened;
        }
        let mut pairs = axes(before).into_iter().zip(axes(after));
        // As a part of the longest: a thin sheet is not reshaped by a rounding.
        let most = longest(before) * RESHAPED;
        if pairs.any(|(before, after)| before.distance(after) > most) {
            Self::Reshaped
        } else {
            Self::Whole
        }
    }
}

/// Reparent `entity` without moving it in the world: its local transform is
/// rewritten for the new parent. A frame goes on as it went. Refuses cycles
/// like [`SceneWorldExt::reparent`]. A [`Transform`] has no shear, so the
/// answer says whether the object still looks the same.
pub fn reparent_keeping_world(
    world: &mut World,
    entity: Entity,
    new_parent: Option<Entity>,
) -> Result<KeptPose, SceneError> {
    let before = world_matrix_of(world, entity);
    let pose = world_transform_of(world, entity);
    let as_frame = pose_under(world, entity, new_parent);
    world.reparent(entity, new_parent)?;
    if let Some(there) = as_frame {
        put_under(world, entity, there);
    } else if let Some(pose) = pose {
        let local = local_for_world(world, new_parent, &pose);
        if let Some(mut transform) = world.get_mut::<Transform>(entity) {
            transform.set(local);
        }
    }
    let after = world_matrix_of(world, entity);
    Ok(match (before, after) {
        (Some(before), Some(after)) => KeptPose::between(before, after),
        _ => KeptPose::Whole,
    })
}

/// The scene file version that introduced parent-relative transforms. Older
/// files hold the world-space value of every object, parented or not.
pub const PARENT_RELATIVE_FILE_VERSION: &str = "2.2";

/// Whether a scene file of `version` (`"1"`, `"2.1"`, ...) predates
/// parent-relative transforms, so its parented objects hold world-space
/// values that [`convert_legacy_world_transforms`] must turn local after the
/// objects are loaded.
pub fn file_has_world_space_transforms(version: &str) -> bool {
    let mut parts = version.trim().split('.');
    let major = parts
        .next()
        .and_then(|p| p.parse::<u32>().ok())
        .unwrap_or(0);
    let minor = parts
        .next()
        .and_then(|p| p.parse::<u32>().ok())
        .unwrap_or(0);
    (major, minor) < (2, 2)
}

/// Turn the parented objects among `entities` that hold **world-space**
/// transforms (loaded from a scene saved before transforms were
/// parent-relative) into parent-relative ones, keeping every object where it
/// was. Objects outside `entities` are neither converted nor changed; their
/// world poses, where a listed object's parent is one of them, are read as
/// they stand now.
pub fn convert_legacy_world_transforms(world: &mut World, entities: &[Entity]) {
    let listed: std::collections::HashSet<Entity> = entities.iter().copied().collect();
    // Every object's pose as loaded, before any is rewritten: a child is
    // converted against its parent's world-space value, not its new local one.
    let poses: HashMap<Entity, DMat4> = world
        .query::<&Transform>()
        .map(|(entity, transform)| (entity, to_matrix(&transform.load())))
        .collect();
    for &entity in entities {
        let Some(parent) = world.get::<Parent>(entity).map(|p| p.0) else {
            continue;
        };
        let (Some(own), Some(parent_pose)) = (poses.get(&entity), poses.get(&parent)) else {
            continue;
        };
        // A parent outside the list is already parent-relative: its world pose
        // is its chain, not its stored value.
        let parent_pose = if listed.contains(&parent) {
            *parent_pose
        } else {
            world_matrix_of(world, parent).unwrap_or(*parent_pose)
        };
        let local = from_matrix(parent_pose.inverse() * *own);
        if let Some(mut transform) = world.get_mut::<Transform>(entity) {
            transform.set(local);
        }
    }
}

/// [`convert_legacy_world_transforms`] over every object in `world`.
pub fn convert_all_legacy_world_transforms(world: &mut World) {
    let entities: Vec<Entity> = world
        .query::<&Transform>()
        .map(|(entity, _)| entity)
        .collect();
    convert_legacy_world_transforms(world, &entities);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world_ext::SpawnObject;

    fn spawn(world: &mut World, parent: Option<Entity>, t: TransformValue) -> Entity {
        world
            .spawn_object(SpawnObject::new("o").with_parent(parent).with_transform(t))
            .unwrap()
    }

    fn at(position: [f64; 3]) -> TransformValue {
        TransformValue {
            position,
            ..TransformValue::default()
        }
    }

    fn near(a: [f64; 3], b: [f64; 3]) -> bool {
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-4)
    }

    #[test]
    fn a_child_is_placed_relative_to_its_parent() {
        let mut world = World::new();
        let parent = spawn(&mut world, None, at([10.0, 0.0, 0.0]));
        let child = spawn(&mut world, Some(parent), at([1.0, 2.0, 3.0]));
        let w = world_transform_of(&world, child).unwrap();
        assert!(near(w.position, [11.0, 2.0, 3.0]), "{w:?}");
    }

    #[test]
    fn a_rotated_parent_swings_its_child() {
        let mut world = World::new();
        let parent = spawn(
            &mut world,
            None,
            TransformValue {
                rotation: [0.0, 90.0, 0.0],
                ..TransformValue::default()
            },
        );
        let child = spawn(&mut world, Some(parent), at([1.0, 0.0, 0.0]));
        let w = world_transform_of(&world, child).unwrap();
        assert!(near(w.position, [0.0, 0.0, -1.0]), "{w:?}");
    }

    #[test]
    fn reparenting_keeps_the_world_pose() {
        let mut world = World::new();
        let folder = spawn(
            &mut world,
            None,
            TransformValue {
                position: [5.0, 1.0, 0.0],
                rotation: [0.0, 30.0, 0.0],
                scale: [2.0, 2.0, 2.0],
            },
        );
        let object = spawn(&mut world, None, at([3.0, 4.0, 5.0]));
        let before = world_transform_of(&world, object).unwrap();
        reparent_keeping_world(&mut world, object, Some(folder)).unwrap();
        let after = world_transform_of(&world, object).unwrap();
        assert!(
            near(before.position, after.position),
            "{before:?} {after:?}"
        );
        // Moving the folder now moves the object, and only because of the link.
        let mut moved = world.get::<Transform>(folder).unwrap().load();
        moved.position[0] += 10.0;
        world.get_mut::<Transform>(folder).unwrap().set(moved);
        let later = world_transform_of(&world, object).unwrap();
        assert!(near(
            later.position,
            [
                after.position[0] + 10.0,
                after.position[1],
                after.position[2]
            ]
        ));
    }

    fn scaled(scale: [f32; 3]) -> TransformValue {
        TransformValue {
            scale,
            ..TransformValue::default()
        }
    }

    /// An object that shrinks to nothing and grows again has under it what was
    /// put there meanwhile, where it was put.
    #[test]
    fn what_goes_under_a_flat_object_is_there_when_that_has_a_size_again() {
        for flat in [[0.0; 3], [1.0, 0.0, 1.0], [0.0, 1.0, -0.0]] {
            let mut world = World::new();
            let place = TransformValue {
                position: [5.0, 1.0, 0.0],
                rotation: [0.0, 30.0, 0.0],
                scale: flat,
            };
            let parent = spawn(&mut world, None, place);
            let object = spawn(&mut world, None, at([3.0, 4.0, 5.0]));
            let kept = reparent_keeping_world(&mut world, object, Some(parent)).unwrap();
            assert_eq!(kept, KeptPose::Flattened, "{flat:?}");
            let local = world.get::<Transform>(object).unwrap().load();
            let numbers = local.rotation.iter().chain(&local.scale);
            assert!(numbers.copied().all(f32::is_finite), "{local:?}");
            let seen = world_transform_of(&world, object).unwrap();
            assert!(seen.rotation.iter().all(|it| it.is_finite()), "{seen:?}");

            let mut place = world.get_mut::<Transform>(parent).unwrap();
            place.get_mut().scale = [1.0; 3];
            drop(place);
            let after = world_transform_of(&world, object).unwrap();
            assert!(near(after.position, [3.0, 4.0, 5.0]), "{after:?}");

            // Out from under a flat one again: it has a place, and no size.
            let mut place = world.get_mut::<Transform>(parent).unwrap();
            place.get_mut().scale = [0.0; 3];
            drop(place);
            reparent_keeping_world(&mut world, object, None).unwrap();
            let out = world.get::<Transform>(object).unwrap().load();
            assert_eq!(out.scale, [0.0; 3]);
            assert!(near(out.position, [5.0, 1.0, 0.0]), "{out:?}");
            assert_eq!(out.rotation, [0.0; 3]);
        }
    }

    #[test]
    fn a_flat_matrix_is_turned_as_its_other_axes_say() {
        let turned = TransformValue {
            position: [1.0, 2.0, 3.0],
            rotation: [20.0, 40.0, 60.0],
            scale: [2.0, 3.0, 4.0],
        };
        for axis in 0..3 {
            let mut flat = turned;
            flat.scale[axis] = 0.0;
            let back = from_matrix(to_matrix(&flat));
            let whole = TransformValue {
                scale: turned.scale,
                ..back
            };
            let off = to_matrix(&whole) - to_matrix(&turned);
            let off = off.to_cols_array().map(f64::abs);
            assert!(off.iter().all(|it| *it < 1e-5), "{back:?}");
            let apart = (0..3).map(|n| (back.scale[n] - flat.scale[n]).abs());
            assert!(apart.into_iter().all(|it| it < 1e-5), "{back:?}");
        }
        // One axis left: that one is where it was.
        for axis in 0..3 {
            let mut line = turned;
            line.scale = [0.0; 3];
            line.scale[axis] = 2.0;
            let (matrix, back) = (to_matrix(&line), from_matrix(to_matrix(&line)));
            assert!(to_matrix(&back).abs_diff_eq(matrix, 1e-5), "{back:?}");
        }
    }

    #[test]
    fn a_reparent_that_reshapes_the_object_says_so() {
        let turn = |rotation| TransformValue {
            rotation,
            ..TransformValue::default()
        };
        let uneven = scaled([4.0, 1.0, 1.0]);
        let cases = [
            (scaled([2.0; 3]), turn([10.0, 20.0, 30.0]), KeptPose::Whole),
            (uneven, TransformValue::default(), KeptPose::Whole),
            // A quarter turn only swaps the axes.
            (uneven, turn([0.0, 90.0, 0.0]), KeptPose::Whole),
            (uneven, turn([0.0, 30.0, 0.0]), KeptPose::Reshaped),
            (
                scaled([-1.0, 1.0, 1.0]),
                turn([0.0, 30.0, 0.0]),
                KeptPose::Whole,
            ),
        ];
        for (parent, object, expected) in cases {
            let mut world = World::new();
            let parent = spawn(&mut world, None, parent);
            let object = spawn(&mut world, None, object);
            let kept = reparent_keeping_world(&mut world, object, Some(parent)).unwrap();
            assert_eq!(kept, expected);
            let place = world_transform_of(&world, object).unwrap().position;
            assert!(near(place, [0.0; 3]), "{place:?}");
        }
        // Far from the middle of the world the angles are as good.
        let mut world = World::new();
        let place = TransformValue {
            position: [6.4e6, 0.0, 0.0],
            rotation: [10.0, 20.0, 30.0],
            scale: [2.0; 3],
        };
        let parent = spawn(&mut world, None, place);
        let object = spawn(&mut world, None, at([6.4e6, 5.0, 0.0]));
        let kept = reparent_keeping_world(&mut world, object, Some(parent)).unwrap();
        assert_eq!(kept, KeptPose::Whole);
    }

    #[test]
    fn setting_a_world_pose_writes_the_local_one() {
        let mut world = World::new();
        let parent = spawn(&mut world, None, at([10.0, 0.0, 0.0]));
        let child = spawn(&mut world, Some(parent), TransformValue::default());
        set_world_transform(&world, child, at([12.0, 0.0, 0.0]));
        assert!(near(
            world.get::<Transform>(child).unwrap().load().position,
            [2.0, 0.0, 0.0]
        ));
    }

    #[test]
    fn legacy_world_values_become_parent_relative() {
        let mut world = World::new();
        let parent = spawn(&mut world, None, at([10.0, 0.0, 0.0]));
        // Saved as world-space: the child sat at x = 11.
        let child = spawn(&mut world, Some(parent), at([11.0, 2.0, 3.0]));
        convert_all_legacy_world_transforms(&mut world);
        assert!(near(
            world.get::<Transform>(child).unwrap().load().position,
            [1.0, 2.0, 3.0]
        ));
        assert!(near(
            world.get::<Transform>(parent).unwrap().load().position,
            [10.0, 0.0, 0.0]
        ));
    }
}
