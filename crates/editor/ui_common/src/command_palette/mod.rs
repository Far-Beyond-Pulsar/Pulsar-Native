//! Command Palette System
//!
//! A dynamic, extensible command palette system for Pulsar.
//!
//! ## Architecture
//!
//! The system consists of three main layers:
//!
//! 1. **PaletteManager** - Global registry that manages palette lifecycles
//! 2. **Palette** - Data container holding items with rebindable callbacks
//! 3. **GenericPalette** - UI rendering component (via PaletteViewDelegate)
//!
//! ## Usage Example
//!
//! Call this from an existing GPUI window. The example is compiled but
//! does not open a window when running documentation tests.
//!
//! ```no_run
//! use gpui::{App, AppContext as _, Entity, Window};
//! use ui::IconName;
//! use ui_common::command_palette::{GenericPalette, PaletteManager, PaletteViewDelegate};
//!
//! fn build_palette(
//!     window: &mut Window,
//!     cx: &mut App,
//! ) -> Result<Entity<GenericPalette<PaletteViewDelegate>>, String> {
//!     PaletteManager::init(cx);
//!     let (_, palette) = PaletteManager::register_palette("my_palette", window, cx);
//!
//!     let item_id = palette.update(cx, |palette, cx| {
//!         palette.add_item(
//!             "My Command",
//!             "Description of the command",
//!             IconName::Star,
//!             "Category",
//!             |_window, _cx| println!("Command executed"),
//!             cx,
//!         )
//!     });
//!
//!     palette.update(cx, |palette, cx| {
//!         palette.rebind_callback(
//!             item_id,
//!             |_window, _cx| println!("Updated command executed"),
//!             cx,
//!         )
//!     })?;
//!
//!     let delegate = PaletteViewDelegate::new(palette, cx);
//!     Ok(cx.new(|cx| GenericPalette::new(delegate, window, cx)))
//! }
//! ```
// Core palette traits
mod palette_trait;

// UI rendering component
pub mod generic_palette;

// New dynamic palette system
pub mod palette_data;
pub mod palette_delegate;
pub mod palette_manager;

// Public API exports
pub use generic_palette::GenericPalette;
pub use palette_data::{ItemId, Palette, PaletteItemData};
pub use palette_delegate::PaletteViewDelegate;
pub use palette_manager::{PaletteId, PaletteManager};
pub use palette_trait::{PaletteDelegate, PaletteItem};
