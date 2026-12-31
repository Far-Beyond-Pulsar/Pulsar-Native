//! A packaged game takes its textures as the package brought them: nothing is
//! decoded or compressed, and what the package lacks is cooked from the image.
//!
//! Its own test binary: the project path, the derived-data cache and the
//! preferred format are process-wide.

#![expect(clippy::disallowed_methods)]

use std::path::Path;

use engine_state::settings::{ConfigValue, NS_PROJECT};
use helio_component::cooked_texture::{CookFormat, TextureUse};
use helio_component::shipped_textures::{SHIPPED_TEXTURES_DIR, ShippedImage, plan};
use helio_component::texture_assets::{
    LoadedTexture, decode_image_file_for, set_preferred_cook_format,
};
use pulsar_scenedb::{derived_stats, set_derived_cache_dir};

fn write_png(path: &Path, width: u32, height: u32) {
    let image = image::RgbaImage::from_fn(width, height, |x, y| {
        image::Rgba([x as u8, (y * 3) as u8, (x ^ y) as u8, 255])
    });
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    image.save(path).unwrap();
}

#[test]
fn a_game_cooks_only_what_its_package_lacks() {
    let scratch = tempfile::tempdir().unwrap();
    let (project, game) = (scratch.path().join("project"), scratch.path().join("game"));
    let uses = [TextureUse::Color, TextureUse::Normal];
    set_preferred_cook_format(CookFormat::Bc7);
    let settings = engine_state::settings::global_config();
    pulsar_settings::register_all_settings(settings);

    // Packaging: no cache, so every file is made from the image.
    set_derived_cache_dir(None);
    std::fs::create_dir_all(game.join(SHIPPED_TEXTURES_DIR)).unwrap();
    // The second one's small version is no level of it, and has no whole blocks.
    let sizes = [("wall.png", 256, 256), ("sign.png", 400, 240)];
    for (name, width, height) in sizes {
        let source = project.join(name);
        write_png(&source, width, height);
        let shipped = game.join("assets").join(name);
        std::fs::copy(&source, &shipped).unwrap();
        let image = ShippedImage {
            id: format!("assets/{name}"),
            len: std::fs::metadata(&shipped).unwrap().len(),
        };
        let files = plan(&source, &image, &uses, &Default::default()).unwrap();
        // A file for each use, the opacity, and the small ones where needed.
        assert_eq!(files.len(), if name == "wall.png" { 3 } else { 5 });
        for file in files {
            let bytes = file.bytes().unwrap();
            assert_eq!(bytes, file.bytes().unwrap(), "the same bytes every time");
            std::fs::write(game.join(SHIPPED_TEXTURES_DIR).join(&file.name), bytes).unwrap();
        }
    }

    // The game, with an empty cache.
    engine_state::EngineContext::new().set_global();
    engine_state::set_project_path(game.display().to_string());
    set_derived_cache_dir(Some(scratch.path().join("cache")));
    for (name, width, height) in sizes {
        let path = game.join("assets").join(name);
        for usage in uses {
            let loaded = decode_image_file_for(&path, usage).unwrap();
            let shipped = loaded.cooked_for(CookFormat::Bc7, usage).unwrap();
            assert_eq!((shipped.width, shipped.height), (width, height));
            assert_eq!((shipped.format, shipped.usage), (CookFormat::Bc7, usage));
            // What the game would have made itself, outside its content.
            let own = decode_image_file_for(&project.join(name), usage).unwrap();
            assert_eq!(*shipped, *own.cooked_for(CookFormat::Bc7, usage).unwrap());
        }
        assert!(LoadedTexture::load(&path).unwrap().is_opaque());
    }
    // The four forms of the images outside the content, and nothing else.
    assert_eq!(derived_stats().misses, 4);

    // At the size of the small first version, too.
    let streaming = settings.owner_handle(NS_PROJECT, "streaming").unwrap();
    streaming
        .set("max_texture_size", ConfigValue::Int(128))
        .unwrap();
    for (name, size) in [("wall.png", (128, 128)), ("sign.png", (128, 77))] {
        for usage in uses {
            let path = game.join("assets").join(name);
            let loaded = decode_image_file_for(&path, usage).unwrap();
            assert_eq!((loaded.width, loaded.height), size);
        }
    }
    assert_eq!(derived_stats().misses, 4, "the small versions came too");
    streaming
        .set("max_texture_size", ConfigValue::Int(2048))
        .unwrap();

    // Another format is cooked from the image, and a damaged file is replaced.
    let wall = game.join("assets/wall.png");
    let loaded = LoadedTexture::load(&wall).unwrap();
    assert_eq!(
        loaded.cooked(CookFormat::Rgba8).unwrap().format,
        CookFormat::Rgba8
    );
    assert_eq!(derived_stats().misses, 5);
    drop(loaded);
    for file in std::fs::read_dir(game.join(SHIPPED_TEXTURES_DIR)).unwrap() {
        std::fs::write(file.unwrap().path(), b"damaged").unwrap();
    }
    let healed = LoadedTexture::load(&wall).unwrap();
    assert_eq!(healed.cooked(CookFormat::Bc7).unwrap().width, 256);
    assert_eq!(derived_stats().misses, 6);
}
