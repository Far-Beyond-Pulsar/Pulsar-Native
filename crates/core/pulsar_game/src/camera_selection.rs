//! Camera selection for play-mode frames.
//!
//! Reads the frame's view camera from the ONE shared world instead of
//! special-casing freecam everywhere. In order of precedence:
//!
//! 1. a camera gameplay pushed per window with `WindowManager::set_camera`
//!    (the hosts check that before calling in here);
//! 2. the **view target**'s camera: the player's view target
//!    ([`ViewTargets`](crate::view_target::ViewTargets), set by possession to
//!    the pawn) looks through the best enabled `CameraComponent` on that
//!    object, else on an object beneath it. While the view blends from one
//!    target to the next, the camera stands between theirs;
//! 3. the best enabled `CameraComponent` in the world: the highest priority,
//!    ties to the earlier object;
//! 4. the first live `ObjectType::Camera` entity (the editor's camera
//!    object), positioned by its own `Transform`, with the free camera's lens;
//! 5. the freecam (the hosts' fallback when this returns `None`).
//!
//! A camera is positioned by its owner object's world matrix, resolved
//! through the hierarchy, so a camera parented under a character follows it
//! the next frame. Which `CameraComponent` is the better one, and what its
//! projection means, is Helio's (`helio_component::components::camera_component`).
//!
//! What is drawn is the chosen camera changed by the plugins' view modifiers
//! ([`camera_for_frame`]): a shake moves the view, not the camera.
//!
//! The camera's identity goes with the frame ([`RenderCamera::identity`]):
//! the lens and camera post-process on its object are the view's (those
//! matched to the render view's `view_id`, 0 for these windows, where it has
//! none), and a change of camera is a camera cut to the renderer, unless the
//! view blended there ([`RenderCamera::blend`]).

use crate::render_camera::RenderCamera;
use crate::view_target::{PlayerView, Watched};
use engine_backend::scene::game_hooks::ViewTurn;
use engine_backend::scene::view_modifier::{modify_view, ModifiedView};
use engine_backend::scene::{
    hierarchy_transform::world_matrix_of, CameraIdentity, CameraShare, CameraShares, SceneWorldExt,
    ViewOverride,
};
use helio_component::components::{
    camera_on_object, highest_priority_camera, CameraRig, ResolvedProjection, SelectedCamera,
};
use pulsar_scene_model::camera_cuts;
use pulsar_scene_model::motion::Stance;
use pulsar_scenedb::{Entity, World};

/// `rig` turned by a look no tick has applied yet: the control yaw and pitch the
/// camera follows, moved by the same amounts, under the same limits, as the tick
/// that applies it will move the control rotation (`ViewTurn`, the character's
/// own rule), so the next tick's view is this one. A rig that does not follow the
/// control rotation is not turned.
pub fn turned_rig(
    rig: CameraRig,
    camera: &helio_component::components::CameraComponent,
    turn: &ViewTurn,
) -> CameraRig {
    let Some(yaw) = rig.control_yaw else {
        return rig;
    };
    let (low, high) = camera.pitch_limits_deg();
    CameraRig {
        control_yaw: Some(yaw + turn.yaw_degrees.to_radians()),
        pitch: turn
            .pitched(rig.pitch.to_degrees())
            .clamp(low, high)
            .to_radians(),
        ..rig
    }
}

/// `owner`'s world pose as a [`RenderCamera`] with the lens `lens` describes.
///
/// The camera looks down its own -Z with its own +Y up, rotated as every
/// object is (`Transform.rotation` = Euler degrees YXZ, `[pitch, yaw,
/// roll]`), so a camera placed on a planet's side stands on it. The eye is
/// the f64 world position.
fn render_camera(
    world: &World,
    owner: Entity,
    lens: Option<ResolvedProjection>,
    rig: Option<CameraRig>,
) -> Option<RenderCamera> {
    let matrix = world_matrix_of(world, owner)?;
    let (_, rotation, position) = matrix.to_scale_rotation_translation();
    let owner_rotation = rotation.as_quat();
    // The camera's own rig: its eye in the owner's space, its pitch about the
    // owner's right axis (positive looks up), and an arm that stands it back
    // along the view direction. Without one the camera is the owner's pose.
    let (rotation, position) = match rig {
        Some(rig) => rig.stand(Stance::around(world, owner), owner_rotation, position),
        None => (owner_rotation, position),
    };
    let (fov_y, near, far) = RenderCamera::PLAIN_LENS;
    let mut camera = RenderCamera {
        position,
        identity: Some(CameraIdentity {
            object: owner,
            component: None,
        }),
        blend: Default::default(),
        cuts: 0,
        // A camera on a ship stands in the ship's frame and sees the sea: only
        // a passage into other content restricts a view (`FreeCam::fly`).
        coordinate_space: None,
        forward: rotation * glam::Vec3::NEG_Z,
        up: rotation * glam::Vec3::Y,
        fov_y,
        near,
        far,
        orthographic_half_height: None,
    };
    match lens {
        Some(ResolvedProjection::Perspective { fov_y, near, far }) => {
            camera.fov_y = fov_y;
            camera.near = near;
            camera.far = far;
        }
        Some(ResolvedProjection::Orthographic {
            half_height,
            near,
            far,
        }) => {
            camera.near = near;
            camera.far = far;
            camera.orthographic_half_height = Some(half_height);
        }
        None => {}
    }
    Some(camera)
}

