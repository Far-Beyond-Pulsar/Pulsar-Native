//! Boilerplate shared by the dock panels of the asset editors.

use std::sync::Arc;

use gpui::*;
use ui::dock::{DockChannel, DockItem, PanelView};
use ui::workspace::Workspace;

/// Implement the dock traits for a panel struct that has a `focus_handle`
/// field: `dock_panel!(MyPanel, "unique-name", "Title");`.
///
/// `panel_name` is how a saved layout identifies the panel, so it must be
/// unique and never change.
#[macro_export]
macro_rules! dock_panel {
    ($ty:ty, $name:expr, $title:expr) => {
        const _: () = {
            use $crate::__private::{gpui, ui};

            impl gpui::EventEmitter<ui::dock::PanelEvent> for $ty {}

            impl gpui::Focusable for $ty {
                fn focus_handle(&self, _cx: &gpui::App) -> gpui::FocusHandle {
                    self.focus_handle.clone()
                }
            }

            impl ui::dock::Panel for $ty {
                fn panel_name(&self) -> &'static str {
                    $name
                }

                fn title(&self, _window: &gpui::Window, _cx: &gpui::App) -> gpui::AnyElement {
                    gpui::IntoElement::into_any_element($title)
                }
            }
        };
    };
}
pub use crate::dock_panel;

/// One dock: its panels and its size (width, or height for the bottom dock).
///
/// A dock holds one or more groups, laid out along `axis`; each group is its
/// own set of tabs.
pub struct Dock {
    pub groups: Vec<Vec<Arc<dyn PanelView>>>,
    pub size: f32,
    /// The way the groups are laid out: `Horizontal` puts them side by side,
    /// `Vertical` stacks them.
    pub axis: Axis,
    /// How wide (or high) each group starts; they share the room that is left
    /// equally. Empty gives every group the same.
    pub shares: Vec<f32>,
}

impl Dock {
    /// All `panels` as tabs of one group.
    pub fn new(size: f32, panels: Vec<Arc<dyn PanelView>>) -> Self {
        Self {
            groups: vec![panels],
            size,
            axis: Axis::Horizontal,
            shares: Vec::new(),
        }
    }

    /// Each group of tabs in `groups`, stacked top to bottom.
    pub fn stacked(size: f32, groups: Vec<Vec<Arc<dyn PanelView>>>) -> Self {
        Self {
            groups,
            size,
            axis: Axis::Vertical,
            shares: Vec::new(),
        }
    }

    /// Each group of tabs in `groups`, side by side.
    pub fn grouped(size: f32, groups: Vec<Vec<Arc<dyn PanelView>>>) -> Self {
        Self {
            groups,
            size,
            axis: Axis::Horizontal,
            shares: Vec::new(),
        }
    }

    /// Each of `panels` in its own group, side by side.
    pub fn side_by_side(size: f32, panels: Vec<Arc<dyn PanelView>>) -> Self {
        Self::grouped(size, panels.into_iter().map(|p| vec![p]).collect())
    }

    /// Start the groups at these widths.
    pub fn shares(mut self, shares: Vec<f32>) -> Self {
        self.shares = shares;
        self
    }
}

/// Where an editor's panels go.
pub struct Layout {
    pub center: Vec<Arc<dyn PanelView>>,
    pub left: Option<Dock>,
    pub right: Option<Dock>,
    pub bottom: Option<Dock>,
}

/// A workspace laid out as `layout`. `channel` keeps panels of different
/// editors from being dragged into each other.
pub fn build_workspace<V: 'static>(
    name: &'static str,
    channel: u32,
    layout: Layout,
    window: &mut Window,
    cx: &mut Context<V>,
) -> Entity<Workspace> {
    let workspace =
        cx.new(|cx| Workspace::new_with_channel(name, DockChannel(channel), window, cx));
    workspace.update(cx, |workspace, cx| {
        let area_weak = workspace.dock_area().downgrade();
        let tabs =
            |panels: Vec<Arc<dyn PanelView>>, window: &mut Window, cx: &mut Context<Workspace>| {
                DockItem::tabs(panels, Some(0), &area_weak, window, cx)
            };

        let center = tabs(layout.center, window, cx);
        let area_for_split = area_weak.clone();
        let dock_item = |dock: Dock, window: &mut Window, cx: &mut Context<Workspace>| {
            let (size, axis) = (dock.size, dock.axis);
            let mut groups: Vec<DockItem> = dock
                .groups
                .into_iter()
                .map(|g| tabs(g, window, cx))
                .collect();
            let item = if groups.len() == 1 {
                groups.remove(0)
            } else {
                let share = |i| dock.shares.get(i).copied().map(px);
                let sizes = (0..groups.len()).map(share).collect();
                DockItem::split_with_sizes(axis, groups, sizes, &area_for_split, window, cx)
            };
            (item, size)
        };
        let left = layout.left.map(|d| dock_item(d, window, cx));
        let right = layout.right.map(|d| dock_item(d, window, cx));
        let bottom = layout.bottom.map(|d| dock_item(d, window, cx));

        workspace.dock_area().update(cx, |area, cx| {
            area.set_center(center, window, cx);
            if let Some((item, size)) = left {
                area.set_left_dock(item, Some(px(size)), true, window, cx);
            }
            if let Some((item, size)) = right {
                area.set_right_dock(item, Some(px(size)), true, window, cx);
            }
            if let Some((item, size)) = bottom {
                area.set_bottom_dock(item, Some(px(size)), true, window, cx);
            }
        });
    });
    workspace
}

#[cfg(test)]
mod tests;
