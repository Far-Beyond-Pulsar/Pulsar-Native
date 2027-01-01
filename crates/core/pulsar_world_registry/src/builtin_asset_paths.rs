//! The asset-path property types the engine's own components share. They have
//! no GPUI code, so `ui_common` registers their pickers.

crate::asset_path_type! {
    /// An image file, project-relative: what `helio_component::texture_assets` loads.
    pub TexturePath,
    editor = elsewhere,
    extensions = ["png", "jpg", "jpeg", "tga", "bmp", "gif", "webp"]
}

crate::asset_path_type! {
    /// A level file, project-relative.
    pub LevelPath,
    editor = elsewhere,
    extensions = ["level"]
}