fn component_camera(
    world: &World,
    selected: Option<SelectedCamera>,
    turn: Option<&ViewTurn>,
) -> Option<RenderCamera> {
    let selected = selected?;
    let rig = selected.camera.rig();
    let rig = match turn {
        Some(turn) => turned_rig(rig, &selected.camera, turn),
        None => rig,
    };
    let camera = render_camera(
        world,
        selected.owner,
        Some(selected.camera.resolved_projection()),
        Some(rig),
    )?;
    Some(RenderCamera {
        identity: Some(CameraIdentity {
            object: selected.owner,
            component: Some(selected.instance),
        }),
        ..camera
    })
}

/// The camera `view_target` looks through, if it (or an object beneath it)
/// has an enabled camera that can be placed, its view turned by `turn`.
pub(crate) fn view_target_camera(
    world: &World,
    view_target: Entity,
    turn: Option<&ViewTurn>,
) -> Option<RenderCamera> {
    component_camera(world, camera_on_object(world, view_target), turn)
}

/// Whether the view target's own camera is the frame's camera (the free camera
/// stands down for it, see `possession::PossessionGate`). `false` for no
/// target, or a target with no usable camera: then the world's other cameras,
/// or the free camera, show the game.
pub fn view_target_drives_camera(
    store: &pulsar_scenedb::SceneDb,
    view_target: Option<Entity>,
) -> bool {
    view_target.is_some_and(|target| view_target_camera(&store.world, target, None).is_some())
}

/// The frame's camera from the top of the precedence: `pushed` (gameplay's
/// `WindowManager::set_camera` for the window) wins, then the shared world's
/// ([`select_world_camera`]). `None` means the host's free camera.
pub fn camera_for_frame(
    pushed: Option<RenderCamera>,
    store: &pulsar_scenedb::SceneDb,
    view: impl Into<PlayerView>,
) -> Option<RenderCamera> {
    camera_for_frame_turned(pushed, store, view, None)
}

/// [`camera_for_frame`] with the view target's view turned by `turn`: the look no
/// tick has applied yet (`game_hooks::pending_view_turn`). Only the view target's
/// camera is turned; a pushed camera and the world's other cameras are not the
/// player's view.
pub fn camera_for_frame_turned(
    pushed: Option<RenderCamera>,
    store: &pulsar_scenedb::SceneDb,
    view: impl Into<PlayerView>,
    turn: Option<&ViewTurn>,
) -> Option<RenderCamera> {
    pushed
        .or_else(|| select_world_camera_turned(store, &view.into(), turn))
        .map(|camera| modified(&store.world, with_cuts(&store.world, camera)))
}

/// `camera` with the plugins' view modifiers applied (`view_modifier`): what is
/// drawn, not what was chosen. [`select_world_camera`] is the camera without
/// them, for gameplay and the free camera that starts from it.
fn modified(world: &World, camera: RenderCamera) -> RenderCamera {
    let mut view = ModifiedView {
        position: camera.position,
        forward: camera.forward,
        up: camera.up,
        fov_y: camera.fov_y,
        camera: camera.identity.map(|identity| identity.object),
    };
    modify_view(world, &mut view);
    RenderCamera {
        position: view.position,
        forward: view.forward,
        up: view.up,
        fov_y: view.fov_y,
        ..camera
    }
}

/// Resolve the shared-world camera, if any, in the precedence above.
/// `view` is what the local player looks through (`ViewTargets::local_view`),
/// or one object to look through.
pub fn select_world_camera(
    store: &pulsar_scenedb::SceneDb,
    view: impl Into<PlayerView>,
) -> Option<RenderCamera> {
    select_world_camera_turned(store, &view.into(), None)
        .map(|camera| with_cuts(&store.world, camera))
}

/// `camera` as chosen now, with the cuts asked for so far.
fn with_cuts(world: &World, camera: RenderCamera) -> RenderCamera {
    RenderCamera {
        cuts: camera_cuts::count(world),
        ..camera
    }
}

fn select_world_camera_turned(
    store: &pulsar_scenedb::SceneDb,
    view: &PlayerView,
    turn: Option<&ViewTurn>,
) -> Option<RenderCamera> {
    let world = &store.world;
    // A held view (`ViewOverride`, a cutscene for one) is above the view target.
    let held = world
        .query::<&ViewOverride>()
        .next()
        .map(|(entity, held)| (entity, held.weight));
    if let Some((target, weight)) = held {
        let camera = view_target_camera(world, target, None)
            .or_else(|| render_camera(world, target, None, None));
        if let Some(camera) = camera {
            if weight >= 1.0 {
                return Some(camera);
            }
            // With no camera under it (the host's free camera) there is
            // nothing to blend from.
            return Some(match unheld_camera(world, view, turn) {
                Some(under) => blended(under, camera, weight),
                None => camera,
            });
        }
    }
    unheld_camera(world, view, turn)
}

