//! Where the camera goes to look at an object: far enough back that what the
//! object and everything under it draw fits the view, however large that is.
//!
//! What an object draws is what its kinds' pick shapes say
//! (`PickRegistration::shape`). An object that draws nothing (an empty, a
//! folder of empties) is framed by its position and those under it.

use engine_backend::scene::hierarchy_transform::{world_matrix_of, world_transform_of};
use engine_backend::scene::pick::local_bounds;
use engine_backend::scene::SceneWorldExt;
use engine_backend::subsystems::render::EditorCameraState;
use glam::DVec3;
use pulsar_scenedb::{Entity, World};

use super::LevelEditorCameraState;
use crate::state::build::FramingRequest;

/// The vertical field of view used until the viewport has drawn a frame: the
/// default of `rendering.camera_fov_y_degrees`.
pub const DEFAULT_FOV_Y: f32 = std::f32::consts::FRAC_PI_4;

/// How far the camera stands from something with no size.
const POINT_DISTANCE: f64 = 8.0;
/// The room left around what is framed.
const MARGIN: f64 = 1.2;
/// The least gap between the eye and the object: clear of the near plane (0.1).
const CLEARANCE: f64 = 0.2;
/// The far plane of the editor's view (`SceneRenderer::plain_lens`).
const FAR: f64 = 10_000.0;

/// The camera that frames `entity` from `camera` (the origin, looking along -Z,
/// without one), as Focus does: as a plugin frames it
/// ([`crate::extend::CameraFraming`]: a voxel world over its ground), or back
/// from any other object along the current view until its bounds fit
/// ([`viewpoint`]). The error says why a plugin cannot frame it.
pub fn framed_camera(
    world: &World,
    entity: Entity,
    camera: Option<&LevelEditorCameraState>,
    fov_y: f32,
) -> Result<LevelEditorCameraState, String> {
    let eye = camera.map_or(DVec3::ZERO, |c| DVec3::from_array(c.position));
    let forward = camera.map_or(DVec3::NEG_Z, |c| {
        let (sy, cy) = f64::from(c.yaw).sin_cos();
        let (sp, cp) = f64::from(c.pitch).sin_cos();
        DVec3::new(sy * cp, sp, -cy * cp)
    });
    let (position, forward) = match crate::extend::frame_object(world, entity, eye, forward) {
        Some(framed) => framed?,
        None => (viewpoint(world, entity, forward, fov_y), forward),
    };
    Ok(LevelEditorCameraState {
        position: position.to_array(),
        yaw: forward.x.atan2(-forward.z) as f32,
        pitch: forward.y.clamp(-1.0, 1.0).asin() as f32,
    })
}

/// The flight `request` asks for from `camera`.
pub(crate) fn frame_request(
    world: &World,
    request: &FramingRequest,
    camera: EditorCameraState,
    fov_y: f32,
) -> Result<EditorCameraState, String> {
    let entity = world
        .entity_for(&request.object)
        .ok_or_else(|| format!("The object '{}' is gone", request.object))?;
    let from = LevelEditorCameraState {
        position: camera.position,
        yaw: camera.yaw,
        pitch: camera.pitch,
    };
    let to = framed_camera(world, entity, Some(&from), fov_y)?;
    Ok(EditorCameraState {
        position: to.position,
        yaw: to.yaw,
        pitch: to.pitch,
    })
}

/// Where a camera looking along `forward` sees `entity`, with a vertical field
/// of view of `fov_y` radians.
pub fn viewpoint(world: &World, entity: Entity, forward: DVec3, fov_y: f32) -> DVec3 {
    let objects: Vec<Entity> = std::iter::once(entity)
        .chain(world.descendants_of(Some(entity)))
        .collect();
    let (min, max, draws) = match drawn_box(world, &objects) {
        Some((min, max)) => (min, max, true),
        None => {
            let positions = objects
                .iter()
                .filter_map(|&it| world_transform_of(world, it))
                .map(|pose| DVec3::from_array(pose.position));
            let (min, max) = enclose(positions).unwrap_or_default();
            (min, max, false)
        }
    };
    let radius = (max - min).length() * 0.5;
    let fit = radius * MARGIN / (f64::from(fov_y) * 0.5).sin();
    let distance = if draws {
        // Never inside it; and for one too large to see whole, near enough
        // that its surface is within the far plane.
        fit.min(radius + FAR * 0.5).max(radius + CLEARANCE)
    } else {
        fit.max(POINT_DISTANCE)
    };
    (min + max) * 0.5 - forward * distance
}

/// The world box around what `objects` draw.
fn drawn_box(world: &World, objects: &[Entity]) -> Option<(DVec3, DVec3)> {
    let corners = objects.iter().flat_map(|&object| {
        let local = local_bounds(world, object);
        let placed = local.zip(world_matrix_of(world, object));
        placed.into_iter().flat_map(|((min, max), matrix)| {
            let (min, max) = (min.as_dvec3(), max.as_dvec3());
            (0..8).map(move |corner: u8| {
                let pick = |bit, low, high| if corner & bit == 0 { low } else { high };
                matrix.transform_point3(DVec3::new(
                    pick(1, min.x, max.x),
                    pick(2, min.y, max.y),
                    pick(4, min.z, max.z),
                ))
            })
        })
    });
    enclose(corners)
}

/// The box around `points`; `None` without any.
fn enclose(points: impl Iterator<Item = DVec3>) -> Option<(DVec3, DVec3)> {
    points.fold(None, |around, at| {
        Some(match around {
            Some((min, max)) => (DVec3::min(min, at), DVec3::max(max, at)),
            None => (at, at),
        })
    })
}

#[cfg(test)]
#[path = "framing_tests.rs"]
pub(super) mod tests;
