//! Occlusion culling against what a person sees: the first frame after a wall moves or the camera
//! jumps shows what it uncovers, also when the frames before it had the object hidden.

#![expect(clippy::disallowed_methods)]

use engine_backend::scene::script_ref_bridge::entity_with_stable_id;
use engine_backend::scene::Transform;
use engine_backend::subsystems::render::helio_renderer::pipelines;
use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer};
use serde_json::json;

use installed_plugins as _;

mod common;

use common::regress_target::Target;
use common::screen::{level, stage, Object};
use common::settled_frames::settled_frames;

const SIDE: u32 = 192;
/// Still frames before a change: enough for the depth pyramid to hide what the wall covers.
const STILL: usize = 6;

/// Looking along -Z from `z`; the wall stands at z = -6.
fn camera(z: f64) -> EditorCameraState {
    EditorCameraState {
        position: [0.0, 0.0, z],
        yaw: 0.0,
        pitch: 0.0,
    }
}

fn green(picture: &[u8]) -> usize {
    picture
        .chunks_exact(4)
        .filter(|p| p[1] > 60 && u32::from(p[1]) > 2 * u32::from(p[0].max(p[2])))
        .count()
}

/// One frame of the view as it stands.
fn frame(target: &Target, renderer: &mut HelioRenderer) -> usize {
    let view = target.texture.create_view(&Default::default());
    renderer.queue_gizmo_mode(engine_backend::scene::GizmoType::None);
    renderer.render_frame(
        &target.device,
        &target.queue,
        &view,
        SIDE,
        SIDE,
        common::impostor_scene::FORMAT,
    );
    target
        .device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("the device is alive");
    green(&target.pixels())
}

fn still(target: &Target, renderer: &mut HelioRenderer) -> usize {
    settled_frames(STILL, |_| {
        frame(target, renderer);
    });
    frame(target, renderer)
}

#[test]
fn the_first_frame_shows_what_a_moving_wall_or_a_camera_jump_uncovers() {
    let Some((device, queue)) = common::pictures::device() else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: occlusion under motion");
        return;
    };
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("Pulsar.toml"), "# a test project\n").unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().display().to_string());
    engine_state::register_default_settings();
    pipelines::ensure_project_pipelines();
    let target = Target::new(device, queue, SIDE);

    let material = |emissive: [f32; 3], base: f32| {
        json!({
            "base_color": [base, base, base, 1.0], "metallic": 0.0, "roughness": 1.0,
            "emissive_color": emissive, "emissive_intensity": 4.0, "alpha": 1.0,
        })
    };
    // A small glowing cube behind a wall that hides it from straight ahead.
    let scene = level(&[
        Object::block(
            [0.0, 0.0, -12.0],
            [1.6, 1.6, 1.6],
            material([0.0, 1.0, 0.0], 0.0),
        ),
        Object::block(
            [0.0, 0.0, -6.0],
            [4.0, 4.0, 0.5],
            material([0.0, 0.0, 0.0], 0.3),
        ),
    ]);
    let wall =
        entity_with_stable_id(&scene.scene.world(), "StaticMeshComponent 1").expect("the wall");
    let move_wall = |x: f64| {
        let mut world = scene.scene.world_mut();
        let mut transform = world.get_mut::<Transform>(wall).unwrap();
        transform.get_mut().position[0] = x;
    };

    let mut renderer = stage(&scene, camera(0.0));
    renderer.editor_mailbox().set_viewport_realtime(true);
    // Loaded and drawn: the cube shows with the wall out of the way.
    move_wall(20.0);
    target
        .until(&mut renderer, camera(0.0), "the cube", |_| {
            green(&target.pixels()) > 200
        })
        .unwrap();
    let uncovered = still(&target, &mut renderer);
    move_wall(0.0);
    assert_eq!(still(&target, &mut renderer), 0, "the wall hides the cube");

    // The wall slides aside and back, a little each frame.
    let path = (1..=24)
        .chain((0..24).rev())
        .map(|step| f64::from(step) * 0.25);
    let mut previous = 0;
    for x in path {
        move_wall(x);
        let seen = frame(&target, &mut renderer);
        let settled = still(&target, &mut renderer);
        eprintln!("wall at {x}: {seen} pixels at once, {settled} settled");
        assert!(
            seen * 10 >= settled * 8,
            "wall at {x}: the first frame shows {seen} of {settled} pixels"
        );
        previous = settled.max(previous);
    }
    assert!(
        previous * 10 >= uncovered * 9,
        "the cube never came fully out"
    );
    assert_eq!(still(&target, &mut renderer), 0, "the wall is back");

    // Without stopping: one frame for each step.
    for step in 1..=24 {
        move_wall(f64::from(step) * 0.25);
        frame(&target, &mut renderer);
    }
    let moving = green(&target.pixels());
    assert!(
        moving * 10 >= uncovered * 8,
        "{moving} of {uncovered} pixels while moving"
    );

    // The wall jumps away from where it hid the cube.
    move_wall(8.0);
    let seen = frame(&target, &mut renderer);
    assert!(
        seen * 10 >= uncovered * 8,
        "{seen} of {uncovered} pixels after the wall jumped"
    );
    move_wall(0.0);
    assert_eq!(still(&target, &mut renderer), 0);

    // The camera jumps past the wall and back behind it, twice.
    move_wall(0.0);
    assert_eq!(still(&target, &mut renderer), 0);
    // At z = -5.6 the wall's face fills the picture from 0.15 m away: nearer than anything the
    // next view shows.
    for (z, shows) in [(-8.0, true), (0.0, false), (-5.6, false), (-8.0, true)] {
        renderer.set_editor_camera_state(camera(z));
        let seen = frame(&target, &mut renderer);
        let settled = still(&target, &mut renderer);
        eprintln!("camera at {z}: {seen} pixels at once, {settled} settled");
        assert_eq!(settled > 100, shows, "camera at {z}");
        assert!(
            seen * 10 >= settled * 8,
            "camera at {z}: the first frame shows {seen} of {settled} pixels"
        );
    }
}
