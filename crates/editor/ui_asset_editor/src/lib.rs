//! The parts that the editors of asset files share, so that a plugin with an
//! asset editor needs no copy of them. What differs between editors (names,
//! titles, sizes, words) is passed in, and this crate knows no kind of asset.

pub mod document;
pub mod issue;
pub mod panel;
pub mod toolbar;

/// What [`dock_panel!`] expands to, so that a caller needs no imports for it.
#[doc(hidden)]
pub mod __private {
    pub use {gpui, ui};
}
