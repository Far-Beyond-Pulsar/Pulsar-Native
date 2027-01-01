//! What the camera's clip planes leave in a picture, and which of two surfaces is in front under
//! the engine's reversed depth. A perspective view has a near plane and no far plane; an
//! orthographic view reaches a fixed distance ahead of and behind the camera.

#![expect(clippy::disallowed_methods)]

use engine_backend::subsystems::render::helio_renderer::pipelines;
use engine_backend::subsystems::render::{EditorCameraState, HelioRenderer, ViewKind};
use serde_json::{json, Value};

use installed_plugins as _;

mod common;

use common::regress_target::Target;
use common::screen::{level, stage, Object};
use common::settled_frames::settled_frames;

const SIDE: u32 = 192;
/// Looks along -Z.
const CAMERA: EditorCameraState = EditorCameraState {
    position: [0.0, 0.0, 0.0],
    yaw: 0.0,
    pitch: 0.0,
};

/// A surface that shows its colour without any light.
fn glow(colour: [f32; 3]) -> Value {
    json!({
        "base_color": [0.0, 0.0, 0.0, 1.0], "metallic": 0.0, "roughness": 1.0,
        "emissive_color": colour, "emissive_intensity": 4.0, "alpha": 1.0,
    })
}

/// The pixels that are mostly red, green and blue.
fn colours(picture: &[u8]) -> [usize; 3] {
    let mut counts = [0; 3];
    for pixel in picture.chunks_exact(4) {
        for (channel, count) in counts.iter_mut().enumerate() {
            let own = u32::from(pixel[channel]);
            let others = (0..3).filter(|&other| other != channel);
            if own > 60 && others.into_iter().all(|o| own > 2 * u32::from(pixel[o])) {
                *count += 1;
            }
        }
    }
    counts
}

fn draw(target: &Target, renderer: &mut HelioRenderer) -> [usize; 3] {
    settled_frames(4, |_| target.frames(renderer, CAMERA, 1));
    colours(&target.pixels())
}

fn set_planes(renderer: &HelioRenderer, near: f32, far: f32) {
    let mut input = renderer.camera_input.lock().unwrap();
    input.near_clip = near;
    input.far_clip = far;
}

#[test]
fn the_clip_planes_and_the_depth_order_are_what_the_picture_shows() {
    let Some((device, queue)) = common::pictures::device() else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: clip planes");
        return;
    };
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("Pulsar.toml"), "# a test project\n").unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().display().to_string());
    engine_state::register_default_settings();
    pipelines::ensure_project_pipelines();
    let target = Target::new(device, queue, SIDE);
    let red = glow([1.0, 0.0, 0.0]);
    let green = glow([0.0, 1.0, 0.0]);
    let blue = glow([0.0, 0.0, 1.0]);

    // Side by side: red 3 m away, green 10 m, blue 40 m.
    let scene = level(&[
        Object::block([-0.9, 0.0, -3.0], [0.4, 0.4, 0.4], red.clone()),
        Object::block([0.0, 0.0, -10.0], [1.6, 1.6, 1.6], green.clone()),
        Object::block([12.0, 0.0, -40.0], [6.0, 6.0, 6.0], blue),
    ]);
    let mut renderer = stage(&scene, CAMERA);
    target
        .until(&mut renderer, CAMERA, "the three cubes", |_| {
            colours(&target.pixels()).iter().all(|&count| count > 100)
        })
        .unwrap();

    for (near, far, shown) in [
        (0.1, 10_000.0, [true, true, true]),
        (5.0, 10_000.0, [false, true, true]),
        // `far` is the reach of fog and the like, not a clip plane.
        (5.0, 25.0, [false, true, true]),
        (0.1, 10_000.0, [true, true, true]),
    ] {
        set_planes(&renderer, near, far);
        let counts = draw(&target, &mut renderer);
        for (channel, (&count, wanted)) in counts.iter().zip(shown).enumerate() {
            assert!(
                if wanted { count > 100 } else { count == 0 },
                "near {near}, far {far}: {count} pixels of colour {channel} in {counts:?}"
            );
        }
    }

    // Orthographic: red is behind the camera and within reach, blue too far ahead.
    let scene = level(&[
        Object::block([-3.0, 0.0, 10.0], [1.6, 1.6, 1.6], red.clone()),
        Object::block([0.0, 0.0, -6.0], [1.6, 1.6, 1.6], green.clone()),
        Object::block([3.0, 0.0, -6_000.0], [1.6, 1.6, 1.6], glow([0.0, 0.0, 1.0])),
    ]);
    let mut renderer = stage(&scene, CAMERA);
    renderer
        .editor_mailbox()
        .set_view_kind(ViewKind::Orthographic);
    target
        .until(&mut renderer, CAMERA, "the orthographic cubes", |_| {
            let [behind, ahead, _] = colours(&target.pixels());
            behind > 100 && ahead > 100
        })
        .unwrap();
    let counts = draw(&target, &mut renderer);
    assert!(
        counts[0] > 100 && counts[1] > 100 && counts[2] == 0,
        "orthographic: {counts:?}"
    );

    // One behind the other: the nearer one is in front, whichever the level lists first.
    for red_first in [true, false] {
        let near = Object::block([0.0, 0.0, -6.0], [1.6, 1.6, 1.6], green.clone());
        let far = Object::block([0.0, 0.0, -12.0], [1.6, 1.6, 1.6], red.clone());
        let scene = level(&if red_first { [far, near] } else { [near, far] });
        for kind in [ViewKind::Perspective, ViewKind::Orthographic] {
            let mut renderer = stage(&scene, CAMERA);
            renderer.editor_mailbox().set_view_kind(kind);
            target
                .until(&mut renderer, CAMERA, "the cube in front", |_| {
                    colours(&target.pixels())[1] > 100
                })
                .unwrap();
            let [hidden, front, _] = draw(&target, &mut renderer);
            assert!(
                front > 100 && hidden == 0,
                "{kind:?}, red first {red_first}: {hidden} red and {front} green pixels"
            );
        }
    }
}
