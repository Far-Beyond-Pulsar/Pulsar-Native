//! Tests for gizmo hit-testing, dragging and picking.
use super::math::projected_ring_angle;
use super::*;
use crate::scene::pick::{PickRegistration, PickShape, RayTest};
use crate::scene::{SpawnObject, StableId, Visibility};
use crate::subsystems::render::helio_renderer::gizmo_geometry::rotation_grid;
use glam::Quat;

mod openings;

fn setup(mode: GizmoType) -> (World, SceneInteraction, Entity) {
    let mut world = World::new();
    spawn_cube(&mut world, "selected", -10.0);
    let entity = world.query::<&StableId>().next().unwrap().0;
    world.select(Some(entity));
    let mut interaction = SceneInteraction::default();
    interaction.set_mode(mode);
    interaction.set_view(
        DVec3::ZERO,
        -Vec3::Z,
        glam::camera::rh::proj::directx::perspective(
            std::f32::consts::FRAC_PI_4,
            1.0,
            0.1,
            10000.0,
        ),
        Vec2::splat(900.0),
        10_000.0,
    );
    (world, interaction, entity)
}

#[test]
fn distant_planet_origin_has_no_gizmo_beyond_camera_far_plane() {
    let (mut world, interaction, entity) = setup(GizmoType::Translate);
    let mut planet = world.get::<Transform>(entity).unwrap().load();
    planet.position = [0.0, 0.0, -1_000_000.0];
    world.insert(entity, Transform::new(planet));
    assert_eq!(world.selected_entity(), Some(entity));
    assert!(interaction.selected(&world).is_some());
    assert!(interaction
        .view
        .length(DVec3::from_array(planet.position).as_vec3())
        .is_none());
}

#[test]
fn the_handles_keep_their_size_on_screen_at_any_field_of_view() {
    let (_, mut interaction, _) = setup(GizmoType::Translate);
    let pivot = Vec3::new(0.0, 0.0, -10.0);
    // 45 degrees (the setup), an 85 mm lens's 13.6 and a 17.5 mm lens's 60, tilted.
    for fov in [45.0f32, 13.6, 60.0] {
        let rotation = Mat4::from_rotation_x(0.3) * Mat4::from_rotation_y(0.5);
        interaction.set_view(
            DVec3::ZERO,
            rotation.inverse().transform_vector3(-Vec3::Z),
            glam::camera::rh::proj::directx::perspective(fov.to_radians(), 1.0, 0.1, 10000.0)
                * rotation,
            Vec2::splat(900.0),
            10_000.0,
        );
        let at = rotation.inverse().transform_point3(pivot);
        let length = interaction.view.length(at).unwrap();
        let up = rotation.inverse().transform_vector3(Vec3::Y);
        let centre = interaction.view.project(at).unwrap();
        let tip = interaction.view.project(at + up * length).unwrap();
        let pixels = (tip - centre).length();
        assert!(
            (pixels - HANDLE_PIXELS).abs() < 1.0,
            "{fov} deg: {pixels} px"
        );
    }
}

#[test]
fn press_captures_without_hover_and_drag_continues_off_handle() {
    let (world, mut interaction, entity) = setup(GizmoType::Translate);
    let pivot = Vec3::new(0.0, 0.0, -10.0);
    let length = interaction.view.length(pivot).unwrap();
    let start = pivot + Vec3::X * length * 0.7;
    assert!(interaction.try_start_drag(&world, DVec3::ZERO, start.normalize()));
    assert_eq!(interaction.drag.unwrap().handle, Handle::Axis(0));
    let away = pivot + Vec3::new(length * 4.0, length * 2.0, 0.0);
    interaction.update_hover(&world, DVec3::ZERO, away.normalize());
    assert_eq!(interaction.hovered, Some(Handle::Axis(0)));
    interaction.update_drag(&world, DVec3::ZERO, away.normalize());
    // The cursor is 3.3 handle lengths along the axis from where the drag
    // started; the moved position lands on the location snap grid.
    let step = f32::from_bits(LOCATION_SNAP.load(Ordering::Relaxed));
    let expected = (3.3 * length / step).round() * step;
    let x = world.get::<Transform>(entity).unwrap().load().position[0];
    assert!(
        (x - f64::from(expected)).abs() < 1e-3 && x > 0.0,
        "dragged off the handle to x = {x}, expected {expected}"
    );
    interaction.cancel_drag();
    let final_transform = world.get::<Transform>(entity).unwrap().load();
    interaction.update_drag(&world, DVec3::ZERO, start.normalize());
    assert_eq!(
        world.get::<Transform>(entity).unwrap().load(),
        final_transform
    );
}

#[test]
fn dragging_a_folder_moves_what_is_inside_it_without_rewriting_it() {
    let (mut world, mut interaction, folder) = setup(GizmoType::Translate);
    spawn_cube(&mut world, "inside", -10.0);
    let inside = world.entity_for("inside").unwrap();
    // Put in the folder where it stands: its local transform becomes zero.
    crate::scene::hierarchy_transform::reparent_keeping_world(&mut world, inside, Some(folder))
        .unwrap();
    spawn_cube(&mut world, "outside", -10.0);
    let outside = world.entity_for("outside").unwrap();
    assert_eq!(
        world.get::<Transform>(inside).unwrap().load().position,
        [0.0; 3]
    );

    let pivot = Vec3::new(0.0, 0.0, -10.0);
    let length = interaction.view.length(pivot).unwrap();
    let start = pivot + Vec3::X * length * 0.7;
    assert!(interaction.try_start_drag(&world, DVec3::ZERO, start.normalize()));
    let away = pivot + Vec3::new(length * 4.0, length * 2.0, 0.0);
    interaction.update_drag(&world, DVec3::ZERO, away.normalize());

    let moved = world.get::<Transform>(folder).unwrap().load().position[0];
    assert!(moved > 0.0, "the folder did not move");
    assert_eq!(
        world.get::<Transform>(inside).unwrap().load().position,
        [0.0; 3],
        "the contents are not rewritten"
    );
    let world_x = world_transform_of(&world, inside).unwrap().position[0];
    assert!(
        (world_x - moved).abs() < 1e-4,
        "contents follow: {world_x} vs {moved}"
    );
    assert_eq!(
        world.get::<Transform>(outside).unwrap().load().position[0],
        0.0
    );
}

#[test]
fn dragging_a_child_moves_it_in_the_world_and_stores_it_relative() {
    let (mut world, mut interaction, folder) = setup(GizmoType::Translate);
    // The folder stands 4 to the right of where the child will be dragged.
    world
        .get_mut::<Transform>(folder)
        .unwrap()
        .get_mut()
        .position = [4.0, 0.0, -10.0];
    spawn_cube(&mut world, "child", -10.0);
    let child = world.entity_for("child").unwrap();
    crate::scene::hierarchy_transform::reparent_keeping_world(&mut world, child, Some(folder))
        .unwrap();
    world.select(Some(child));
    let before = world_transform_of(&world, child).unwrap();
    assert!((before.position[0]).abs() < 1e-4, "{before:?}");

    let pivot = DVec3::from_array(before.position).as_vec3();
    let length = interaction.view.length(pivot).unwrap();
    let start = pivot + Vec3::X * length * 0.7;
    assert!(interaction.try_start_drag(&world, DVec3::ZERO, start.normalize()));
    let away = pivot + Vec3::new(length * 4.0, length * 2.0, 0.0);
    interaction.update_drag(&world, DVec3::ZERO, away.normalize());

    let after = world_transform_of(&world, child).unwrap();
    let local = world.get::<Transform>(child).unwrap().load().position[0];
    assert!(
        after.position[0] > 0.0,
        "the child moved right in the world"
    );
    assert!(
        (local - (after.position[0] - 4.0)).abs() < 1e-3,
        "stored relative to the folder at x = 4: local {local}, world {}",
        after.position[0]
    );
    // Undo restores the child's own (relative) transform.
    let moved = interaction.finish_drag().unwrap();
    let [(entity, restore)] = moved.as_slice() else {
        panic!("one object moved: {moved:?}");
    };
    assert_eq!(*entity, child);
    assert!((restore.position[0] - -4.0).abs() < 1e-4, "{restore:?}");
}

