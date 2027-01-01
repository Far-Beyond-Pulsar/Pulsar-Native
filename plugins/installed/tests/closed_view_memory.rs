//! Closing a view gives back what its renderer took: views of one level opened
//! and closed in turn leave the card's memory where the first one left it. What
//! a window holds besides (its surface and swapchain) needs a real window.

#![expect(clippy::disallowed_methods)]

use engine_backend::subsystems::render::helio_renderer::pipelines;
use engine_backend::subsystems::render::EditorCameraState;
use serde_json::json;

use installed_plugins as _;

mod common;

use common::regress_target::Target;
use common::screen::{level, stage, Object};
use common::settled_frames::settled_frames;

const SIDE: u32 = 192;
const CAMERA: EditorCameraState = EditorCameraState {
    position: [0.0, 2.0, 6.0],
    yaw: 0.0,
    pitch: -0.25,
};

/// The bytes the device's allocator holds for live buffers and textures, once
/// everything dropped has been destroyed.
fn allocated(device: &wgpu::Device) -> Option<u64> {
    for _ in 0..3 {
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    }
    Some(device.generate_allocator_report()?.total_allocated_bytes)
}

#[test]
fn a_closed_view_gives_back_what_its_renderer_took() {
    let Some((device, queue)) = common::pictures::device() else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: closed view memory");
        return;
    };
    if allocated(&device).is_none() {
        eprintln!("this backend reports no allocations; nothing to compare");
        return;
    }
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join("Pulsar.toml"), "# a test project\n").unwrap();
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(project.path().display().to_string());
    engine_state::register_default_settings();
    pipelines::ensure_project_pipelines();
    let target = Target::new(device.clone(), queue, SIDE);

    let grey = json!({
        "base_color": [0.7, 0.7, 0.7, 1.0], "metallic": 0.0, "roughness": 0.6,
        "emissive_color": [0.0, 0.0, 0.0], "emissive_intensity": 0.0, "alpha": 1.0,
    });
    let scene = level(&[
        Object::block([0.0, -0.5, 0.0], [20.0, 1.0, 20.0], grey.clone()),
        Object::block([0.0, 1.0, 0.0], [2.0, 2.0, 2.0], grey),
        Object::new(
            "LightComponent",
            [4.0, 8.0, 6.0],
            json!({ "general": { "light_type": "Directional" }, "intensity": { "intensity": 10.0 } }),
        ),
    ]);

    let mut open = Vec::new();
    let mut closed = Vec::new();
    for view in 0..5 {
        let mut renderer = stage(&scene, CAMERA);
        target
            .until(&mut renderer, CAMERA, "the view", |renderer| {
                !renderer.debug_pass_activity().is_empty()
            })
            .unwrap();
        settled_frames(8, |_| target.frames(&mut renderer, CAMERA, 1));
        open.push(allocated(&device).unwrap());
        drop(renderer);
        closed.push(allocated(&device).unwrap());
        eprintln!(
            "view {view}: {} bytes open, {} closed",
            open[view], closed[view]
        );
    }

    let renderer_takes = open[4] - closed[4];
    assert!(
        renderer_takes > 1_000_000,
        "the report does not show the renderer: {renderer_takes} bytes"
    );
    // The first views fill the device's shared caches; after those, no more.
    assert!(
        closed[4] <= closed[1] + renderer_takes / 20,
        "closed views keep memory: {closed:?} bytes after each, a renderer takes {renderer_takes}"
    );
}
