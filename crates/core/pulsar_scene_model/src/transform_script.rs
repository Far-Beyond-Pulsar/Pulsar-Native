//! `Transform` as scripts see it.
//!
//! The methods below are the whole script surface of an object's transform:
//! the VM lists them as `Transform::position`, `Transform::set_position`,
//! and so on, grouped under the component's reference type, and Blueprint
//! palettes and TypeScript declarations are generated from the same
//! signatures. Getters read the component. Setters are world methods: they
//! consult the registered [`MotionGate`](crate::motion::MotionGate)s (so a
//! `Static` object cannot be moved at runtime) and then write through
//! `World::get_mut`, whose guard reports the change to subscribers and the
//! GPU mirror when it drops.
//!
//! A value that is not a finite number (from a division by zero, say) is refused
//! with an error and the object keeps what it had: it would reach what is drawn,
//! simulated and saved.
//!
//! Rotation is Euler angles in degrees (applied Y, X, Z), as stored.

use glam::{DVec3, EulerRot, Quat, Vec3};
use pulsar_scenedb::{component_methods, Entity, World};

use crate::components::{Transform, TransformValue};
use crate::hierarchy_transform::world_transform_of;
use crate::motion::ensure_can_move;

/// Write `change`, which is of `value`, to `entity`'s transform if it may move.
fn write(
    world: &mut World,
    entity: Entity,
    value: Vec3,
    change: impl FnOnce(&mut TransformValue),
) -> Result<(), String> {
    if !value.is_finite() {
        return Err(format!(
            "({}, {}, {}) has a part that is not a finite number, such as the result of a division by zero; the object stays as it was",
            value.x, value.y, value.z
        ));
    }
    ensure_can_move(world, entity)?;
    let mut transform = world
        .get_mut::<Transform>(entity)
        .ok_or_else(|| format!("{entity:?} has no Transform"))?;
    change(transform.get_mut());
    Ok(())
}

/// `axis` of an object rotated by `degrees` (applied Y, X, Z).
fn turned([x, y, z]: [f32; 3], axis: Vec3) -> Vec3 {
    Quat::from_euler(
        EulerRot::YXZ,
        y.to_radians(),
        x.to_radians(),
        z.to_radians(),
    ) * axis
}

#[component_methods]
impl Transform {
    /// Position relative to the parent, or in the world for an object without
    /// one (to f32: script vectors are f32).
    #[reflect_method(side_effect_free, category = "Transform")]
    fn position(&self) -> Vec3 {
        DVec3::from(self.load().position).as_vec3()
    }

    /// Position in the world, whatever the object is under (to f32: script
    /// vectors are f32).
    #[world_method(side_effect_free, category = "Transform")]
    fn world_position(world: &World, entity: Entity) -> Result<Vec3, String> {
        let transform = world_transform_of(world, entity)
            .ok_or_else(|| format!("{entity:?} has no Transform"))?;
        Ok(DVec3::from(transform.position).as_vec3())
    }

    /// Euler rotation in degrees, relative to the parent.
    #[reflect_method(side_effect_free, category = "Transform")]
    fn rotation_degrees(&self) -> Vec3 {
        Vec3::from(self.load().rotation)
    }

    /// Scale relative to the parent.
    #[reflect_method(side_effect_free, category = "Transform")]
    fn scale(&self) -> Vec3 {
        Vec3::from(self.load().scale)
    }

    /// The way the object faces, 1 long: its -Z, as turned by its rotation.
    #[reflect_method(side_effect_free, category = "Transform")]
    fn forward_vector(&self) -> Vec3 {
        turned(self.load().rotation, Vec3::NEG_Z)
    }

    /// The object's right, 1 long: its +X, as turned by its rotation.
    #[reflect_method(side_effect_free, category = "Transform")]
    fn right_vector(&self) -> Vec3 {
        turned(self.load().rotation, Vec3::X)
    }

    /// The object's up, 1 long: its +Y, as turned by its rotation.
    #[reflect_method(side_effect_free, category = "Transform")]
    fn up_vector(&self) -> Vec3 {
        turned(self.load().rotation, Vec3::Y)
    }

    /// Set the position relative to the parent. Fails if the object is not
    /// allowed to move.
    #[world_method(category = "Transform")]
    fn set_position(world: &mut World, entity: Entity, position: Vec3) -> Result<(), String> {
        write(world, entity, position, |t| {
            t.position = position.as_dvec3().to_array()
        })
    }

    /// Move by `delta`. Fails if the object is not allowed to move.
    #[world_method(category = "Transform")]
    fn translate(world: &mut World, entity: Entity, delta: Vec3) -> Result<(), String> {
        write(world, entity, delta, |t| {
            t.position = (DVec3::from(t.position) + delta.as_dvec3()).to_array()
        })
    }

    /// Set the Euler rotation (degrees), relative to the parent. Fails if the object is not allowed
    /// to move.
    #[world_method(category = "Transform")]
    fn set_rotation_degrees(
        world: &mut World,
        entity: Entity,
        rotation: Vec3,
    ) -> Result<(), String> {
        write(world, entity, rotation, |t| {
            t.rotation = rotation.to_array()
        })
    }

    /// Set the scale relative to the parent. Fails if the object is not allowed
    /// to move.
    #[world_method(category = "Transform")]
    fn set_scale(world: &mut World, entity: Entity, scale: Vec3) -> Result<(), String> {
        write(world, entity, scale, |t| t.scale = scale.to_array())
    }
}