#[test]
fn ring_is_pickable_between_axes() {
    let (world, interaction, entity) = setup(GizmoType::Rotate);
    let t = world.get::<Transform>(entity).unwrap().load();
    let pivot = DVec3::from_array(t.position).as_vec3();
    let length = interaction.view.length(pivot).unwrap();
    let point = pivot + Vec3::new(0.6, 0.6, 0.0) * length;
    assert_eq!(
        interaction.hit(t, interaction.view.project(point).unwrap()),
        Some(Handle::Axis(2))
    );
}

#[test]
fn handle_size_is_constant_with_distance() {
    let (_, interaction, _) = setup(GizmoType::Translate);
    for depth in [1.0, 10.0, 1000.0] {
        let pivot = Vec3::new(0.0, 0.0, -depth);
        let end = pivot + Vec3::X * interaction.view.length(pivot).unwrap();
        let size = interaction
            .view
            .project(end)
            .unwrap()
            .distance(interaction.view.project(pivot).unwrap());
        assert!((size - HANDLE_PIXELS).abs() < 0.01);
    }
}

#[test]
fn hover_margin_is_in_pixels_and_empty_space_does_not_capture() {
    let (_, interaction, _) = setup(GizmoType::Translate);
    for depth in [2.0, 40.0, 1000.0] {
        let t = TransformValue {
            position: [0.0, 0.0, -depth],
            ..Default::default()
        };
        let pivot = DVec3::from_array(t.position).as_vec3();
        let length = interaction.view.length(pivot).unwrap();
        let shaft = interaction
            .view
            .project(pivot + Vec3::X * length * 0.65)
            .unwrap();
        assert_eq!(
            interaction.hit(t, shaft + Vec2::Y * 6.0),
            Some(Handle::Axis(0))
        );
        assert_eq!(interaction.hit(t, shaft + Vec2::Y * 25.0), None);
    }
}

#[test]
fn plane_and_center_handles_capture_and_locked_objects_do_not() {
    let (mut world, mut interaction, entity) = setup(GizmoType::Translate);
    let t = world.get::<Transform>(entity).unwrap().load();
    let pivot = DVec3::from_array(t.position).as_vec3();
    let length = interaction.view.length(pivot).unwrap();
    let plane = pivot + Vec3::new(0.33, 0.33, 0.0) * length;
    assert!(interaction.try_start_drag(&world, DVec3::ZERO, plane.normalize()));
    assert_eq!(interaction.drag.unwrap().handle, Handle::Plane(2));
    interaction.cancel_drag();
    assert!(interaction.try_start_drag(&world, DVec3::ZERO, pivot.normalize()));
    assert_eq!(interaction.drag.unwrap().handle, Handle::Center);
    interaction.cancel_drag();
    world.get_mut::<Visibility>(entity).unwrap().locked = true;
    assert!(!interaction.try_start_drag(&world, DVec3::ZERO, plane.normalize()));
}

#[test]
fn rotation_follows_ring_plane_and_preserves_other_fields() {
    let (world, mut interaction, entity) = setup(GizmoType::Rotate);
    let pivot = Vec3::new(0.0, 0.0, -10.0);
    let length = interaction.view.length(pivot).unwrap();
    let start = pivot + Vec3::new(0.6, 0.6, 0.0) * length;
    assert!(interaction.try_start_drag(&world, DVec3::ZERO, start.normalize()));
    let end = pivot + Vec3::new(-0.6, 0.6, 0.0) * length;
    interaction.update_drag(&world, DVec3::ZERO, end.normalize());
    let t = world.get::<Transform>(entity).unwrap().load();
    assert!((t.rotation[2] - 90.0).abs() < 0.01);
    assert_eq!(t.position, pivot.as_dvec3().to_array());
    assert_eq!(t.scale, [1.0; 3]);
}

#[test]
fn rotation_turns_an_object_about_its_pivot_and_holds_the_pivot_still() {
    let (mut world, mut interaction, entity) = setup(GizmoType::Rotate);
    assert!(crate::scene::pivots::set_pivot_offset(
        &mut world,
        entity,
        [1.0, 0.0, 0.0]
    ));
    // The handles sit on the pivot, one unit along the object's X.
    let pivot = Vec3::new(1.0, 0.0, -10.0);
    let length = interaction.view.length(pivot).unwrap();
    // The ring shows only the quadrant facing the camera (here the -X one).
    let start = pivot + Vec3::new(-0.6, 0.6, 0.0) * length;
    assert!(interaction.try_start_drag(&world, DVec3::ZERO, start.normalize()));
    let end = pivot + Vec3::new(-0.6, -0.6, 0.0) * length;
    interaction.update_drag(&world, DVec3::ZERO, end.normalize());
    let t = world.get::<Transform>(entity).unwrap().load();
    assert!((t.rotation[2] - 90.0).abs() < 0.01);
    let at = crate::scene::pivots::pivot_point(&t, [1.0, 0.0, 0.0]);
    for (axis, expected) in [1.0, 0.0, -10.0].into_iter().enumerate() {
        assert!((at[axis] - expected).abs() < 1e-4, "pivot moved: {at:?}");
    }
    assert!(
        (t.position[1] + 1.0).abs() < 1e-4,
        "the object swung round it"
    );
}

#[test]
fn projected_rotation_tracks_oblique_rings_through_multiple_turns() {
    let (_, interaction, _) = setup(GizmoType::Rotate);
    let pivot = Vec3::new(0.0, 0.0, -10.0);
    let length = interaction.view.length(pivot).unwrap();
    for tilt in [0.0_f32, 0.7, 1.3] {
        let basis = Mat3::from_rotation_x(tilt);
        let mut previous = 0.4;
        for frame in 1..=1440 {
            let expected = 0.4 + frame as f32 * std::f32::consts::TAU / 720.0;
            let position = pivot
                + length * 0.85 * (basis.col(0) * expected.cos() + basis.col(1) * expected.sin());
            let cursor = interaction.view.project(position).unwrap();
            let angle =
                projected_ring_angle(interaction.view, pivot, basis, 2, length, cursor, previous)
                    .unwrap();
            assert!(
                (angle - expected).abs() < 0.001,
                "tilt={tilt} frame={frame} angle={angle} expected={expected}"
            );
            assert!((angle - previous).abs() < 0.02);
            previous = angle;
        }
    }
}

#[test]
fn hidden_rotation_quadrants_do_not_capture() {
    let (world, interaction, entity) = setup(GizmoType::Rotate);
    let t = world.get::<Transform>(entity).unwrap().load();
    let pivot = DVec3::from_array(t.position).as_vec3();
    let length = interaction.view.length(pivot).unwrap();
    let hidden = interaction
        .view
        .project(pivot - Vec3::new(0.6, 0.6, 0.0) * length)
        .unwrap();
    assert_eq!(interaction.hit(t, hidden), None);
}

#[test]
fn arcs_and_grids_share_camera_facing_quadrants() {
    let (_, mut interaction, _) = setup(GizmoType::Rotate);
    for x in [-1.0, 1.0] {
        for y in [-1.0, 1.0] {
            for z in [-1.0, 1.0] {
                let signs = Vec3::new(x, y, z);
                interaction.view.position = signs * 10.0;
                assert_eq!(
                    interaction.quadrant_signs(Vec3::ZERO, Mat3::IDENTITY),
                    signs
                );
                interaction.view.position *= Vec3::new(0.2, 3.0, 0.7);
                assert_eq!(
                    interaction.quadrant_signs(Vec3::ZERO, Mat3::IDENTITY),
                    signs
                );
                for shape in shapes(GizmoType::Rotate) {
                    let visible = shape
                        .triangles
                        .iter()
                        .filter(|tri| {
                            interaction.triangle_visible(
                                shape.handle,
                                tri,
                                Vec3::ZERO,
                                Mat3::IDENTITY,
                            )
                        })
                        .count();
                    assert_eq!(visible * 4, shape.triangles.len());
                    let Handle::Axis(axis) = shape.handle else {
                        unreachable!()
                    };
                    let grid = rotation_grid(axis, signs);
                    assert_eq!(grid.len(), 18);
                    assert_eq!(grid[0][0], Vec3::ZERO);
                    for [a, b] in grid {
                        assert!(a.length() <= 0.81001);
                        assert!((b.length() - 0.81).abs() < 0.00001);
                        assert_eq!(a[axis], 0.0);
                        assert_eq!(b[axis], 0.0);
                        assert!((a * signs).min_element() >= 0.0);
                        assert!((b * signs).min_element() >= 0.0);
                    }
                }
            }
        }
    }
}