/// `from` moved `weight` of the way to `to`: the eye and lens straight, the
/// orientation along the shortest turn. The nearer side gives what cannot be
/// mixed: identity (its post-process), clip planes, and, where the two differ
/// in projection or coordinate space, the whole camera.
pub(crate) fn blended(from: RenderCamera, to: RenderCamera, weight: f32) -> RenderCamera {
    let weight = if weight.is_finite() {
        weight.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let near = if weight < 0.5 { from } else { to };
    if from.coordinate_space != to.coordinate_space
        || from.orthographic_half_height.is_some() != to.orthographic_half_height.is_some()
    {
        return near;
    }
    let orientation = |c: &RenderCamera| {
        let forward = c.forward.normalize_or(glam::Vec3::NEG_Z);
        let right = forward
            .cross(c.up)
            .normalize_or(forward.any_orthonormal_vector());
        let up = right.cross(forward);
        glam::Quat::from_mat3(&glam::Mat3::from_cols(right, up, -forward))
    };
    let turned = orientation(&from).slerp(orientation(&to), weight);
    let mix = |a: f32, b: f32| a + (b - a) * weight;
    RenderCamera {
        position: from.position.lerp(to.position, f64::from(weight)),
        forward: turned * glam::Vec3::NEG_Z,
        up: turned * glam::Vec3::Y,
        fov_y: mix(from.fov_y, to.fov_y),
        blend: shares(&from).mixed(shares(&to), weight),
        orthographic_half_height: from
            .orthographic_half_height
            .zip(to.orthographic_half_height)
            .map(|(a, b)| mix(a, b)),
        ..near
    }
}

/// The cameras `camera` is made of.
fn shares(camera: &RenderCamera) -> CameraShares {
    camera.blend.or_alone(CameraShare {
        object: camera.identity.map(|identity| identity.object),
        fov_y: camera.fov_y,
        weight: 1.0,
    })
}

/// The camera with no held view: the player's, between the targets it blends
/// from and to.
fn unheld_camera(
    world: &World,
    view: &PlayerView,
    turn: Option<&ViewTurn>,
) -> Option<RenderCamera> {
    // `None`: the host's free camera, which nothing here can blend to.
    let arriving = view
        .target()
        .and_then(|target| view_target_camera(world, target, turn))
        .or_else(|| world_camera(world))?;
    let leaving = view
        .outgoing()
        .filter_map(|(from, weight)| Some((left_camera(world, from)?, weight)))
        .reduce(|(from, moved), (to, weight)| (blended(from, to, weight), moved));
    Some(match leaving {
        Some((from, _)) => blended(from, arriving, view.arrival()),
        None => arriving,
    })
}

/// The camera a blend leaves from: the target's own, else where it was last
/// seen, else the world's pick.
pub(crate) fn left_camera(world: &World, from: &Watched) -> Option<RenderCamera> {
    from.target
        .and_then(|target| view_target_camera(world, target, None))
        .or(from.seen)
        .or_else(|| world_camera(world))
}

/// The world's own pick, with no target.
fn world_camera(world: &World) -> Option<RenderCamera> {
    if let Some(camera) = component_camera(world, highest_priority_camera(world), None) {
        return Some(camera);
    }
    // The editor's camera object: only a transform, so the free camera's lens.
    world
        .camera_entities()
        .into_iter()
        .find_map(|entity| render_camera(world, entity, None, None))
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_backend::scene::{ObjectType, Transform, TransformValue, Visibility};

    /// The rendered camera comes from the shared world, not a
    /// renderer-private copy -- an ObjectType::Camera entity's transform
    /// drives the view.
    #[test]
    fn a_camera_typed_entity_drives_the_view_from_the_shared_world() {
        let mut store = engine_backend::scene::new_scene();
        let cam = store
            .world
            .spawn_object(engine_backend::scene::SpawnObject::new("View").with_id("view"))
            .unwrap();
        store.world.insert(cam, ObjectType::Camera);
        store.world.insert(
            cam,
            Transform::new(TransformValue {
                position: [3.0, 4.0, 5.0],
                rotation: [0.0; 3],
                scale: [1.0; 3],
            }),
        );

        let resolved = select_world_camera(&store, None).expect("world camera");
        assert_eq!(resolved.position, glam::DVec3::new(3.0, 4.0, 5.0));
        // Zero rotation looks down -Z, matching the editor camera convention.
        assert!(
            resolved.forward.abs_diff_eq(glam::Vec3::NEG_Z, 1e-6),
            "must face -Z at zero yaw"
        );
        assert!(resolved.up.abs_diff_eq(glam::Vec3::Y, 1e-6));
    }

    /// A camera on a planet's surface, millions of metres out and rolled to
    /// stand on it, keeps its f64 eye and its own up.
    #[test]
    fn a_camera_on_a_planet_keeps_its_eye_and_its_up() {
        let mut store = engine_backend::scene::new_scene();
        let cam = store
            .world
            .spawn_object(engine_backend::scene::SpawnObject::new("Surface").with_id("surface"))
            .unwrap();
        store.world.insert(cam, ObjectType::Camera);
        // On the planet's -X side (radius 6371 km), 1.7 m above it: rolled
        // 90 degrees, its up is -X.
        let eye = [-6_371_001.7, 0.25, 0.125];
        store.world.insert(
            cam,
            Transform::new(TransformValue {
                position: eye,
                rotation: [0.0, 0.0, 90.0],
                scale: [1.0; 3],
            }),
        );

        let resolved = select_world_camera(&store, None).expect("world camera");
        assert!((resolved.position - glam::DVec3::from_array(eye)).length() < 1e-6);
        assert!(
            resolved.up.abs_diff_eq(glam::Vec3::NEG_X, 1e-5),
            "{:?}",
            resolved.up
        );
        assert!(resolved.forward.abs_diff_eq(glam::Vec3::NEG_Z, 1e-5));
    }

    /// Each scene camera is its own identity, which the camera keeps as it
    /// moves: the renderer cuts on a change of camera, not on motion.
    #[test]
    fn the_cameras_identity_travels_with_the_view() {
        let mut store = engine_backend::scene::new_scene();
        let mut at = |id: &str| {
            let entity = store
                .world
                .spawn_object(engine_backend::scene::SpawnObject::new(id).with_id(id))
                .unwrap();
            store.world.insert(entity, ObjectType::Camera);
            entity
        };
        let first = at("first");
        let second = at("second");

        let seen = |store: &pulsar_scenedb::SceneDb| {
            let camera = select_world_camera(store, None).expect("camera");
            assert_eq!(camera.frame_view(1.5).identity, camera.identity);
            camera.identity.expect("a scene camera")
        };
        store.world.insert(first, ViewOverride::default());
        let before = seen(&store);
        assert_eq!(before.object, first);
        assert_eq!(before.component, None);
        store.world.insert(
            first,
            Transform::new(TransformValue {
                position: [5.0, 0.0, 0.0],
                rotation: [0.0; 3],
                scale: [1.0; 3],
            }),
        );
        assert_eq!(seen(&store), before, "a moved camera is the same one");
        store.world.remove::<ViewOverride>(first);
        store.world.insert(second, ViewOverride::default());
        let after = seen(&store);
        assert_eq!(after.object, second);
    }

    #[test]
    fn a_held_view_is_above_the_view_target_and_goes_back() {
        let mut store = engine_backend::scene::new_scene();
        let mut at = |id: &str, x: f64| {
            let entity = store
                .world
                .spawn_object(engine_backend::scene::SpawnObject::new(id).with_id(id))
                .unwrap();
            store.world.insert(entity, ObjectType::Camera);
            store.world.insert(
                entity,
                Transform::new(TransformValue {
                    position: [x, 0.0, 0.0],
                    rotation: [0.0; 3],
                    scale: [1.0; 3],
                }),
            );
            entity
        };
        let _other = at("other", 1.0);
        let held = at("held", 2.0);

        store.world.insert(held, ViewOverride::default());
        let camera = select_world_camera(&store, None).expect("held camera");
        assert_eq!(camera.position.x, 2.0);
        store.world.remove::<ViewOverride>(held);
        assert!(select_world_camera(&store, None).is_some());
    }

    /// A held view with less than all the weight stands between the camera
    /// that would show without it and its own.
    #[test]
    fn a_held_view_blends_from_the_camera_under_it() {
        let mut store = engine_backend::scene::new_scene();
        let under = placed(&mut store, "Under", [0.0; 3]);
        give_camera(
            &mut store,
            under,
            CameraComponent {
                fov_y_deg: 40.0,
                ..Default::default()
            },
        );
        let held = placed(&mut store, "Held", [10.0, 0.0, 0.0]);
        store.world.insert(held, ObjectType::Camera);
        store.world.insert(
            held,
            Transform::new(TransformValue {
                position: [10.0, 0.0, 0.0],
                rotation: [0.0, 90.0, 0.0],
                scale: [1.0; 3],
            }),
        );
        let mut at = |weight| {
            store.world.insert(held, ViewOverride { weight });
            select_world_camera(&store, None).unwrap()
        };
        assert_eq!(at(0.0).position.x, 0.0);
        assert_eq!(at(1.0).position.x, 10.0);
        let half = at(0.5);
        assert_eq!(half.position.x, 5.0);
        // Halfway between looking down -Z and down -X.
        let diagonal = glam::Vec3::new(-1.0, 0.0, -1.0).normalize();
        assert!(
            half.forward.abs_diff_eq(diagonal, 1e-5),
            "{:?}",
            half.forward
        );
        assert!(half.up.abs_diff_eq(glam::Vec3::Y, 1e-5));
    }

    #[test]
    fn non_camera_objects_and_empty_worlds_yield_none() {
        let mut store = engine_backend::scene::new_scene();
        assert!(select_world_camera(&store, None).is_none());

        let plain = store
            .world
            .spawn_object(engine_backend::scene::SpawnObject::new("Cube"))
            .unwrap();
        store.world.insert(plain, ObjectType::Empty);
        store.world.insert(
            plain,
            Visibility {
                visible: true,
                locked: false,
            },
        );
        assert!(
            select_world_camera(&store, None).is_none(),
            "meshes must not be mistaken for cameras"
        );
    }

    use crate::scene::attachments::{self, NewInstance};
    use helio_component::components::{CameraComponent, CameraProjectionKind, CAMERA_CLASS_NAME};

    fn placed(store: &mut pulsar_scenedb::SceneDb, name: &str, position: [f64; 3]) -> Entity {
        let entity = store
            .world
            .spawn_object(engine_backend::scene::SpawnObject::new(name))
            .unwrap();
        store.world.insert(
            entity,
            Transform::new(TransformValue {
                position,
                rotation: [0.0; 3],
                scale: [1.0; 3],
            }),
        );
        entity
    }

    fn give_camera(store: &mut pulsar_scenedb::SceneDb, owner: Entity, camera: CameraComponent) {
        let instance = attachments::spawn_instance(
            &mut store.world,
            owner,
            NewInstance::new(CAMERA_CLASS_NAME),
        )
        .unwrap();
        store.world.insert(instance, camera);
    }

    /// The camera on a ship moves with it, and sees more than the ship.
    #[test]
    fn a_camera_inside_a_moving_frame_is_not_restricted_to_it() {
        let mut store = engine_backend::scene::new_scene();
        let ship = placed(&mut store, "Ship", [100.0, 0.0, 0.0]);
        let deck = placed(&mut store, "Deck", [0.0, 5.0, 0.0]);
        store.world.reparent(deck, Some(ship)).unwrap();
        give_camera(&mut store, deck, CameraComponent::default());
        engine_backend::scene::frames::set_rigid_frame(&mut store.world, ship, true).unwrap();
        assert_ne!(
            engine_backend::scene::frames::space_of(&store.world, deck),
            0
        );

        let camera = select_world_camera(&store, None).expect("the deck's camera");
        assert_eq!(camera.position, glam::DVec3::new(100.0, 5.0, 0.0));
        assert_eq!(camera.coordinate_space, None);
    }

    fn priority(priority: i32) -> CameraComponent {
        CameraComponent {
            priority,
            ..Default::default()
        }
    }

    /// pushed camera > view target > highest priority CameraComponent >
    /// legacy Camera object > nothing (the free camera).
    #[test]
    fn precedence_runs_pushed_then_view_target_then_priority_then_legacy_then_free() {
        let mut store = engine_backend::scene::new_scene();
        assert!(
            camera_for_frame(None, &store, None).is_none(),
            "free camera"
        );

        let legacy = placed(&mut store, "Legacy", [1.0, 0.0, 0.0]);
        store.world.insert(legacy, ObjectType::Camera);
        let legacy_eye = camera_for_frame(None, &store, None).unwrap().position;
        assert_eq!(legacy_eye, glam::DVec3::new(1.0, 0.0, 0.0));

        let low = placed(&mut store, "Low", [2.0, 0.0, 0.0]);
        let high = placed(&mut store, "High", [3.0, 0.0, 0.0]);
        let target = placed(&mut store, "Target", [4.0, 0.0, 0.0]);
        give_camera(&mut store, low, priority(1));
        give_camera(&mut store, high, priority(8));
        give_camera(&mut store, target, priority(-5));
        assert_eq!(
            camera_for_frame(None, &store, None).unwrap().position.x,
            3.0,
            "the highest priority component outranks the legacy camera"
        );
        assert_eq!(
            camera_for_frame(None, &store, Some(target))
                .unwrap()
                .position
                .x,
            4.0,
            "the view target outranks any priority"
        );

        let pushed =
            RenderCamera::look_at(glam::DVec3::splat(9.0), glam::DVec3::ZERO, glam::Vec3::Y);
        assert_eq!(
            camera_for_frame(Some(pushed), &store, Some(target))
                .unwrap()
                .position,
            glam::DVec3::splat(9.0),
            "a camera gameplay pushed outranks everything"
        );
    }

    #[test]
    fn a_view_target_without_a_camera_falls_through_to_the_rest() {
        let mut store = engine_backend::scene::new_scene();
        let bare = placed(&mut store, "Bare", [0.0; 3]);
        let legacy = placed(&mut store, "Legacy", [7.0, 0.0, 0.0]);
        store.world.insert(legacy, ObjectType::Camera);
        assert!(!view_target_drives_camera(&store, Some(bare)));
        assert_eq!(
            select_world_camera(&store, Some(bare)).unwrap().position.x,
            7.0
        );
        // A dead target is no target.
        let gone = placed(&mut store, "Gone", [0.0; 3]);
        store.world.despawn_tree(gone);
        assert!(!view_target_drives_camera(&store, Some(gone)));
        assert_eq!(
            select_world_camera(&store, Some(gone)).unwrap().position.x,
            7.0
        );
    }

    #[test]
    fn fov_near_far_and_projection_come_from_the_component() {
        let mut store = engine_backend::scene::new_scene();
        let owner = placed(&mut store, "Cam", [0.0; 3]);
        give_camera(
            &mut store,
            owner,
            CameraComponent {
                fov_y_deg: 60.0,
                near: 0.5,
                far: 300.0,
                ..Default::default()
            },
        );
        let seen = select_world_camera(&store, None).unwrap();
        assert!((seen.fov_y - 60f32.to_radians()).abs() < 1e-6);
        assert_eq!((seen.near, seen.far), (0.5, 300.0));
        assert_eq!(seen.orthographic_half_height, None);

        let ortho = placed(&mut store, "Ortho", [0.0; 3]);
        give_camera(
            &mut store,
            ortho,
            CameraComponent {
                priority: 1,
                projection: CameraProjectionKind::Orthographic,
                orthographic_size: 12.0,
                ..Default::default()
            },
        );
        let seen = select_world_camera(&store, None).unwrap();
        assert_eq!(seen.orthographic_half_height, Some(12.0));
        #[cfg(feature = "client")]
        assert!(matches!(
            seen.frame_view(1.5).projection,
            engine_backend::subsystems::render::FrameProjection::Orthographic { half_height }
                if half_height == 12.0
        ));

        // The legacy camera object keeps the free camera's lens.
        let mut legacy_store = engine_backend::scene::new_scene();
        let legacy = placed(&mut legacy_store, "Legacy", [0.0; 3]);
        legacy_store.world.insert(legacy, ObjectType::Camera);
        let lens = RenderCamera::PLAIN_LENS;
        let seen = select_world_camera(&legacy_store, None).unwrap();
        assert_eq!((seen.fov_y, seen.near, seen.far), lens);
    }

    /// A camera under a moving, turning object follows it through the
    /// hierarchy.
    #[test]
    fn a_camera_on_a_descendant_follows_its_parent() {
        let mut store = engine_backend::scene::new_scene();
        let pawn = placed(&mut store, "Pawn", [10.0, 0.0, 0.0]);
        let head = placed(&mut store, "Head", [0.0, 1.7, 0.0]);
        store.world.reparent(head, Some(pawn)).unwrap();
        give_camera(&mut store, head, CameraComponent::default());

        let eye = select_world_camera(&store, Some(pawn)).unwrap();
        assert_eq!(eye.position, glam::DVec3::new(10.0, 1.7, 0.0));
        assert!(eye.forward.abs_diff_eq(glam::Vec3::NEG_Z, 1e-6));

        // Move and turn the pawn 90 degrees to its left (yaw +90 faces -X).
        store.world.insert(
            pawn,
            Transform::new(TransformValue {
                position: [0.0, 0.0, 20.0],
                rotation: [0.0, 90.0, 0.0],
                scale: [1.0; 3],
            }),
        );
        let eye = select_world_camera(&store, Some(pawn)).unwrap();
        assert_eq!(eye.position, glam::DVec3::new(0.0, 1.7, 20.0));
        assert!(
            eye.forward.abs_diff_eq(glam::Vec3::NEG_X, 1e-5),
            "{:?}",
            eye.forward
        );
    }

    /// The eye of a character on a planet's side is above its head as it
    /// stands, also on an object beneath it, and level is level there.
    #[test]
    fn a_pawns_camera_stands_as_the_pawn_does() {
        let mut store = engine_backend::scene::new_scene();
        let pawn = placed(&mut store, "Pawn", [1.0e6, 0.0, 0.0]);
        let head = placed(&mut store, "Head", [0.0; 3]);
        store.world.reparent(head, Some(pawn)).unwrap();
        let camera = CameraComponent {
            use_pawn_control_rotation: true,
            eye_offset: [0.0, 1.7, 0.0],
            ..Default::default()
        };
        give_camera(&mut store, head, camera);
        let stance = glam::Quat::from_rotation_z(-std::f32::consts::FRAC_PI_2);
        store.world.insert(pawn, Stance(stance));
        let eye = select_world_camera(&store, Some(pawn)).unwrap();
        assert!((eye.position - glam::DVec3::new(1.0e6 + 1.7, 0.0, 0.0)).length() < 1e-6);
        assert!(eye.up.abs_diff_eq(glam::Vec3::X, 1e-6));
        assert!(eye.forward.abs_diff_eq(glam::Vec3::NEG_Z, 1e-6));
    }

    /// The view the frame shows ahead of a tick is the view the tick writes: a pawn
    /// camera turned by the pending look equals the camera after the tick moved the
    /// control yaw and pitch (the properties the character writes) by the same look,
    /// and the pitch holds the same limits either way.
    #[test]
    fn a_turned_pawn_camera_looks_where_the_next_tick_will_write() {
        let mut store = engine_backend::scene::new_scene();
        let pawn = placed(&mut store, "Pawn", [3.0, 0.0, -2.0]);
        let instance = attachments::spawn_instance(
            &mut store.world,
            pawn,
            NewInstance::new(CAMERA_CLASS_NAME),
        )
        .unwrap();
        store.world.insert(
            instance,
            CameraComponent {
                use_pawn_control_rotation: true,
                control_yaw_deg: 30.0,
                pitch_deg: 10.0,
                eye_offset: [0.0, 0.7, 0.0],
                arm_length: 2.0,
                ..Default::default()
            },
        );
        for (yaw, pitch) in [(-12.5, 7.0), (400.0, 90.0), (-30.0, -200.0), (0.0, 0.0)] {
            let turn = ViewTurn {
                yaw_degrees: yaw,
                pitch_degrees: pitch,
                pitch_min: -80.0,
                pitch_max: 80.0,
            };
            let late = camera_for_frame_turned(None, &store, Some(pawn), Some(&turn)).unwrap();

            // What the tick writes to the camera: the control yaw and pitch.
            let mut ticked = store
                .world
                .get::<CameraComponent>(instance)
                .unwrap()
                .clone();
            ticked.control_yaw_deg += yaw;
            ticked.pitch_deg = turn.pitched(ticked.pitch_deg);
            store.world.insert(instance, ticked);
            let written = camera_for_frame(None, &store, Some(pawn)).unwrap();
            assert!(
                late.forward.abs_diff_eq(written.forward, 1e-4),
                "{yaw} {pitch}: {:?} vs {:?}",
                late.forward,
                written.forward
            );
            assert!(late.up.abs_diff_eq(written.up, 1e-4));
            assert!(
                (late.position - written.position).length() < 1e-4,
                "the arm follows the view"
            );

            // The next look turns the view the tick wrote.
            store.world.insert(
                instance,
                CameraComponent {
                    use_pawn_control_rotation: true,
                    control_yaw_deg: 30.0,
                    pitch_deg: 10.0,
                    eye_offset: [0.0, 0.7, 0.0],
                    arm_length: 2.0,
                    ..Default::default()
                },
            );
        }
    }

    /// A camera that does not follow the control rotation is not turned.
    #[test]
    fn a_camera_that_ignores_the_control_rotation_is_not_turned() {
        let mut store = engine_backend::scene::new_scene();
        let pawn = placed(&mut store, "Pawn", [0.0; 3]);
        give_camera(&mut store, pawn, CameraComponent::default());
        let turn = ViewTurn {
            yaw_degrees: 45.0,
            pitch_degrees: 20.0,
            pitch_min: -80.0,
            pitch_max: 80.0,
        };
        let plain = camera_for_frame(None, &store, Some(pawn)).unwrap();
        let turned = camera_for_frame_turned(None, &store, Some(pawn), Some(&turn)).unwrap();
        assert!(plain.forward.abs_diff_eq(turned.forward, 1e-6));
    }

    /// A hidden camera still drives the view (visibility culls its *body*
    /// from rendering, not its viewpoint) -- matching editor behavior where
    /// hiding the camera object doesn't blank the viewport.
    #[test]
    fn a_hidden_camera_still_drives_the_view() {
        let mut store = engine_backend::scene::new_scene();
        let cam = store
            .world
            .spawn_object(engine_backend::scene::SpawnObject::new("Cam"))
            .unwrap();
        store.world.insert(cam, ObjectType::Camera);
        store.world.insert(
            cam,
            Visibility {
                visible: false,
                locked: false,
            },
        );
        assert!(select_world_camera(&store, None).is_some());
    }

    use crate::view_target::{BlendCurve, ViewBlend, ViewTargets, LOCAL_PLAYER};

    /// A linear second to `target`.
    fn blend_to(store: &pulsar_scenedb::SceneDb, views: &ViewTargets, target: Option<Entity>) {
        let blend = ViewBlend::over(1.0).with_curve(BlendCurve::Linear);
        assert!(views.follow(&store.world, LOCAL_PLAYER, target, blend));
    }

    fn eye(store: &pulsar_scenedb::SceneDb, views: &ViewTargets) -> f64 {
        let camera = select_world_camera(store, views.local_view()).expect("a camera");
        camera.position.x
    }

    fn camera_at(store: &mut pulsar_scenedb::SceneDb, name: &str, x: f64, fov: f32) -> Entity {
        let entity = placed(store, name, [x, 0.0, 0.0]);
        let camera = CameraComponent {
            fov_y_deg: fov,
            ..Default::default()
        };
        give_camera(store, entity, camera);
        entity
    }

    fn move_to(store: &mut pulsar_scenedb::SceneDb, entity: Entity, x: f64) {
        let value = TransformValue {
            position: [x, 0.0, 0.0],
            rotation: [0.0; 3],
            scale: [1.0; 3],
        };
        store.world.insert(entity, Transform::new(value));
    }

    #[test]
    fn a_blend_moves_the_view_between_two_live_cameras_and_arrives() {
        let mut store = engine_backend::scene::new_scene();
        let a = camera_at(&mut store, "A", 0.0, 40.0);
        let b = camera_at(&mut store, "B", 10.0, 80.0);
        let views = ViewTargets::new();
        views.set(LOCAL_PLAYER, a);
        blend_to(&store, &views, Some(b));
        assert_eq!(views.local(), Some(b), "the target is the new one at once");
        assert_eq!(eye(&store, &views), 0.0, "from where the view is");

        views.advance(&store.world, 0.5);
        let half = select_world_camera(&store, views.local_view()).unwrap();
        assert_eq!(half.position.x, 5.0);
        assert!((half.fov_y - 60f32.to_radians()).abs() < 1e-6);
        assert_eq!(half.blend.iter().count(), 2, "no cut to the renderer");

        // Both cameras move on meanwhile.
        move_to(&mut store, a, 100.0);
        move_to(&mut store, b, 200.0);
        assert_eq!(eye(&store, &views), 150.0);

        // Asked again every tick, it still arrives.
        blend_to(&store, &views, Some(b));
        views.advance(&store.world, 0.5);
        assert!(!views.local_view().is_blending());
        let there = select_world_camera(&store, views.local_view()).unwrap();
        assert_eq!(there.position.x, 200.0);
        assert!(there.blend.is_empty());
    }

    #[test]
    fn a_blend_during_another_starts_where_the_view_is() {
        let mut store = engine_backend::scene::new_scene();
        let a = camera_at(&mut store, "A", 0.0, 40.0);
        let b = camera_at(&mut store, "B", 10.0, 40.0);
        let c = camera_at(&mut store, "C", 100.0, 40.0);
        let views = ViewTargets::new();
        views.set(LOCAL_PLAYER, a);
        blend_to(&store, &views, Some(b));
        views.advance(&store.world, 0.5);
        blend_to(&store, &views, Some(c));
        assert_eq!(eye(&store, &views), 5.0, "no jump");
        views.advance(&store.world, 0.25);
        // Three quarters of the way to B, and from there a quarter to C.
        assert_eq!(eye(&store, &views), 7.5 + 0.25 * 92.5);
        views.advance(&store.world, 0.25);
        assert_eq!(eye(&store, &views), 55.0, "B is reached, C is not");
        views.advance(&store.world, 0.5);
        assert_eq!(eye(&store, &views), 100.0);

        // Turning back and forth never jumps, however often.
        for n in 0..40 {
            let before = eye(&store, &views);
            blend_to(&store, &views, Some([a, b, c][n % 3]));
            let after = eye(&store, &views);
            assert!((after - before).abs() < 1e-3, "{n}: {before} to {after}");
            views.advance(&store.world, 0.05);
        }
        views.advance(&store.world, 1.0);
        assert_eq!(eye(&store, &views), 0.0, "and arrives");
    }

    #[test]
    fn a_camera_destroyed_while_the_view_leaves_it_stays_where_it_was() {
        let mut store = engine_backend::scene::new_scene();
        let a = camera_at(&mut store, "A", 0.0, 40.0);
        let b = camera_at(&mut store, "B", 10.0, 40.0);
        let views = ViewTargets::new();
        views.set(LOCAL_PLAYER, a);
        blend_to(&store, &views, Some(b));
        move_to(&mut store, a, 4.0);
        views.advance(&store.world, 0.5);
        store.world.despawn_tree(a);
        assert_eq!(eye(&store, &views), 7.0);

        // Destroyed first, then left, in one tick.
        views.advance(&store.world, 0.5);
        let c = camera_at(&mut store, "C", 20.0, 40.0);
        store.world.despawn_tree(b);
        blend_to(&store, &views, Some(c));
        assert_eq!(eye(&store, &views), 10.0);
        let refused = views.follow(&store.world, LOCAL_PLAYER, Some(b), ViewBlend::CUT);
        assert!(!refused, "a dead target");
        assert_eq!(views.local(), Some(c));
    }

    #[test]
    fn a_blend_to_no_target_goes_to_the_worlds_own_camera_and_a_cut_ends_it() {
        let mut store = engine_backend::scene::new_scene();
        let a = camera_at(&mut store, "A", 0.0, 40.0);
        let level = placed(&mut store, "Level", [10.0, 0.0, 0.0]);
        give_camera(&mut store, level, priority(5));
        let views = ViewTargets::new();
        views.set(LOCAL_PLAYER, a);
        blend_to(&store, &views, None);
        views.advance(&store.world, 0.5);
        assert_eq!(views.local(), None);
        assert_eq!(eye(&store, &views), 5.0);
        assert!(views.follow(&store.world, LOCAL_PLAYER, None, ViewBlend::CUT));
        assert_eq!(eye(&store, &views), 10.0);
        // Nothing left: the host's free camera, with nothing to blend to.
        views.set(LOCAL_PLAYER, a);
        store.world.despawn_tree(level);
        views.advance(&store.world, 0.0);
        store.world.despawn_tree(a);
        blend_to(&store, &views, None);
        assert!(select_world_camera(&store, views.local_view()).is_none());
    }
}
