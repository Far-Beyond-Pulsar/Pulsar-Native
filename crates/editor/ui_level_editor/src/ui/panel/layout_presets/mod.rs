//! Named layouts of the level editor's panel column.
//!
//! A layout is the right dock as the dock itself describes it: its width,
//! whether it is open, the split between its groups and the panels in each.
//! Applying one rebuilds the dock from the live panels, so their scroll,
//! search and selection stay. The viewports, the game tab, a tool mode's left
//! dock and popped-out panels are left as they are.

#[cfg(test)]
mod arrange_tests;
pub(crate) mod store;

use std::collections::HashMap;
use std::sync::Arc;

use gpui::*;
use rust_i18n::t;
use ui::{
    dock::{DockItem, DockPlacement, PanelInfo, PanelState, PanelView},
    input::{InputState, TextInput},
    modal::ModalButtonProps,
    notification::Notification,
    ContextModal as _,
};

use super::LevelEditorPanel;
use crate::ui::actions::{ApplyLevelLayout, DeleteLevelLayout, ResetLevelLayout, SaveLevelLayout};

/// The panel column's width in the default layout.
const DEFAULT_WIDTH: f32 = 400.0;

/// A group of tabs naming `panels`, showing the first.
fn tabs_of(panels: &[&str]) -> PanelState {
    PanelState {
        panel_name: "TabPanel".into(),
        children: panels.iter().map(|name| leaf(name)).collect(),
        info: PanelInfo::tabs(0),
    }
}

fn leaf(name: &str) -> PanelState {
    PanelState {
        panel_name: name.to_string(),
        children: Vec::new(),
        info: PanelInfo::panel(serde_json::Value::Null),
    }
}

/// The hierarchy over the properties, world settings and regions tabs.
fn default_tree() -> PanelState {
    PanelState {
        panel_name: "StackPanel".into(),
        children: vec![
            tabs_of(&["hierarchy"]),
            tabs_of(&["properties", "world_settings", "regions"]),
        ],
        info: PanelInfo::stack(vec![px(150.0), px(550.0)], Axis::Vertical),
    }
}

fn names_in<'a>(node: &'a PanelState, out: &mut Vec<&'a str>) {
    if matches!(node.info, PanelInfo::Panel(_)) {
        out.push(&node.panel_name);
    }
    for child in &node.children {
        names_in(child, out);
    }
}

/// `tree` with each panel of `live` that it does not name added to its last
/// group, so that applying an older layout loses no panel.
fn with_missing(mut tree: PanelState, live: &[&str]) -> PanelState {
    let mut named = Vec::new();
    names_in(&tree, &mut named);
    let missing: Vec<PanelState> = live
        .iter()
        .filter(|name| !named.contains(name))
        .map(|name| leaf(name))
        .collect();
    if missing.is_empty() {
        return tree;
    }
    fn last_tabs(node: &mut PanelState) -> Option<&mut PanelState> {
        if matches!(node.info, PanelInfo::Tabs { .. }) {
            return Some(node);
        }
        node.children.iter_mut().rev().find_map(last_tabs)
    }
    match last_tabs(&mut tree) {
        Some(group) => group.children.extend(missing),
        None => {
            tree = PanelState {
                panel_name: "TabPanel".into(),
                children: missing,
                info: PanelInfo::tabs(0),
            }
        }
    }
    tree
}

/// The dock items for `node`, taking each panel it names out of `live`. A
/// panel that is not there, and a group left empty, are passed over.
fn build(
    node: &PanelState,
    live: &mut HashMap<&str, Arc<dyn PanelView>>,
    dock: &WeakEntity<ui::dock::DockArea>,
    window: &mut Window,
    cx: &mut App,
) -> Option<DockItem> {
    match &node.info {
        PanelInfo::Stack { sizes, .. } => {
            let axis = node.info.axis()?;
            let (mut items, mut kept) = (Vec::new(), Vec::new());
            for (ix, child) in node.children.iter().enumerate() {
                if let Some(item) = build(child, live, dock, window, cx) {
                    items.push(item);
                    kept.push(sizes.get(ix).copied().filter(|size| *size > px(0.0)));
                }
            }
            match items.len() {
                0 => None,
                1 => items.pop(),
                _ => Some(DockItem::split_with_sizes(
                    axis, items, kept, dock, window, cx,
                )),
            }
        }
        PanelInfo::Tabs { active_index } => {
            let panels: Vec<_> = node
                .children
                .iter()
                .filter_map(|child| live.remove(child.panel_name.as_str()))
                .collect();
            let active = (*active_index).min(panels.len().checked_sub(1)?);
            Some(DockItem::tabs(panels, Some(active), dock, window, cx))
        }
        PanelInfo::Panel(_) => {
            let panel = live.remove(node.panel_name.as_str())?;
            Some(DockItem::tabs(vec![panel], Some(0), dock, window, cx))
        }
        PanelInfo::Tiles { .. } => None,
    }
}

/// The default right dock for `panels`, and its width.
pub(super) fn default_dock(
    panels: &[Arc<dyn PanelView>],
    dock: &WeakEntity<ui::dock::DockArea>,
    window: &mut Window,
    cx: &mut App,
) -> (Option<DockItem>, Pixels) {
    let mut live: HashMap<&str, Arc<dyn PanelView>> = panels
        .iter()
        .map(|panel| (panel.panel_name(cx), panel.clone()))
        .collect();
    let item = build(&default_tree(), &mut live, dock, window, cx);
    (item, px(DEFAULT_WIDTH))
}