#[test]
fn rotation_remains_stable_far_outside_ring() {
    let (_, interaction, _) = setup(GizmoType::Rotate);
    let pivot = Vec3::new(0.0, 0.0, -10.0);
    let length = interaction.view.length(pivot).unwrap();
    let center = interaction.view.project(pivot).unwrap();
    let mut previous = 0.4;
    for frame in 1..=360 {
        let expected = 0.4 + frame as f32 * 0.01;
        let on_ring = interaction
            .view
            .project(pivot + length * 0.85 * Vec3::new(expected.cos(), expected.sin(), 0.0))
            .unwrap();
        let cursor = center + (on_ring - center) * 5.0;
        let angle = projected_ring_angle(
            interaction.view,
            pivot,
            Mat3::IDENTITY,
            2,
            length,
            cursor,
            previous,
        )
        .unwrap();
        assert!((angle - expected).abs() < 0.002);
        previous = angle;
    }
}

#[test]
fn a_drag_writes_beside_a_frame_holding_the_read_lock() {
    let (world, mut interaction, entity) = setup(GizmoType::Translate);
    let mut cursor = world.open_change_cursor_coalesced::<Transform>();
    let scene = parking_lot::RwLock::new(world);

    let pivot = Vec3::new(0.0, 0.0, -10.0);
    let length = interaction.view.length(pivot).unwrap();
    let start = pivot + Vec3::X * length * 0.7;
    let away = pivot + Vec3::new(length * 4.0, 0.0, 0.0);
    // The frame: holds the scene for reading across the whole drag.
    let frame = scene.read();
    std::thread::scope(|threads| {
        threads.spawn(|| {
            let ui = scene
                .try_read_for(std::time::Duration::from_secs(10))
                .expect("a drag needs only the read lock");
            assert!(interaction.try_start_drag(&ui, DVec3::ZERO, start.normalize()));
            interaction.update_drag(&ui, DVec3::ZERO, away.normalize());
        });
    });
    assert!(
        frame.get::<Transform>(entity).unwrap().load().position[0] > 0.0,
        "the frame sees the drag"
    );
    let mut changes = Vec::new();
    let _ = frame.read_changes(&mut cursor, &mut changes);
    assert_eq!(
        changes.len(),
        1,
        "a watcher sees the shared write: {changes:?}"
    );
    assert_eq!(changes[0].entity, entity);
}

/// A test kind's content: a unit box on objects carrying it — a box with no
/// ray test, picked by the box (what light2d registers, and what the old
/// registration's kinds did).
struct TestBox;

inventory::submit! {
    PickRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "test.box",
        shape: |world, object| {
            world.get::<TestBox>(object).map(|_| PickShape::Box {
                min: Vec3::splat(-0.5),
                max: Vec3::splat(0.5),
            })
        },
        hit: None,
        triangles: None,
        sub_objects: None,
    }
}

fn spawn_cube(world: &mut World, id: &str, z: f64) {
    let object = world
        .spawn_object(
            SpawnObject::new(id)
                .with_id(id)
                .with_transform(TransformValue {
                    position: [0.0, 0.0, z],
                    ..Default::default()
                }),
        )
        .unwrap();
    world.insert(object, TestBox);
}

#[test]
fn a_cursorless_move_moves_the_selection_whatever_tool_is_chosen() {
    let (world, mut interaction, entity) = setup(GizmoType::None);
    let before = world.get::<Transform>(entity).unwrap().load();
    let (primary, pivot) = interaction.movable_selection(&world).unwrap();
    assert_eq!((primary, pivot), (entity, DVec3::new(0.0, 0.0, -10.0)));
    assert!(interaction.begin_nudge(&world));
    // Many small steps add up, though each is less than the snap step.
    let step = f64::from(f32::from_bits(LOCATION_SNAP.load(Ordering::Relaxed)));
    for _ in 0..40 {
        interaction.nudge_by(&world, DVec3::X * step * 0.1);
    }
    let now = world.get::<Transform>(entity).unwrap().load();
    assert!((now.position[0] - 4.0 * step).abs() < 1e-6, "{now:?}");
    assert_eq!(now.position[1], 0.0);
    // The whole move is reported once, from where it began.
    assert_eq!(interaction.finish_nudge(), Some(vec![(entity, before)]));
    assert_eq!(interaction.finish_nudge(), None);
}

#[test]
fn a_cancelled_cursorless_move_puts_everything_back() {
    let (mut world, mut interaction, first) = setup(GizmoType::Translate);
    spawn_cube(&mut world, "second", -4.0);
    let second = world.entity_for("second").unwrap();
    world.select_all(&[first, second]);
    let at = |world: &World, entity| world.get::<Transform>(entity).unwrap().load().position;
    let before = [at(&world, first), at(&world, second)];
    assert!(interaction.begin_nudge(&world));
    assert!(interaction.nudge_by(&world, DVec3::new(0.0, 0.0, -30.0)));
    assert!(at(&world, first) != before[0] && at(&world, second) != before[1]);
    assert!(interaction.cancel_nudge(&world));
    assert_eq!([at(&world, first), at(&world, second)], before);
    assert!(!interaction.is_nudging());
}

#[test]
fn a_cursorless_move_ends_with_the_selection_and_skips_locked_objects() {
    let (mut world, mut interaction, entity) = setup(GizmoType::None);
    assert!(interaction.begin_nudge(&world));
    assert!(interaction.nudge_matches_selection(&world));
    world.select(None);
    assert!(!interaction.nudge_matches_selection(&world));
    interaction.finish_nudge();

    world.select(Some(entity));
    world.get_mut::<Visibility>(entity).unwrap().locked = true;
    assert_eq!(interaction.movable_selection(&world), None);
    assert!(!interaction.begin_nudge(&world));
}

#[test]
fn nearest_visible_mesh_is_picked_from_world() {
    let mut world = World::new();
    spawn_cube(&mut world, "far", -10.0);
    spawn_cube(&mut world, "near", -3.0);

    let interaction = SceneInteraction::default();
    assert_eq!(
        interaction.pick(&world, DVec3::ZERO, -Vec3::Z),
        Some("near".into())
    );
}

#[test]
fn hidden_mesh_is_not_pickable() {
    let mut world = World::new();
    let hidden = world
        .spawn_object(
            SpawnObject::new("Hidden")
                .with_id("hidden")
                .with_visibility(Visibility {
                    visible: false,
                    locked: false,
                }),
        )
        .unwrap();
    world.insert(hidden, TestBox);
    assert_eq!(
        SceneInteraction::default().pick(&world, DVec3::ZERO, -Vec3::Z),
        None
    );
}

/// Two cubes 2 m either side of the view's centre line, 10 m away.
fn two_cubes(mode: GizmoType) -> (World, SceneInteraction, Entity, Entity) {
    let (mut world, interaction, _) = setup(mode);
    world.despawn_tree(world.selected_entity().unwrap());
    spawn_cube(&mut world, "left", -10.0);
    spawn_cube(&mut world, "right", -10.0);
    let left = world.entity_for("left").unwrap();
    let right = world.entity_for("right").unwrap();
    for (entity, x) in [(left, -2.0), (right, 2.0)] {
        let mut t = world.get::<Transform>(entity).unwrap().load();
        t.position[0] = x;
        world.insert(entity, Transform::new(t));
    }
    (world, interaction, left, right)
}

