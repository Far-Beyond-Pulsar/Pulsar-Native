//! The editor's type and icon sizes: the values a panel names instead of
//! writing a number.
//!
//! Text has four sizes, and the theme's font size scales all of them:
//!
//! | Method | For |
//! |---|---|
//! | `text_xs` | dense rows, captions, status bars |
//! | `text_sm` | body text and controls |
//! | `text_base` | the title of a panel |
//! | `text_lg` | the title of a window or a dialog, and a figure to read at a glance |
//!
//! Titles are semibold and the selected item is medium; nothing is bold.
//! Icons scale with the text as well, so their sizes are [`Rems`]. The pixels
//! below are at the default font size of 14.

use gpui::{rems, Rems};

/// The face of numbers, paths, addresses and code.
pub use pulsar_reflection::prims::style::MONO;

/// An icon in a dense row, beside `text_xs`: 12 pixels.
pub const ICON_ROW: Rems = rems(12. / 14.);
/// An icon in a button or a field: 14 pixels.
pub const ICON_BUTTON: Rems = rems(1.);
/// An icon standing alone in a toolbar: 16 pixels.
pub const ICON_BAR: Rems = rems(16. / 14.);
/// The one icon of an empty panel or a dialog: 28 pixels.
pub const ICON_LARGE: Rems = rems(2.);
