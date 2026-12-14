//! Any editor panel as a VR panel.
//!
//! An editor, or a plugin's editor, makes a panel available in VR by passing
//! its content through [`exportable`] when it renders, naming it with a
//! [`PanelKind`]:
//!
//! ```ignore
//! const CURVES: PanelKind = PanelKind::new("my_plugin.curves", "Curves");
//!
//! fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
//!     let content = self.render_content(window, cx);
//!     ui_vr::panels::exportable(CURVES, content, window, cx)
//! }
//! ```
//!
//! The panel stays where it is docked and renders as it always does. While VR
//! holds a [`PanelSurface`] for it, the UI framework also copies its pixels
//! into a texture after each frame (`gpui::TextureExport`); a panel nothing
//! asks for is not wrapped at all. A panel that is not on screen (its tab is
//! behind another) is not copied.
//!
//! Sending pointer events to [`PanelSurface::window`] at positions inside
//! [`gpui::TextureExport::window_bounds`] reaches the panel as the mouse
//! would.
//!
//! The list of panels is a global of the UI framework's `App`, not a `static`
//! here: a plugin's library has statics of its own, and its panels must reach
//! the same list as the editor's.

use std::sync::{Arc, Mutex, Weak};

use gpui::{AnyElement, AnyWindowHandle, App, Global, IntoElement, TextureExport, Window};

/// Where a panel is put when VR first shows it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Placement {
    #[default]
    Off,
    /// In the off hand's dock.
    Hand,
    Floating,
    /// Held at the bottom centre of the view, wherever the head turns.
    View,
}

/// A panel VR can show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PanelKind {
    /// Stable and unique, prefixed by its owner: `level_editor.hierarchy`.
    pub id: &'static str,
    pub title: &'static str,
    pub placement: Placement,
}

impl PanelKind {
    /// A panel that starts out of VR until the user places it.
    pub const fn new(id: &'static str, title: &'static str) -> Self {
        Self {
            id,
            title,
            placement: Placement::Off,
        }
    }

    pub const fn placed(mut self, placement: Placement) -> Self {
        self.placement = placement;
        self
    }
}

/// The editor's content drawer. The editor window docks it, exportable, while
/// VR asks for it ([`is_wanted`]).
pub const CONTENT_DRAWER: PanelKind = PanelKind::new("editor.content_drawer", "Content Drawer");

struct Shared {
    export: TextureExport,
    /// The window that last drew the panel.
    window: Mutex<Option<AnyWindowHandle>>,
}

/// A request for a panel's texture. The panel is exported while any is held.
#[derive(Clone)]
pub struct PanelSurface(Arc<Shared>);

impl PanelSurface {
    pub fn export(&self) -> &TextureExport {
        &self.0.export
    }

    /// The window the panel is in, once it has been drawn there.
    pub fn window(&self) -> Option<AnyWindowHandle> {
        self.0.window.lock().ok().and_then(|window| *window)
    }
}

struct Entry {
    kind: PanelKind,
    held: Weak<Shared>,
}

/// Every panel drawn this session, in the order first drawn. Only grows, so a
/// panel's place in it names it for as long as the editor runs.
#[derive(Default)]
struct Registry(Vec<Entry>);

impl Registry {
    fn entry(&mut self, kind: PanelKind) -> &mut Entry {
        let at = match self.0.iter().position(|entry| entry.kind.id == kind.id) {
            Some(at) => at,
            None => {
                self.0.push(Entry {
                    kind,
                    held: Weak::new(),
                });
                self.0.len() - 1
            }
        };
        &mut self.0[at]
    }
}

impl Global for Registry {}

/// The panels VR can show: each one drawn so far, in a stable order.
pub fn known(cx: &App) -> Vec<PanelKind> {
    cx.try_global::<Registry>()
        .map_or_else(Vec::new, |registry| {
            registry.0.iter().map(|entry| entry.kind).collect()
        })
}

/// List `kind` as a panel VR can show, before it is first drawn: for one that
/// is only drawn while VR asks for it.
pub fn declare(kind: PanelKind, cx: &mut App) {
    // Called from a render: the global is written only the first time, as a
    // write tells whatever watches globals that one changed.
    if !known(cx).iter().any(|known| known.id == kind.id) {
        cx.default_global::<Registry>().entry(kind);
    }
}

/// Whether VR asks for `kind` now. A panel that is not otherwise on screen is
/// to be drawn then; the windows are refreshed when the answer changes.
pub fn is_wanted(kind: PanelKind, cx: &App) -> bool {
    cx.try_global::<Registry>().is_some_and(|registry| {
        registry
            .0
            .iter()
            .any(|entry| entry.kind.id == kind.id && entry.held.strong_count() > 0)
    })
}

/// Ask for `kind`'s texture. It arrives once the panel is drawn on screen.
pub fn request(kind: PanelKind, cx: &mut App) -> PanelSurface {
    let entry = cx.default_global::<Registry>().entry(kind);
    let (surface, new) = match entry.held.upgrade() {
        Some(shared) => (PanelSurface(shared), false),
        None => {
            let shared = Arc::new(Shared {
                export: TextureExport::new(),
                window: Mutex::new(None),
            });
            entry.held = Arc::downgrade(&shared);
            (PanelSurface(shared), true)
        }
    };
    if new {
        // The panel may be a cached view: it has to render once more to be
        // wrapped.
        cx.refresh_windows();
    }
    surface
}

/// `content`, the whole of the panel `kind`, exported while VR asks for it.
pub fn exportable(
    kind: PanelKind,
    content: impl IntoElement,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let held = cx.default_global::<Registry>().entry(kind).held.upgrade();
    match held {
        Some(shared) => {
            if let Ok(mut at) = shared.window.lock() {
                *at = Some(window.window_handle());
            }
            shared.export.wrap(content).into_any_element()
        }
        None => content.into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panel_is_listed_once_and_keeps_its_place() {
        let mut registry = Registry::default();
        let first = PanelKind::new("test.first", "First");
        let second = PanelKind::new("test.second", "Second").placed(Placement::Floating);
        registry.entry(first);
        registry.entry(second);
        registry.entry(first);
        let ids: Vec<&str> = registry.0.iter().map(|entry| entry.kind.id).collect();
        assert_eq!(ids, ["test.first", "test.second"]);
        assert_eq!(registry.0[1].kind.placement, Placement::Floating);
    }
}