#[test]
fn box_pick_takes_only_objects_wholly_inside() {
    let (world, interaction, left, right) = two_cubes(GizmoType::Translate);
    // The left half of the view holds the left cube.
    let picked = interaction.box_pick(&world, Vec2::new(0.0, 0.0), Vec2::new(0.5, 1.0));
    assert_eq!(picked, vec![left]);
    // Corners in either order; the whole view holds both.
    let picked = interaction.box_pick(&world, Vec2::ONE, Vec2::ZERO);
    assert_eq!(picked.len(), 2);
    assert!(picked.contains(&left) && picked.contains(&right));
    // A box through the middle of the left cube does not hold all of it.
    let center = interaction
        .view
        .project(Vec3::new(-2.0, 0.0, -10.0))
        .unwrap()
        / interaction.view.size;
    let picked = interaction.box_pick(&world, Vec2::ZERO, Vec2::new(center.x, 1.0));
    assert!(picked.is_empty(), "{picked:?}");
}

#[test]
fn group_gizmo_sits_at_the_average_and_moves_every_object() {
    let (mut world, mut interaction, left, right) = two_cubes(GizmoType::Translate);
    world.select_all(&[left, right]);
    assert_eq!(
        world.selected_entity(),
        Some(right),
        "the last picked is primary"
    );
    let (_, pivot, _) = interaction.selected(&world).unwrap();
    assert_eq!(pivot.position, [0.0, 0.0, -10.0]);
    assert_eq!(pivot.rotation, [0.0; 3], "world axes for a group");

    let at = Vec3::new(0.0, 0.0, -10.0);
    let length = interaction.view.length(at).unwrap();
    let start = at + Vec3::X * length * 0.7;
    assert!(interaction.try_start_drag(&world, DVec3::ZERO, start.normalize()));
    let away = at + Vec3::new(length * 4.0, 0.0, 0.0);
    interaction.update_drag(&world, DVec3::ZERO, away.normalize());
    let step = f32::from_bits(LOCATION_SNAP.load(Ordering::Relaxed));
    let travel = f64::from((3.3 * length / step).round() * step);
    let x = |e| world.get::<Transform>(e).unwrap().load().position[0];
    assert!(
        (x(left) - (-2.0 + travel)).abs() < 1e-3,
        "left at {}",
        x(left)
    );
    assert!(
        (x(right) - (2.0 + travel)).abs() < 1e-3,
        "right at {}",
        x(right)
    );

    // One undo step holds both starting transforms.
    let moved = interaction.finish_drag().unwrap();
    assert_eq!(moved.len(), 2);
    assert!(moved.contains(&(
        left,
        TransformValue {
            position: [-2.0, 0.0, -10.0],
            ..Default::default()
        }
    )));
}

#[test]
fn a_selected_child_moves_with_its_selected_parent_only_once() {
    let (mut world, interaction, left, right) = two_cubes(GizmoType::Translate);
    world.reparent(right, Some(left)).unwrap();
    world.select_all(&[left, right]);
    let targets = interaction.gizmo_targets(&world).unwrap();
    assert_eq!(
        targets.objects.len(),
        1,
        "the child rides along with its parent"
    );
    assert_eq!(targets.objects[0].0, left);
}

// ── The pick contract per kind of registration (M0 of `docs/public/docs/engine-dev/geometry/instance-picking.md`) ──
// Each pins what picking does today, so the migration to one registration changes nothing.

/// A kind whose box is refined by a ray test: it misses the left half of its box.
struct TestRefined;

inventory::submit! {
    PickRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "test.refined",
        shape: |world, object| {
            world
                .get::<TestRefined>(object)
                .map(|_| PickShape::Custom { min: Vec3::splat(-0.5), max: Vec3::splat(0.5) })
        },
        hit: Some(|world, object, ray| {
            world.get::<TestRefined>(object)?;
            let (origin, direction) = (ray.origin, ray.direction);
            // The right half only (x >= 0), at the box's front face.
            let t = (0.5 - origin.z) / direction.z;
            let x = origin.x + direction.x * t;
            Some(RayTest::Done((t >= 0.0 && x >= 0.0).then_some(t)))
        }),
        triangles: None,
        sub_objects: None,
    }
}

/// A kind that only supplies triangles (the placement code): it is never picked.
struct TestTrianglesOnly;

inventory::submit! {
    PickRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "test.triangles_only",
        shape: |_, _| None,
        hit: None,
        triangles: Some(|world, _wanted, visit| {
            for (object, _) in world.query::<&TestTrianglesOnly>() {
                let at = |x: f32, z: f32| Vec3::new(x, 0.0, z);
                if !visit(object, [at(-1.0, -1.0), at(-1.0, 1.0), at(1.0, 1.0)]) {
                    return;
                }
            }
        }),
        sub_objects: None,
    }
}

/// A kind picked by a native sphere shape (no ray test of its own).
struct TestSphere;

inventory::submit! {
    PickRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "test.sphere",
        shape: |world, object| {
            world.get::<TestSphere>(object).map(|_| PickShape::Sphere { center: Vec3::ZERO, radius: 1.0 })
        },
        hit: None,
        triangles: None,
        sub_objects: None,
    }
}

/// A kind with an editor icon (a small quad), as lights and audio have.
struct TestIcon;

inventory::submit! {
    super::registrations::ViewIconRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "test.icon",
        icon: |world, object| world.get::<TestIcon>(object).map(|_| [0.1, 0.1]),
    }
}

fn spawn_marked<T: pulsar_scenedb::Component>(
    world: &mut World,
    id: &str,
    z: f64,
    marker: T,
) -> Entity {
    let object = world
        .spawn_object(
            SpawnObject::new(id)
                .with_id(id)
                .with_transform(TransformValue {
                    position: [0.0, 0.0, z],
                    ..Default::default()
                }),
        )
        .unwrap();
    world.insert(object, marker);
    object
}

#[test]
fn a_kind_with_a_box_and_a_ray_test_is_picked_by_the_ray_test() {
    let mut world = World::new();
    spawn_marked(&mut world, "refined", -3.0, TestRefined);
    let interaction = SceneInteraction::default();
    // The face is at z = -2.5 (the object is at -3): x >= 0 hits, x < 0 is inside the box and misses.
    assert_eq!(
        interaction.pick(&world, DVec3::ZERO, Vec3::new(0.2, 0.0, -3.0)),
        Some("refined".into())
    );
    assert_eq!(
        interaction.pick(&world, DVec3::ZERO, Vec3::new(-0.2, 0.0, -3.0)),
        None
    );
}

#[test]
fn a_kind_with_triangles_only_is_not_picked_but_its_triangles_are_visited() {
    let mut world = World::new();
    let floor = spawn_marked(&mut world, "floor", -3.0, TestTrianglesOnly);
    assert_eq!(
        SceneInteraction::default().pick(&world, DVec3::ZERO, -Vec3::Z),
        None
    );
    let mut seen = Vec::new();
    crate::scene::pick::content_triangles(&world, &|_| true, &mut |object, _| {
        seen.push(object);
        true
    });
    assert_eq!(seen, vec![floor]);
}

#[test]
fn an_icon_is_picked_by_its_quad() {
    let mut world = World::new();
    spawn_marked(&mut world, "icon", -3.0, TestIcon);
    let interaction = SceneInteraction::default();
    assert_eq!(
        interaction.pick(&world, DVec3::ZERO, Vec3::new(0.1, 0.0, -3.0)),
        Some("icon".into())
    );
    assert_eq!(
        interaction.pick(&world, DVec3::ZERO, Vec3::new(0.3, 0.0, -3.0)),
        None
    );
}

/// One object with both an icon and content: the icon is tested and the content is not
/// (a ray inside the box but outside the icon's quad misses). Recorded as today's behaviour;
/// icons stay a separate path (the user's decision), so this stays.
#[test]
fn an_object_with_an_icon_and_content_is_picked_by_its_icon_only() {
    let mut world = World::new();
    let both = spawn_marked(&mut world, "both", -3.0, TestIcon);
    world.insert(both, TestBox);
    let interaction = SceneInteraction::default();
    assert_eq!(
        interaction.pick(&world, DVec3::ZERO, Vec3::new(0.1, 0.0, -3.0)),
        Some("both".into())
    );
    assert_eq!(
        interaction.pick(&world, DVec3::ZERO, Vec3::new(0.4, 0.0, -3.0)),
        None,
        "inside the content's box, outside the icon: the content is not tested"
    );
}

