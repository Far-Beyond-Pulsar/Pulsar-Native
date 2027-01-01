//! A texture whose image changes while the views measure how much of it they need.

use super::*;

/// An image saved again is another upload under the handle the materials hold.
/// What the views need of it goes on from what they needed before: a far one
/// does not stay sharp, and one that comes close gets the new image's detail.
#[test]
fn an_updated_texture_keeps_its_handle_and_goes_on_following_the_demand() {
    let _detail = crate::texture_detail::TEST_LOCK
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let Some(ctx) = context() else {
        eprintln!("no GPU adapter; skipping");
        return;
    };
    let _timers = FastTimers::new(60);
    let dir = tempfile::tempdir().expect("a folder for the images");
    let (id, before) = images(dir.path(), "update", 2, 512).remove(0);
    let (_, after) = images(dir.path(), "update", 2, 512).remove(1);
    let (scene, textures) = scene(&ctx);
    set_budget_mb(0);
    pin_detail_bias(0);
    let bind = |version: u64, image: &LoadedTexture| {
        let handle = resident_slot_staged(id, version, image, TextureUse::Color, &scene)
            .expect("the image binds");
        finish_uploads(&ctx, &textures);
        handle
    };
    // The views need level `needed` until the texture is `width` wide.
    let follow = |handle: u32, needed: u8, width: u32| {
        let deadline = crate::clock::Instant::now() + std::time::Duration::from_secs(10);
        while width_at(&textures, handle) != width {
            assert!(
                crate::clock::Instant::now() < deadline,
                "needed at level {needed} it stays {} wide, not {width}",
                width_at(&textures, handle)
            );
            crate::texture_demand::submit(&scene, &[demand_for(handle, needed)]);
            reconcile_detail_within(&scene, UNLIMITED);
            finish_uploads(&ctx, &textures);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };

    let handle = bind(1, &before);
    follow(handle, 6, 128);
    let old = textures.read().expect("the store").texture(handle).cloned();

    let updated = bind(2, &after);
    assert_eq!(updated, handle, "the materials keep the handle they hold");
    assert!(textures.read().expect("the store").is_live(handle));
    assert_ne!(
        textures.read().expect("the store").texture(handle).cloned(),
        old,
        "the old image is still what the handle reads"
    );
    // Still far away, then close.
    follow(handle, 6, 128);
    assert_eq!(first_level_of(&textures, handle), Some(2));
    follow(handle, 0, 512);
    assert_eq!(first_level_of(&textures, handle), Some(0));
}