impl LevelEditorPanel {
    /// Rebuild the right dock as `tree` from the side panels that are in this
    /// window.
    fn arrange_side_panels(
        &mut self,
        tree: PanelState,
        width: Pixels,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(workspace) = self.workspace.clone() else {
            return;
        };
        // A popped-out panel stays in its window.
        let elsewhere: Vec<EntityId> = ui::dock::live_popouts(cx)
            .into_iter()
            .filter_map(|popout| popout.dock_area.upgrade())
            .flat_map(|area| area.read(cx).tab_panels(cx))
            .flat_map(|(_, tabs)| tabs.read(cx).all_panels())
            .map(|panel| panel.view().entity_id())
            .collect();
        let here: Vec<Arc<dyn PanelView>> = self
            .side_panels
            .iter()
            .filter(|panel| !elsewhere.contains(&panel.view().entity_id()))
            .cloned()
            .collect();
        let names: Vec<&str> = here.iter().map(|panel| panel.panel_name(cx)).collect();
        let tree = with_missing(tree, &names);
        let dock_area = workspace.read(cx).dock_area().clone();
        dock_area.update(cx, |area, cx| {
            area.set_zoomed_out(window, cx);
            // One dragged out of the column leaves where it went.
            for panel in &here {
                for placement in [
                    DockPlacement::Center,
                    DockPlacement::Left,
                    DockPlacement::Bottom,
                ] {
                    area.remove_panel(panel.clone(), placement, window, cx);
                }
            }
        });
        let mut live: HashMap<&str, Arc<dyn PanelView>> =
            names.into_iter().zip(here.iter().cloned()).collect();
        let weak = dock_area.downgrade();
        let Some(item) = build(&tree, &mut live, &weak, window, cx) else {
            return;
        };
        dock_area.update(cx, |area, cx| {
            area.set_right_dock(item, Some(width), open, window, cx);
        });
        cx.notify();
    }

    pub(super) fn on_reset_level_layout(
        &mut self,
        _: &ResetLevelLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.arrange_side_panels(default_tree(), px(DEFAULT_WIDTH), true, window, cx);
    }

    pub(super) fn on_apply_level_layout(
        &mut self,
        action: &ApplyLevelLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(layout) = store::get(&action.name) else {
            return;
        };
        let right = layout.right;
        self.arrange_side_panels(
            right.panel().clone(),
            right.size(),
            right.is_open(),
            window,
            cx,
        );
    }

    pub(super) fn on_delete_level_layout(
        &mut self,
        action: &DeleteLevelLayout,
        _: &mut Window,
        _: &mut Context<Self>,
    ) {
        store::delete(action.name.clone());
    }

    /// Ask for a name, then save the panel column as it is under it.
    pub(super) fn on_save_level_layout(
        &mut self,
        _: &SaveLevelLayout,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t!("LevelEditor.Layouts.Name").to_string())
        });
        let editor = cx.weak_entity();
        let field = input.clone();
        window.open_modal(cx, move |modal, _, _| {
            let (input, editor) = (field.clone(), editor.clone());
            modal
                .confirm()
                .width(px(360.))
                .title(t!("LevelEditor.Layouts.SaveTitle").to_string())
                .child(TextInput::new(&field))
                .button_props(
                    ModalButtonProps::default().ok_text(t!("LevelEditor.Layouts.Save").to_string()),
                )
                .on_ok(move |_, window, cx| {
                    let typed = input.read(cx).value().to_string();
                    let Some(name) = store::clean_name(&typed) else {
                        return false;
                    };
                    if store::is_full(&name) {
                        let message = t!("LevelEditor.Layouts.Full", count = store::MAX_LAYOUTS);
                        window.push_notification(Notification::warning(message.to_string()), cx);
                        return false;
                    }
                    let _ = editor.update(cx, |editor, cx| editor.save_layout_as(name, cx));
                    true
                })
        });
        input.update(cx, |input, cx| input.focus(window, cx));
    }

    fn save_layout_as(&mut self, name: String, cx: &mut Context<Self>) {
        let Some(workspace) = &self.workspace else {
            return;
        };
        let Some(right) = workspace.read(cx).dock_area().read(cx).dump(cx).right_dock else {
            return;
        };
        store::save(store::SavedLayout { name, right });
    }
}

#[cfg(test)]
mod tests {
    // Not `super::*`: its `gpui::*` has a `test` of its own.
    use super::{default_tree, names_in, tabs_of, with_missing};

    #[test]
    fn a_panel_a_layout_does_not_name_joins_its_last_group() {
        let tree = with_missing(tabs_of(&["hierarchy"]), &["hierarchy", "regions"]);
        let mut names = Vec::new();
        names_in(&tree, &mut names);
        assert_eq!(names, ["hierarchy", "regions"]);
    }

    #[test]
    fn the_default_layout_names_every_side_panel() {
        let all = ["hierarchy", "properties", "world_settings", "regions"];
        assert_eq!(with_missing(default_tree(), &all), default_tree());
    }
}