#[test]
fn a_kind_with_a_sphere_shape_is_picked_by_the_sphere_not_its_box() {
    let mut world = World::new();
    spawn_marked(&mut world, "ball", -5.0, TestSphere);
    let interaction = SceneInteraction::default();
    assert_eq!(
        interaction.pick(&world, DVec3::ZERO, -Vec3::Z),
        Some("ball".into())
    );
    // The sphere's box corner (0.9, 0.9) is outside the unit sphere.
    assert_eq!(
        interaction.pick(&world, DVec3::ZERO, Vec3::new(0.9, 0.9, -5.0)),
        None
    );
}

// ── Sub-objects and their selection proxy (P2 and P4 of `docs/public/docs/engine-dev/geometry/instance-picking.md`) ──

/// A kind that holds three sub-objects ("things"), the first at (1, 2, 3) in its object's space.
struct TestThings;

static TEST_THINGS: crate::scene::pick::SubObjectFns = crate::scene::pick::SubObjectFns {
    noun: "things",
    pick_ray: |_, _, _, _, _, _| {},
    resolve: |_, _, handle| {
        (handle.0 < 3).then(|| crate::scene::pick::InstanceInfo {
            position: [1.0 + handle.0 as f64, 2.0, 3.0],
            rotation: [0.0, 90.0, 0.0],
            scale: [2.0; 3],
            bounds: (Vec3::splat(-1.0), Vec3::splat(1.0)),
            label: format!("thing #{}", handle.0),
        })
    },
    count: |_, _| 3,
    numbering: None,
    pick_volume: None,
    apply: None,
};

inventory::submit! {
    PickRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "test.things",
        shape: |world, object| {
            world
                .get::<TestThings>(object)
                .map(|_| PickShape::Box { min: Vec3::splat(-0.5), max: Vec3::splat(0.5) })
        },
        hit: None,
        triangles: None,
        sub_objects: Some(&TEST_THINGS),
    }
}

#[test]
fn a_proxy_stands_at_the_selected_sub_object_unlisted_and_unsaved_by_construction() {
    use crate::scene::{HandleSet, InstanceHandle, Transient};
    let mut world = World::new();
    let layer = spawn_marked(&mut world, "things", -10.0, TestThings);
    crate::scene::pick::select_sub_objects(
        &mut world,
        layer,
        HandleSet::single(InstanceHandle(1)),
        false,
    );
    let listed = world.query::<&StableId>().count();

    let proxy =
        crate::scene::pick::spawn_instance_proxy(&mut world, layer).expect("a selected sub-object");
    // The layer is at (0, 0, -10): the sub-object at (2, 2, 3) local is at (2, 2, -7).
    let at = world.get::<Transform>(proxy).unwrap().load();
    assert_eq!(at.position, [2.0, 2.0, -7.0]);
    assert!((at.rotation[1] - 90.0).abs() < 1e-3, "{at:?}");
    assert_eq!(at.scale, [2.0; 3]);
    assert!(world.get::<Transient>(proxy).is_some());
    assert!(
        world.get::<StableId>(proxy).is_none(),
        "the hierarchy and the save list objects by StableId"
    );
    assert_eq!(world.query::<&StableId>().count(), listed);

    // The editor's gizmo moves entities: it holds the proxy.
    world.select(Some(proxy));
    let mut interaction = SceneInteraction::default();
    interaction.set_mode(GizmoType::Translate);
    let (_, pivot, _) = interaction
        .selected(&world)
        .expect("the gizmo has the proxy");
    assert_eq!(pivot.position, [2.0, 2.0, -7.0]);

    assert_eq!(crate::scene::pick::despawn_instance_proxies(&mut world), 1);
    assert!(!world.is_alive(proxy));
}

#[test]
fn no_selected_sub_object_means_no_proxy_and_an_edit_without_a_kind_that_edits_is_refused() {
    use crate::scene::{HandleSet, InstanceHandle};
    let mut world = World::new();
    let layer = spawn_marked(&mut world, "things", -10.0, TestThings);
    assert!(crate::scene::pick::spawn_instance_proxy(&mut world, layer).is_none());
    let edit = crate::scene::pick::InstanceEdit::Delete {
        set: HandleSet::single(InstanceHandle(0)),
    };
    assert_eq!(
        crate::scene::pick::commit_instance_edit(&mut world, layer, &edit),
        Err(crate::scene::pick::EditError::Unsupported)
    );
    let summary = crate::scene::pick::sub_object_summary(&world, layer).expect("things");
    assert_eq!((summary.noun, summary.total), ("things", 3));
}

/// A kind whose sub-objects are points it can move and take with a box.
struct TestMovers(Vec<[f64; 3]>);

static TEST_MOVERS: crate::scene::pick::SubObjectFns = crate::scene::pick::SubObjectFns {
    noun: "movers",
    pick_ray: |_, _, _, _, _, _| {},
    resolve: |world, object, handle| {
        let position = *world.get::<TestMovers>(object)?.0.get(handle.0 as usize)?;
        Some(crate::scene::pick::InstanceInfo {
            position,
            rotation: [0.0; 3],
            scale: [1.0; 3],
            bounds: (Vec3::ZERO, Vec3::ZERO),
            label: format!("mover #{}", handle.0),
        })
    },
    count: |world, object| {
        world
            .get::<TestMovers>(object)
            .map_or(0, |movers| movers.0.len() as u64)
    },
    numbering: None,
    pick_volume: Some(|world, object, volume, limit| {
        let mut hits = crate::scene::pick::VolumeHits::default();
        let points = world
            .get::<TestMovers>(object)
            .map(|movers| movers.0.as_slice());
        for (i, p) in points.unwrap_or_default().iter().enumerate() {
            if volume.contains(Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32)) {
                if hits.set.len() == limit as u64 {
                    hits.truncated = true;
                    break;
                }
                hits.set.insert(crate::scene::InstanceHandle(i as u64));
            }
        }
        hits
    }),
    apply: Some(|world, object, edit| {
        let crate::scene::pick::InstanceEdit::Transform { set, from, to } = edit else {
            return Err(crate::scene::pick::EditError::Unsupported);
        };
        let mut movers = world
            .get_mut::<TestMovers>(object)
            .ok_or(crate::scene::pick::EditError::Unsupported)?;
        for handle in set.iter() {
            for axis in 0..3 {
                movers.0[handle.0 as usize][axis] += to.position[axis] - from.position[axis];
            }
        }
        Ok(crate::scene::pick::InstanceEdit::Transform {
            set: set.clone(),
            from: *to,
            to: *from,
        })
    }),
};

inventory::submit! {
    PickRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "test.movers",
        shape: |world, object| {
            world
                .get::<TestMovers>(object)
                .map(|_| PickShape::Box { min: Vec3::splat(-0.5), max: Vec3::splat(0.5) })
        },
        hit: None,
        triangles: None,
        sub_objects: Some(&TEST_MOVERS),
    }
}

fn select_sub_object(world: &mut World, layer: Entity, handle: u64) {
    let set = crate::scene::HandleSet::single(crate::scene::InstanceHandle(handle));
    crate::scene::pick::select_sub_objects(world, layer, set, false);
}

#[test]
fn the_gizmo_moves_the_selected_sub_object_and_the_edit_undoes_itself() {
    let mut world = World::new();
    let layer = spawn_marked(
        &mut world,
        "movers",
        -10.0,
        TestMovers(vec![[0.0; 3], [2.0, 0.0, 0.0]]),
    );
    world.select(Some(layer));
    select_sub_object(&mut world, layer, 1);
    let proxy = crate::scene::pick::sync_instance_proxy(&mut world).expect("an editable kind");
    let mut interaction = SceneInteraction::default();
    interaction.set_mode(GizmoType::Translate);
    let (held, pivot, _) = interaction.selected(&world).expect("targets");
    assert_eq!((held, pivot.position), (proxy, [2.0, 0.0, -10.0]));

    let before = world.get::<Transform>(proxy).unwrap().load();
    assert_eq!(crate::scene::pick::proxy_move(&world, proxy, before), None);
    world
        .get_mut::<Transform>(proxy)
        .unwrap()
        .get_mut()
        .position = [2.0, 3.0, -10.0];
    let (object, edit) = crate::scene::pick::proxy_move(&world, proxy, before).expect("moved");
    assert_eq!(object, layer);
    let inverse = crate::scene::pick::commit_instance_edit(&mut world, object, &edit).unwrap();
    assert_eq!(
        world.get::<TestMovers>(layer).unwrap().0[1],
        [2.0, 3.0, 0.0]
    );
    crate::scene::pick::commit_instance_edit(&mut world, object, &inverse).unwrap();
    assert_eq!(
        world.get::<TestMovers>(layer).unwrap().0[1],
        [2.0, 0.0, 0.0]
    );
    // The object itself never moved.
    let at = world.get::<Transform>(layer).unwrap().load();
    assert_eq!(at.position, [0.0, 0.0, -10.0]);

    crate::scene::pick::clear_instance_selection(&mut world);
    assert!(!world.is_alive(proxy));
    assert_eq!(interaction.selected(&world).map(|(e, _, _)| e), Some(layer));
}

