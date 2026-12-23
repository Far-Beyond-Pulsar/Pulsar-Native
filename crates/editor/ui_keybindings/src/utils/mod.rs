//! Keybinding data: the keybindings file, user overrides, the action registry, the
//! `KeybindingStore` and the view model.

pub mod file;
pub mod overrides;
pub mod registry;
pub mod store;
pub mod view_model;

pub use overrides::{Binding, Clash, ClashKind, Entry, Override};
pub use registry::ActionInfo;
pub use store::{
    KeybindingStore, ProjectKeybindings, apply_project_keybindings, read_project_keybindings,
};
pub use view_model::{ActionEntry, BindingView, Filter};

#[cfg(test)]
mod tests;
