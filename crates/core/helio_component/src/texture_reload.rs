//! A changed image reloads its texture asset. Here and not in
//! `helio_textures` while this crate re-exports that one: the registration's
//! type is this crate's.

use helio_textures::texture_assets::texture_source_for_file;

inventory::submit! {
    crate::asset_component::AssetReloadRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: "textures",
        kind: ui_types_common::AssetKind::Texture,
        sources_for_file: |path| vec![texture_source_for_file(path)],
    }
}