#[test]
fn a_kind_that_cannot_edit_gets_no_proxy_and_the_gizmo_stays_on_the_object() {
    let mut world = World::new();
    let layer = spawn_marked(&mut world, "things", -10.0, TestThings);
    world.select(Some(layer));
    select_sub_object(&mut world, layer, 1);
    assert_eq!(crate::scene::pick::sync_instance_proxy(&mut world), None);
    let mut interaction = SceneInteraction::default();
    interaction.set_mode(GizmoType::Translate);
    assert_eq!(interaction.selected(&world).map(|(e, _, _)| e), Some(layer));
}

#[test]
fn a_box_over_sub_objects_takes_those_that_project_inside_it_up_to_the_limit() {
    let (_, interaction, _) = setup(GizmoType::None);
    let mut world = World::new();
    let points: Vec<[f64; 3]> = (0..200)
        .map(|i| {
            let i = f64::from(i);
            [
                (i * 0.37) % 9.0 - 4.5,
                (i * 0.61) % 7.0 - 3.5,
                (i * 0.23) % 5.0 - 2.5,
            ]
        })
        .collect();
    let layer = spawn_marked(&mut world, "movers", -12.0, TestMovers(points.clone()));
    let mut transform = world.get::<Transform>(layer).unwrap().load();
    transform.rotation = [10.0, 35.0, -5.0];
    transform.scale = [1.5, 0.5, 2.0];
    world.get_mut::<Transform>(layer).unwrap().set(transform);
    let (a, b) = (Vec2::new(0.62, 0.3), Vec2::new(0.35, 0.8));
    let hits = interaction
        .box_pick_sub_objects(&world, a, b, layer, usize::MAX)
        .expect("a box kind");

    let linear = super::math::rotation_matrix(transform)
        * Mat3::from_diagonal(Vec3::from_array(transform.scale));
    let (lo, hi) = (a.min(b) * 900.0, a.max(b) * 900.0);
    let expected: Vec<u64> = points
        .iter()
        .enumerate()
        .filter(|(_, p)| {
            let local = Vec3::new(p[0] as f32, p[1] as f32, p[2] as f32);
            let screen = interaction
                .view
                .project(Vec3::new(0.0, 0.0, -12.0) + linear * local);
            screen.is_some_and(|s| s.x >= lo.x && s.x <= hi.x && s.y >= lo.y && s.y <= hi.y)
        })
        .map(|(i, _)| i as u64)
        .collect();
    assert!(
        expected.len() > 5 && expected.len() < 195,
        "{}",
        expected.len()
    );
    assert_eq!(hits.set.iter().map(|h| h.0).collect::<Vec<_>>(), expected);
    assert!(!hits.truncated);

    let cut = interaction
        .box_pick_sub_objects(&world, a, b, layer, 5)
        .unwrap();
    assert_eq!((cut.set.len(), cut.truncated), (5, true));
}

#[test]
fn a_volume_tells_a_box_inside_across_and_outside_apart() {
    use crate::scene::pick::{SelectionVolume, VolumeRelation};
    // x in -1..1.
    let volume = SelectionVolume::new(
        vec![
            glam::Vec4::new(1.0, 0.0, 0.0, 1.0),
            glam::Vec4::new(-1.0, 0.0, 0.0, 1.0),
        ],
        Vec3::ZERO,
    );
    let at =
        |low: f32, high: f32| volume.relation(Vec3::new(low, 0.0, 0.0), Vec3::new(high, 1.0, 1.0));
    assert_eq!(at(-0.5, 0.5), VolumeRelation::Inside);
    assert_eq!(at(0.5, 2.0), VolumeRelation::Partial);
    assert_eq!(at(1.5, 2.0), VolumeRelation::Outside);
}

// ── What a click and a box do with what they hit ──

/// A kind with a coarse structure around it (a layer's cell box) and no surface.
struct TestCoarse;

inventory::submit! {
    PickRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "test.coarse",
        shape: |world, object| {
            world.get::<TestCoarse>(object).map(|_| PickShape::Custom {
                min: Vec3::splat(-20.0),
                max: Vec3::splat(20.0),
            })
        },
        hit: Some(|world, object, _| {
            world.get::<TestCoarse>(object)?;
            Some(RayTest::Coarse(0.0))
        }),
        triangles: None,
        sub_objects: None,
    }
}

#[test]
fn an_object_inside_a_coarse_structure_is_clicked_and_placed_on_not_the_structure() {
    let mut world = World::new();
    spawn_marked(&mut world, "cells", -10.0, TestCoarse);
    let interaction = SceneInteraction::default();
    // The eye is inside the box: alone it is what a click takes, and nothing is placed on it.
    assert_eq!(
        interaction.pick(&world, DVec3::ZERO, -Vec3::Z),
        Some("cells".into())
    );
    assert_eq!(
        interaction.placement_point(&world, DVec3::ZERO, -Vec3::Z, None),
        None
    );
    spawn_marked(&mut world, "house", -12.0, TestBox);
    assert_eq!(
        interaction.pick(&world, DVec3::ZERO, -Vec3::Z),
        Some("house".into())
    );
    let at = interaction
        .placement_point(&world, DVec3::ZERO, -Vec3::Z, None)
        .expect("the house's face");
    assert!((at.z + 11.5).abs() < 1e-3, "{at}");
}

#[test]
fn a_click_replaces_the_selection_and_a_shift_click_toggles_it() {
    let mut world = World::new();
    spawn_cube(&mut world, "a", -10.0);
    spawn_cube(&mut world, "b", -10.0);
    let (a, b) = (
        world.entity_for("a").unwrap(),
        world.entity_for("b").unwrap(),
    );
    assert!(SceneInteraction::select_picked(&mut world, Some("a")));
    assert_eq!(world.selection(), vec![a]);
    assert!(SceneInteraction::toggle_picked(&mut world, Some("b")));
    assert_eq!(world.selection(), vec![a, b]);
    assert!(SceneInteraction::toggle_picked(&mut world, Some("a")));
    assert_eq!(world.selection(), vec![b]);
    // A Shift-click over empty space changes nothing; a plain one clears.
    assert!(!SceneInteraction::toggle_picked(&mut world, None));
    assert_eq!(world.selection(), vec![b]);
    assert!(SceneInteraction::select_picked(&mut world, None));
    assert!(world.selection().is_empty());
}

/// The object turned a quarter about Y, so that its own X is the world's -Z.
fn turned(mode: GizmoType) -> (World, SceneInteraction, Entity) {
    let (mut world, interaction, entity) = setup(mode);
    let mut transform = world.get::<Transform>(entity).unwrap().load();
    transform.rotation = [0.0, 90.0, 0.0];
    world.insert(entity, Transform::new(transform));
    (world, interaction, entity)
}

#[test]
fn world_axes_move_a_turned_object_along_the_world_and_its_own_along_itself() {
    for world_axes in [false, true] {
        let space = if world_axes {
            GizmoSpace::World
        } else {
            GizmoSpace::Local
        };
        TEST_GIZMO_SPACE.with(|it| it.set(Some(space)));
        let (world, mut interaction, entity) = turned(GizmoType::Translate);
        let pivot = Vec3::new(0.0, 0.0, -10.0);
        let length = interaction.view.length(pivot).unwrap();
        // On the world's +X there is a handle only with world axes: the
        // object's own point away from it.
        let start = pivot + Vec3::X * length * 0.7;
        let grabbed = interaction.try_start_drag(&world, DVec3::ZERO, start.normalize());
        if world_axes {
            assert!(grabbed);
            let away = pivot + Vec3::X * length * 4.0;
            interaction.update_drag(&world, DVec3::ZERO, away.normalize());
            let moved = world.get::<Transform>(entity).unwrap().load();
            assert!(moved.position[0] > 0.5, "{:?}", moved.position);
            assert!((moved.position[2] + 10.0).abs() < 1e-3);
        } else {
            assert_ne!(interaction.drag.map(|it| it.handle), Some(Handle::Axis(0)));
        }
    }
    TEST_GIZMO_SPACE.with(|it| it.set(None));
}

