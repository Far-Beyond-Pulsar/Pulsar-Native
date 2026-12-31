//! A scene is not settled while textures that arrived coarse, behind a full
//! upload queue, still grow. Needs a GPU adapter (lavapipe works); skips
//! without one.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine_backend::scene::{
    assets_settling, ensure_gpu_mirror, new_scene, pump_assets, textures_settling, SharedScene,
};
use engine_state::settings::{global_config, NS_PROJECT};
use helio_component::cooked_texture::TextureUse;
use helio_component::texture_assets::{
    decode_image_file, resident_slot_staged, LoadedTexture, TEXTURE_ASSET_KIND,
};
use parking_lot::RwLock;
use pulsar_scenedb::AssetId;

use crate::texture_resize::write_bmp;

pub(crate) const SIZE: u32 = 512;

/// A scene with a GPU copy, or `None` without an adapter.
fn scene_on_a_gpu() -> Option<SharedScene> {
    let instance = wgpu::Instance::new(helio::wgpu_instance_descriptor());
    let adapter = pollster::block_on(instance.request_adapter(&Default::default())).ok()?;
    // Without arrays of textures each of these would be held tiled, which is not
    // what this looks at.
    let wanted = wgpu::Features::TEXTURE_COMPRESSION_BC | helio_core::TEXTURE_BINDING_ARRAYS;
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: adapter.features() & wanted,
        required_limits: helio::required_wgpu_limits(adapter.limits()),
        ..Default::default()
    }))
    .ok()?;
    let mut scene = new_scene();
    ensure_gpu_mirror(&mut scene, Arc::new(device), Arc::new(queue));
    Some(Arc::new(RwLock::new(scene)))
}

pub(crate) fn image(dir: &Path, index: u32) -> (AssetId, LoadedTexture) {
    let path = dir.join(format!("settle-{index}.bmp"));
    write_bmp(&path, SIZE);
    (
        AssetId::of(TEXTURE_ASSET_KIND, &format!("settle-{index}")),
        decode_image_file(&path).unwrap(),
    )
}

#[test]
fn a_scene_settles_once_its_coarse_textures_have_grown() {
    let Some(shared) = scene_on_a_gpu() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    pulsar_settings::project::streaming::register(global_config());
    let streaming = global_config()
        .owner_handle(NS_PROJECT, "streaming")
        .unwrap();
    // Far less than a texture: the first one fills the queue.
    streaming.set("texture_upload_budget_kb", 64_i64).unwrap();

    let files = tempfile::tempdir().unwrap();
    let images: Vec<_> = (0..4).map(|index| image(files.path(), index)).collect();
    let slots: Vec<u32> = {
        let scene = shared.read();
        let mirror = scene.world.gpu_mirror().unwrap();
        images
            .iter()
            .map(|(id, image)| {
                resident_slot_staged(*id, 1, image, TextureUse::Color, mirror).unwrap()
            })
            .collect()
    };
    assert!(textures_settling(&shared.read()));

    let deadline = Instant::now() + Duration::from_secs(60);
    while assets_settling(&shared) {
        assert!(Instant::now() < deadline, "the textures never settled");
        pump_assets(&shared);
        std::thread::sleep(Duration::from_millis(1));
    }
    let scene = shared.read();
    let store = scene.world.gpu_mirror().unwrap().texture_store().unwrap();
    let store = store.read().unwrap();
    for slot in slots {
        assert_eq!(store.texture(slot).unwrap().width(), SIZE);
    }
}
