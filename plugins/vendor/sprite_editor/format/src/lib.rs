//! The `.sprite` asset: what a sprite is, independent of any UI or renderer.
//!
//! A [`Sprite`] is a canvas with layers, frames, tags (named animations), slices
//! (regions, hit boxes, sockets, nine-slice borders) and a palette. Cels (one
//! layer on one frame) are canvas-sized straight-alpha RGBA buffers.
//!
//! - [`model`]: the document and its structural edits (layers, frames, tags).
//! - [`composite`]: blend modes and flattening a frame.
//! - [`raster`]: lines, shapes, brushes, flood fill, dithering, symmetry.
//! - [`selection`]: selection masks (rectangle, ellipse, lasso, magic wand).
//! - [`edit`]: whole-cel and whole-sprite edits (flip, rotate, resize, adjust).
//! - [`playback`]: which frame a tag shows at a time (shared by the editor's
//!   preview and the runtime animator component).
//! - [`io`]: the file, PNG/GIF/sheet import and export, the atlas description.
//! - [`palette`]: swatches and the shipped presets.

pub mod composite;
pub mod document;
pub mod edit;
pub mod history;
pub mod io;
pub mod model;
pub mod palette;
pub mod playback;
pub mod raster;
pub mod selection;
pub mod shared;
pub mod swatches;
pub mod timeline;
pub mod tools;
pub mod view;

pub use composite::{flatten, BlendMode};
pub use model::{Cel, Direction, Frame, Layer, Slice, SliceKind, Sprite, Tag};
pub use palette::Palette;
pub use selection::Mask;

/// The file extension of a sprite asset.
pub const EXTENSION: &str = "sprite";

/// The largest canvas side, in pixels.
pub const MAX_DIM: u32 = 8192;

/// The most pixels of the sheet with every frame: 512 MB of RGBA, which is
/// what the engine's image reader takes (the default limit of `image`). A game
/// could not load a larger one.
pub const MAX_SHEET_PIXELS: u32 = 512 * 1024 * 1024 / 4;

/// Failures reading, writing or editing a sprite.
#[derive(Debug, thiserror::Error)]
pub enum SpriteError {
    #[error("not a sprite file: {0}")]
    Format(String),
    #[error("image error: {0}")]
    Image(String),
    #[error("invalid edit: {0}")]
    Invalid(String),
    #[error(
        "the sheet with every frame would be {width} x {height} pixels, and the most a game can \
         load is {most} pixels: use fewer frames or a smaller canvas",
        most = MAX_SHEET_PIXELS
    )]
    SheetTooLarge { width: u64, height: u64 },
}

pub type Result<T> = std::result::Result<T, SpriteError>;

/// Straight-alpha RGBA.
pub type Rgba = [u8; 4];