#[test]
fn a_world_ring_turns_a_turned_object_about_the_world_axis() {
    TEST_GIZMO_SPACE.with(|it| it.set(Some(GizmoSpace::World)));
    let (world, mut interaction, entity) = turned(GizmoType::Rotate);
    let pivot = Vec3::new(0.0, 0.0, -10.0);
    let length = interaction.view.length(pivot).unwrap();
    // The ring about the world's Z faces the camera.
    let at = |angle: f32| {
        (pivot + (Vec3::X * angle.cos() + Vec3::Y * angle.sin()) * length * 0.85).normalize()
    };
    assert!(interaction.try_start_drag(&world, DVec3::ZERO, at(0.5)));
    assert_eq!(interaction.drag.unwrap().handle, Handle::Axis(2));
    interaction.update_drag(&world, DVec3::ZERO, at(0.5 + 30f32.to_radians()));
    let turned_to = world.get::<Transform>(entity).unwrap().load();
    let expected =
        Quat::from_rotation_z(30f32.to_radians()) * Quat::from_rotation_y(90f32.to_radians());
    let got = math::rotation_quat(turned_to);
    assert!(got.dot(expected).abs() > 0.9999, "{got:?} != {expected:?}");
    TEST_GIZMO_SPACE.with(|it| it.set(None));
}

#[test]
fn scale_handles_stay_on_the_object() {
    let transform = TransformValue {
        position: [0.0; 3],
        rotation: [0.0, 90.0, 0.0],
        scale: [1.0; 3],
    };
    let own = rotation_matrix(transform);
    let held = Mat3::from_rotation_z(1.0);
    let basis = |mode, space, parent| gizmo_basis(mode, transform, space, parent);
    assert_eq!(basis(GizmoType::Scale, GizmoSpace::World, Some(held)), own);
    assert_eq!(
        basis(GizmoType::Translate, GizmoSpace::World, Some(held)),
        Mat3::IDENTITY
    );
    assert_eq!(
        basis(GizmoType::Translate, GizmoSpace::Local, Some(held)),
        own
    );
    assert_eq!(
        basis(GizmoType::Translate, GizmoSpace::Parent, Some(held)),
        held
    );
    assert_eq!(
        basis(GizmoType::Translate, GizmoSpace::Parent, None),
        Mat3::IDENTITY
    );
}

/// The object of [`setup`], moved off the whole-number grid.
fn off_grid(mode: GizmoType) -> (World, SceneInteraction, Entity) {
    let (mut world, interaction, entity) = setup(mode);
    world
        .get_mut::<Transform>(entity)
        .unwrap()
        .get_mut()
        .position = [0.0, 0.3, -10.25];
    (world, interaction, entity)
}

/// Drag the +X arrow of the handles at `pivot` to the right.
fn drag_along(interaction: &mut SceneInteraction, world: &World, pivot: Vec3, axis: Vec3) {
    let length = interaction.view.length(pivot).unwrap();
    let start = pivot + axis * length * 0.7;
    assert!(interaction.try_start_drag(world, DVec3::ZERO, start.normalize()));
    let away = pivot + axis * length * 4.0;
    interaction.update_drag(world, DVec3::ZERO, away.normalize());
}

#[test]
fn snapping_moves_only_the_dragged_axis() {
    let (world, mut interaction, entity) = off_grid(GizmoType::Translate);
    drag_along(
        &mut interaction,
        &world,
        Vec3::new(0.0, 0.3, -10.25),
        Vec3::X,
    );
    let moved = world.get::<Transform>(entity).unwrap().load().position;
    assert!(moved[0] > 0.5 && moved[0].fract() == 0.0, "{moved:?}");
    assert_eq!([moved[1], moved[2]], [0.3, -10.25]);
}

#[test]
fn a_snap_that_is_off_leaves_the_move_as_dragged() {
    TEST_SNAP_OFF.with(|it| it.set(true));
    let (world, mut interaction, entity) = off_grid(GizmoType::Translate);
    drag_along(
        &mut interaction,
        &world,
        Vec3::new(0.0, 0.3, -10.25),
        Vec3::X,
    );
    let moved = world.get::<Transform>(entity).unwrap().load().position;
    assert!(moved[0] > 0.5 && moved[0].fract() != 0.0, "{moved:?}");
    assert_eq!(drag_update::snapped_rotation_angle(0.1234), 0.1234);
    TEST_SNAP_OFF.with(|it| it.set(false));
}

#[test]
fn parent_axes_move_a_child_along_its_parent() {
    TEST_GIZMO_SPACE.with(|it| it.set(Some(GizmoSpace::Parent)));
    let (mut world, mut interaction, folder) = setup(GizmoType::Translate);
    // A parent turned a quarter about Z: its +X points up.
    {
        let mut transform = world.get::<Transform>(folder).unwrap().load();
        transform.rotation = [0.0, 0.0, 90.0];
        world.insert(folder, Transform::new(transform));
    }
    spawn_cube(&mut world, "child", -10.0);
    let child = world.entity_for("child").unwrap();
    crate::scene::hierarchy_transform::reparent_keeping_world(&mut world, child, Some(folder))
        .unwrap();
    world.select(Some(child));
    let before = world_transform_of(&world, child).unwrap().position;
    drag_along(
        &mut interaction,
        &world,
        DVec3::from_array(before).as_vec3(),
        Vec3::Y,
    );
    assert_eq!(interaction.drag.unwrap().handle, Handle::Axis(0));
    let after = world_transform_of(&world, child).unwrap().position;
    assert!(after[1] > before[1] + 0.5, "{before:?} {after:?}");
    assert!((after[0] - before[0]).abs() < 1e-4, "{before:?} {after:?}");
    TEST_GIZMO_SPACE.with(|it| it.set(None));
}

/// The two cubes, the right one stretched so that the middle of the box around
/// both is not the average of their pivots.
fn uneven_pair(mode: GizmoType) -> (World, SceneInteraction, Entity, Entity) {
    let (mut world, interaction, left, right) = two_cubes(mode);
    world.get_mut::<Transform>(right).unwrap().get_mut().scale = [3.0, 1.0, 1.0];
    world.select_all(&[left, right]);
    (world, interaction, left, right)
}

#[test]
fn the_group_gizmo_stands_on_the_chosen_pivot() {
    let (world, interaction, left, right) = uneven_pair(GizmoType::Translate);
    let at = |choice| {
        TEST_GIZMO_PIVOT.with(|it| it.set(Some(choice)));
        interaction.selected(&world).unwrap().1.position
    };
    let x = |entity| world.get::<Transform>(entity).unwrap().load().position[0];
    assert_eq!(at(GizmoPivot::Average)[0], 0.0);
    assert_eq!(at(GizmoPivot::Active)[0], x(right));
    assert_eq!(at(GizmoPivot::Individual)[0], 0.0);
    let middle = at(GizmoPivot::BoundsCenter)[0];
    assert!(middle > 0.2, "toward the wider cube: {middle}, {}", x(left));
    TEST_GIZMO_PIVOT.with(|it| it.set(None));
}

