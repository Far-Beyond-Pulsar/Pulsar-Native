//! A viewport's renderer is thrown away and built again while its scene still
//! has textures to upload: the scene settles all the same, and the new renderer
//! draws. Needs a GPU adapter (lavapipe works); skips without one.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use engine_backend::scene::{
    assets_settling, new_scene, pump_assets, textures_settling, SharedScene,
};
use engine_backend::services::gpu_renderer::GpuRendererBuilder;
use engine_backend::services::render_runtimes::{
    self, OffscreenTarget, RuntimeDescription, RuntimeState, UpdateMode,
};
use engine_state::settings::{global_config, NS_PROJECT};
use helio_component::cooked_texture::TextureUse;
use helio_component::texture_assets::resident_slot_staged;
use parking_lot::RwLock;

use crate::textures_settle::{image, SIZE};

const LIMIT: Duration = Duration::from_secs(300);
const TEXTURES: u32 = 12;

fn wait(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < LIMIT, "{what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_viewport_recreated_while_textures_upload_still_settles_and_draws() {
    let (Some(first), Some(second)) = (OffscreenTarget::new(64, 64), OffscreenTarget::new(64, 64))
    else {
        eprintln!("GPU_VALIDATION_SKIPPED_NO_ADAPTER: viewport recreation");
        return;
    };
    let (first, second) = (Arc::new(first), Arc::new(second));
    pulsar_settings::project::streaming::register(global_config());
    let streaming = global_config()
        .owner_handle(NS_PROJECT, "streaming")
        .unwrap();
    // Far less than a texture, so that the uploads are still going when the
    // renderer goes.
    streaming.set("texture_upload_budget_kb", 64_i64).unwrap();
    let files = tempfile::tempdir().unwrap();
    let images: Vec<_> = (0..TEXTURES)
        .map(|index| image(files.path(), index))
        .collect();

    let shared: SharedScene = Arc::new(RwLock::new(new_scene()));
    let renderer = Arc::new(Mutex::new(
        GpuRendererBuilder::new(64, 64)
            .scene_db(shared.clone())
            .build(),
    ));
    let runtime = render_runtimes::global().create(
        RuntimeDescription {
            label: "test: recreated viewport".into(),
            origin: pulsar_plugins::engine_origin!(),
            scene_label: "textures".into(),
            priority: 0,
            mode: UpdateMode::Always,
        },
        renderer.clone(),
    );
    runtime.set_output(first.clone());
    wait("the first renderer never drew", || {
        let _ = first.take_image();
        runtime.frames() > 0
    });

    let slots: Vec<u32> = {
        let scene = shared.read();
        let mirror = scene.world.gpu_mirror().expect("the renderer's GPU copy");
        images
            .iter()
            .map(|(id, image)| {
                resident_slot_staged(*id, 1, image, TextureUse::Color, mirror).unwrap()
            })
            .collect()
    };
    assert!(textures_settling(&shared.read()));

    runtime.stop();
    wait("the renderer was never freed", || {
        runtime.state() == RuntimeState::Stopped
    });
    assert!(!renderer.lock().unwrap().is_initialized());
    assert!(
        textures_settling(&shared.read()),
        "nothing was left to upload when the renderer went"
    );

    let drawn = runtime.frames();
    runtime.resume();
    runtime.set_output(second.clone());
    wait("the scene never settled", || {
        pump_assets(&shared);
        let _ = second.take_image();
        !assets_settling(&shared)
    });
    wait("the new renderer never drew", || {
        let _ = second.take_image();
        runtime.frames() > drawn
    });
    let scene = shared.read();
    let store = scene.world.gpu_mirror().unwrap().texture_store().unwrap();
    let store = store.read().unwrap();
    for slot in slots {
        assert_eq!(store.texture(slot).unwrap().width(), SIZE);
    }
    drop(store);
    drop(scene);
    // Freed before the test ends, so that the driver is not unloaded under it.
    runtime.stop();
    wait("the second renderer was never freed", || {
        runtime.state() == RuntimeState::Stopped
    });
}
