//! A texture's size is part of its cook. When a second component claims a
//! texture in a larger group after it loaded, the texture is loaded again at
//! the larger size (no restart, under the frame's asset budget), in every world
//! that shows it; when the claim is released the size falls back.

use std::sync::Arc;
use std::time::{Duration, Instant};

use engine_backend::scene::{new_scene, pump_assets, SharedScene};
use helio_component::cooked_texture::{CookFormat, TextureUse};
use helio_component::texture_assets::{
    claim_texture_group, needed_texture, release_texture_claim, texture_source_for_file,
    texture_source_values, LoadedTexture,
};
use helio_component::texture_groups::{cook_settings, note_stale_source, GroupValues};
use parking_lot::RwLock;
use pulsar_scenedb::{register_binding, AssetId, AssetView, Entity, SceneStore};

// A group a plugin would register: no size limit, loaded in one step.
inventory::submit! {
    helio_component::texture_groups::TextureGroupRegistration {
        origin: pulsar_plugins::engine_origin!(),
        id: "tests_resize_unlimited",
        label: "Test Resize Unlimited",
        default_for: &[],
        presets: [GroupValues {
            max_size: 0,
            min_resident_mip_size: 64,
            mip_bias: 0,
            coarse_size: 0,
            normal_format: helio_component::cooked_texture::NormalFormat::Bc7,
        }; 4],
    }
}

/// A component showing a texture: its binding keeps the loaded width.
#[derive(Clone, Copy, Debug, SceneStore)]
struct Showing {
    asset: AssetId,
    width: u32,
    binds: u64,
}

fn bind_showing(showing: &mut Showing, view: &AssetView) {
    if let Some(image) = view.payload::<LoadedTexture>() {
        showing.width = image.width;
    }
    showing.binds += 1;
}

/// An uncompressed 24-bit BMP of `size` x `size` (a row is a multiple of four
/// bytes when `size` is).
pub(crate) fn write_bmp(path: &std::path::Path, size: u32) {
    assert_eq!(size % 4, 0);
    let pixels = size * size * 3;
    let mut bytes = Vec::with_capacity(54 + pixels as usize);
    bytes.extend_from_slice(b"BM");
    bytes.extend_from_slice(&(54 + pixels).to_le_bytes());
    bytes.extend_from_slice(&[0; 4]);
    bytes.extend_from_slice(&54u32.to_le_bytes());
    bytes.extend_from_slice(&40u32.to_le_bytes());
    bytes.extend_from_slice(&size.to_le_bytes());
    bytes.extend_from_slice(&size.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&24u16.to_le_bytes());
    bytes.extend_from_slice(&[0; 4]);
    bytes.extend_from_slice(&pixels.to_le_bytes());
    bytes.extend_from_slice(&[0; 16]);
    for y in 0..size {
        for x in 0..size {
            bytes.extend_from_slice(&[(x / 9) as u8, (y / 9) as u8, 3]);
        }
    }
    std::fs::write(path, bytes).unwrap();
}

fn width_in(scene: &SharedScene, entity: Entity) -> u32 {
    scene.read().world.get::<Showing>(entity).unwrap().width
}

/// Pump until `entity` shows a texture `width` wide.
fn pump_until(scene: &SharedScene, entity: Entity, width: u32) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while width_in(scene, entity) != width {
        assert!(
            Instant::now() < deadline,
            "texture stayed {} wide, wanted {width}",
            width_in(scene, entity)
        );
        pump_assets(scene);
        std::thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn a_late_claim_upgrades_the_loaded_texture_and_a_released_one_shrinks_it() {
    register_binding::<Showing>("texture", bind_showing);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("late.bmp");
    write_bmp(&path, 2300);
    let source = texture_source_for_file(&path);

    // One texture, shown in two worlds (the editor's level and a preview).
    let id = needed_texture(&source, TextureUse::Data);
    let mut scenes: Vec<(SharedScene, Entity)> = Vec::new();
    for _ in 0..2 {
        let shared: SharedScene = Arc::new(RwLock::new(new_scene()));
        let entity = {
            let mut scene = shared.write();
            let entity = scene.world.spawn();
            scene.world.insert(
                entity,
                Showing {
                    asset: id,
                    width: 0,
                    binds: 0,
                },
            );
            entity
        };
        scenes.push((shared, entity));
    }
    for (shared, entity) in &scenes {
        pump_until_loaded(shared, *entity);
    }
    let held = width_in(&scenes[0].0, scenes[0].1);
    assert!(held < 2300, "the data group caps the first load ({held})");

    // A second component, in another group, claims it later. One resolution: one
    // source and one cook key, at the larger size.
    let before_claim = texture_source_values(&source);
    claim_texture_group(7, &source, TextureUse::Data, "tests_resize_unlimited");
    let upgraded = texture_source_values(&source);
    assert_eq!(upgraded.max_size, 0, "no limit is the largest");
    assert_eq!(
        cook_settings(upgraded.max_size, CookFormat::Bc7, TextureUse::Data),
        cook_settings(0, CookFormat::Bc7, TextureUse::Data),
        "one cook key, whoever asks"
    );
    // What the bound texture's registry notes when the loaded size no longer
    // matches (it needs a GPU scene to bind; `helio_component`'s own tests cover
    // that half).
    note_stale_source(&source);
    for (shared, entity) in &scenes {
        pump_until(shared, *entity, 2300);
    }

    // A second owner of the same group changes nothing; the group stays until
    // the last owner lets go, then the size falls back.
    claim_texture_group(8, &source, TextureUse::Data, "tests_resize_unlimited");
    release_texture_claim(7, &source, "tests_resize_unlimited");
    assert_eq!(
        texture_source_values(&source).max_size,
        0,
        "owner 8 still holds it"
    );
    release_texture_claim(8, &source, "tests_resize_unlimited");
    assert_eq!(
        texture_source_values(&source),
        before_claim,
        "back to the data group"
    );
    note_stale_source(&source);
    for (shared, entity) in &scenes {
        pump_until(shared, *entity, held);
    }
}

fn pump_until_loaded(scene: &SharedScene, entity: Entity) {
    let deadline = Instant::now() + Duration::from_secs(60);
    while width_in(scene, entity) == 0 || scene.read().world.asset_work_pending() {
        assert!(Instant::now() < deadline, "the texture did not load");
        pump_assets(scene);
        std::thread::sleep(Duration::from_millis(2));
    }
}
