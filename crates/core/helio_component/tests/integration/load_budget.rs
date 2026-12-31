//! Textures loading at once are held to the budget of the loads in flight.

use std::time::Duration;

use helio_component::cooked_texture::TextureUse;
use helio_component::texture_assets::{
    TEXTURE_ASSET_KIND, needed_texture, texture_source_for_file,
};
use pulsar_scenedb::{
    AssetId, AssetView, SceneStore, World, load_budget_use, register_binding, set_load_budget,
};

#[derive(Clone, Copy, Debug, SceneStore)]
struct Thing {
    asset: AssetId,
    bound: u32,
}

#[test]
fn texture_loads_in_flight_stay_within_the_budget() {
    const LIMIT: u64 = 8 << 20;
    let dir = tempfile::tempdir().unwrap();
    set_load_budget(Some(LIMIT));
    register_binding::<Thing>(TEXTURE_ASSET_KIND, |thing, view: &AssetView| {
        thing.bound = u32::from(view.complete);
    });
    let mut world = World::new();
    // Each takes more than 2 MiB in full: not all of them at once.
    let things: Vec<_> = (0..8)
        .map(|at| {
            let path = dir.path().join(format!("{at}.png"));
            image::RgbImage::new(512, 512).save(&path).unwrap();
            let asset = needed_texture(&texture_source_for_file(&path), TextureUse::Color);
            let entity = world.spawn();
            world.insert(entity, Thing { asset, bound: 0 });
            entity
        })
        .collect();
    assert!(world.resolve_assets_blocking(Duration::from_secs(60)));
    assert!(
        things
            .iter()
            .all(|e| world.get::<Thing>(*e).unwrap().bound == 1)
    );
    let used = load_budget_use();
    assert!(used.peak > 0 && used.peak <= LIMIT, "{used:?}");
    set_load_budget(None);
}