/// A quarter turn about Z of the two cubes, with `choice` as the pivot.
fn turned_pair(choice: GizmoPivot) -> [[f64; 3]; 2] {
    TEST_GIZMO_PIVOT.with(|it| it.set(Some(choice)));
    let (world, mut interaction, left, right) = uneven_pair(GizmoType::Rotate);
    let pivot = DVec3::from_array(interaction.selected(&world).unwrap().1.position).as_vec3();
    let length = interaction.view.length(pivot).unwrap();
    let at = |angle: f32| {
        (pivot + (Vec3::X * angle.cos() + Vec3::Y * angle.sin()) * length * 0.85).normalize()
    };
    // Only the quarter of a ring that faces the camera can be grabbed.
    let start = if pivot.x > 0.5 {
        std::f32::consts::PI - 0.5
    } else {
        0.5
    };
    assert!(interaction.try_start_drag(&world, DVec3::ZERO, at(start)));
    interaction.update_drag(&world, DVec3::ZERO, at(start + std::f32::consts::FRAC_PI_2));
    TEST_GIZMO_PIVOT.with(|it| it.set(None));
    [left, right].map(|e| world.get::<Transform>(e).unwrap().load().position)
}

#[test]
fn a_group_turns_about_the_chosen_pivot() {
    let [left, right] = turned_pair(GizmoPivot::Individual);
    assert!(
        (left[0] + 2.0).abs() < 1e-4 && left[1].abs() < 1e-4,
        "{left:?}"
    );
    assert!(
        (right[0] - 2.0).abs() < 1e-4 && right[1].abs() < 1e-4,
        "{right:?}"
    );

    let [left, right] = turned_pair(GizmoPivot::Active);
    assert!(
        (right[0] - 2.0).abs() < 1e-4,
        "the active object stays: {right:?}"
    );
    assert!(
        (left[0] - 2.0).abs() < 1e-3 && (left[1] + 4.0).abs() < 1e-3,
        "{left:?}"
    );

    let [left, _] = turned_pair(GizmoPivot::Average);
    assert!(
        left[0].abs() < 1e-3 && (left[1] + 2.0).abs() < 1e-3,
        "{left:?}"
    );
}

/// Drag the +X arrow of the object of [`off_grid`] with the object and the
/// camera `east` metres from the origin. Returns how far it moved on each axis.
fn moved_far_from_the_origin(east: f64) -> [f64; 3] {
    let (mut world, mut interaction, entity) = off_grid(GizmoType::Translate);
    let camera = DVec3::new(east, 0.0, 0.0);
    let from = [east, 0.3, -10.25];
    world
        .get_mut::<Transform>(entity)
        .unwrap()
        .get_mut()
        .position = from;
    interaction.set_view(
        camera,
        -Vec3::Z,
        glam::camera::rh::proj::directx::perspective(
            std::f32::consts::FRAC_PI_4,
            1.0,
            0.1,
            10000.0,
        ),
        Vec2::splat(900.0),
        10_000.0,
    );
    let pivot = Vec3::new(0.0, 0.3, -10.25);
    let length = interaction.view.length(pivot).unwrap();
    let start = pivot + Vec3::X * length * 0.7;
    assert!(interaction.try_start_drag(&world, camera, start.normalize()));
    let away = pivot + Vec3::X * length * 4.0;
    interaction.update_drag(&world, camera, away.normalize());
    let to = world.get::<Transform>(entity).unwrap().load().position;
    std::array::from_fn(|i| to[i] - from[i])
}

#[test]
fn a_drag_at_planetary_distance_moves_as_far_as_one_at_the_origin() {
    TEST_SNAP_OFF.with(|it| it.set(true));
    let near = moved_far_from_the_origin(0.0);
    let far = moved_far_from_the_origin(6_400_000.0);
    TEST_SNAP_OFF.with(|it| it.set(false));
    assert!(near[0] > 0.5, "{near:?}");
    assert!((far[0] - near[0]).abs() < 1e-3, "{near:?} {far:?}");
    assert_eq!([far[1], far[2]], [0.0, 0.0]);
}

#[test]
fn a_held_handle_is_reported_until_released_cancelled_or_closed() {
    let moving = SelectionMove::default();
    let (world, mut interaction, _) = setup(GizmoType::Translate);
    interaction.moving = moving.clone();
    let pivot = Vec3::new(0.0, 0.0, -10.0);
    let length = interaction.view.length(pivot).unwrap();
    let start = (pivot + Vec3::X * length * 0.7).normalize();
    let grab = |interaction: &mut SceneInteraction| {
        assert!(!moving.in_progress());
        assert!(interaction.try_start_drag(&world, DVec3::ZERO, start));
        assert!(moving.in_progress());
    };

    grab(&mut interaction);
    interaction.finish_drag().unwrap();
    assert!(!moving.in_progress(), "released");

    grab(&mut interaction);
    interaction.cancel_drag();
    assert!(!moving.in_progress(), "cancelled");

    grab(&mut interaction);
    interaction.set_mode(GizmoType::Rotate);
    assert!(!moving.in_progress(), "the tool was changed");
    interaction.set_mode(GizmoType::Translate);

    grab(&mut interaction);
    drop(interaction);
    assert!(!moving.in_progress(), "the renderer closed");
}

#[test]
fn a_controller_move_is_reported_until_it_ends() {
    let (world, mut interaction, _) = setup(GizmoType::Translate);
    let moving = interaction.moving.clone();

    assert!(interaction.begin_nudge(&world));
    assert!(moving.in_progress());
    interaction.finish_nudge().unwrap();
    assert!(!moving.in_progress(), "ended");

    assert!(interaction.begin_nudge(&world));
    interaction.cancel_nudge(&world);
    assert!(!moving.in_progress(), "cancelled");
}

/// A unit cube that says its corners, and counts how often it is asked.
struct TestCube(std::sync::Arc<std::sync::atomic::AtomicUsize>);

inventory::submit! {
    PickRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "test.cube",
        shape: |world, object| {
            world.get::<TestCube>(object).map(|_| PickShape::Box { min: Vec3::splat(-0.5), max: Vec3::splat(0.5) })
        },
        hit: None,
        triangles: Some(|world, wanted, visit| {
            for (object, cube) in world.query::<&TestCube>() {
                if !wanted(object) {
                    continue;
                }
                cube.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let corner = |n: usize| {
                    let side = |bit: usize| if n & bit == 0 { -0.5 } else { 0.5 };
                    Vec3::new(side(1), side(2), side(4))
                };
                for first in 0..6 {
                    if !visit(object, [corner(first), corner(first + 1), corner(first + 2)]) {
                        return;
                    }
                }
            }
        }),
        sub_objects: None,
    }
}

/// A vertex snap lands the grabbed corner on the corner under the cursor, and
/// reads each object once, a few of them a move.
#[test]
fn a_vertex_snap_reads_a_few_objects_a_move_and_each_once() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (mut world, mut interaction, entity) = setup(GizmoType::Translate);
    let dragged_reads = std::sync::Arc::new(AtomicUsize::new(0));
    world.insert(entity, TestCube(dragged_reads.clone()));
    let reads = std::sync::Arc::new(AtomicUsize::new(0));
    let others = 40;
    for n in 0..others {
        let id = format!("other{n}");
        let place = TransformValue {
            position: [2.0, 0.0, -10.0],
            ..Default::default()
        };
        let cube = SpawnObject::new(&id).with_id(&id).with_transform(place);
        let other = world.spawn_object(cube).unwrap();
        world.insert(other, TestCube(reads.clone()));
    }
    let view = interaction.view;
    let pivot = Vec3::new(0.0, 0.0, -10.0);
    assert!(interaction.try_start_drag(&world, DVec3::ZERO, pivot.normalize()));
    // Over the near top left corner of the others.
    let corner = Vec3::new(1.5, 0.5, -9.5);
    assert!(view.project(corner).is_some());
    interaction.snapped_to_corner_under(&world, corner.normalize());
    let after_one = reads.load(Ordering::Relaxed);
    assert!(after_one > 0 && after_one < others, "{after_one}");
    let mut snapped = None;
    for _ in 0..others {
        snapped = interaction.snapped_to_corner_under(&world, corner.normalize());
    }
    assert_eq!(reads.load(Ordering::Relaxed), others);
    assert_eq!(dragged_reads.load(Ordering::Relaxed), 1);
    // A corner of the one box onto a corner of the others: they are as large,
    // so the pivot moves by whole units, one or two of them along x.
    let travel = snapped.unwrap() - pivot.as_dvec3();
    for axis in travel.to_array() {
        assert!((axis - axis.round()).abs() < 1e-4, "{travel:?}");
    }
    assert!((1.0..=2.0).contains(&travel.x.round()), "{travel:?}");
}
