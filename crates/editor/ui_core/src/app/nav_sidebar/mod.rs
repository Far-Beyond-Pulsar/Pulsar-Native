//! Unified left sidebar (prototype).
//!
//! With `editor.navigation.unified_sidebar` on, the centre tab strip is hidden
//! and a sidebar on the left lists the open editors and the project's content:
//!
//! - **Activity bar.** On the far left, VS Code style: one icon per section —
//!   Files (the editors and content panes below), Extensions (the plugin
//!   manager) and Tasks (the editor tasks list) — plus the agent chat toggle
//!   that moved here from the footer. A section's view replaces the panes in
//!   the drawer, which widens for it; the selected section is saved with the
//!   project's layout. With this mode on the bottom file drawer goes away:
//!   its toggles leave the footer and the content tree offers no "open in
//!   file drawer" actions.
//! - **Rail.** By default only a thin column of icons shows, one per open
//!   editor, so the viewport keeps its width.
//! - **Drawer.** Hovering the rail opens the full sidebar *over* the editor
//!   (the viewport does not move). `editor.navigation.sidebar_pinned` keeps it
//!   open beside the editor instead.
//! - **Panes.** The drawer stacks its sections as panes, like VS Code's side
//!   bar ([`panes`]): each has a header that collapses it and a body that
//!   scrolls on its own with a scrollbar, and the border between two open
//!   panes drags to share the height. Another section is one more
//!   [`panes::PaneKind`].
//! - **Editors.** Tabs the user pinned come first, then groups the user made
//!   and named, then the rest grouped by editor kind. Groups collapse. A
//!   pinned or grouped file stays listed after its tab closes and reopens in
//!   one click. Rows drag like tabs: onto the editor to split it, or onto a
//!   group's header to move the tab there.
//! - **Content.** The project's `Content` folder tree (or the project folder),
//!   with the files in each expanded folder. Double-clicking a file,
//!   or a folder-based asset such as a blueprint class, opens it in its
//!   editor; double-clicking any other folder lists it in the bottom file
//!   drawer. The icon at a hovered row's end does the same for one click:
//!   "Reveal in file drawer" lists a file's folder with the file selected,
//!   "Open in file drawer" lists a folder. The right-click menu has both, and
//!   renames, deletes, cuts, copies and pastes, through the file drawer's
//!   operations and clipboard. With the mode on there is no file drawer: the
//!   reveal icons and those two menu entries do not exist, and a plain folder
//!   only expands.
//!
//! The sidebar is its own entity, [`NavSidebar`]: hovering, expanding a
//! folder, selecting a row or renaming notify the sidebar, not [`PulsarApp`].
//! Only what changes the editor (choosing or closing a tab, opening a file,
//! showing the file drawer) goes through [`PulsarApp`]. The hover drawer is a
//! second, small view ([`NavSidebarOverlay`]) drawn over the editor.
//!
//! The sidebar is drawn as a `.cached()` view, so redrawing the editor replays
//! it rather than rebuilding it.
//!
//! Pins, the user's groups, collapsed groups, expanded folders and the panes'
//! sizes and collapsed state are saved with the project's layout. [`model`] holds that state and the ordering
//! rules; this module connects it to the dock and the file drawer, [`render`]
//! draws the editors and [`content`] the content tree.

mod content;
mod content_list;
pub(crate) mod model;
pub(crate) mod panes;
mod render;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use engine_state::settings::{global_config, ConfigValue, GlobalSettings, NS_EDITOR};
use gpui::{AppContext as _, Context, Entity, Subscription, Task, WeakEntity, Window};
use sha2::{Digest as _, Sha256};
use ui::dock::{DockPlacement, DragPanel, PanelView, TabPanel};
use ui::input::{InputEvent, InputState};
use ui_file_manager::FileManagerDrawer;

use self::model::{
    HoverAction, HoverState, SidebarModel, SidebarSection, SidebarTab, TabKey, HOVER_CLOSE_DELAY,
};
use self::panes::PaneKind;
use super::PulsarApp;

pub(crate) use self::render::{decorate_horizontal_tab_preview, NavSidebarOverlay};

const OWNER: &str = "navigation";

pub(crate) fn preview_path(project: &Path, key: &TabKey) -> Option<PathBuf> {
    let identity = serde_json::to_vec(key).ok()?;
    let digest = Sha256::digest(identity);
    let name = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    Some(
        project
            .join(".pulsar")
            .join("tab_previews")
            .join(format!("{name}.png")),
    )
}

fn setting(key: &str) -> bool {
    global_config()
        .get(NS_EDITOR, OWNER, key)
        .ok()
        .and_then(|value| value.as_bool().ok())
        .unwrap_or(false)
}

fn persist_setting(key: &str, value: bool) {
    let Some(handle) = global_config().owner_handle(NS_EDITOR, OWNER) else {
        return;
    };
    if let Err(error) = handle.set(key, ConfigValue::Bool(value)) {
        tracing::warn!(%error, key, "could not update the navigation setting");
        return;
    }
    if let Err(error) = GlobalSettings::new().save_owner_keys(OWNER, &[key]) {
        tracing::warn!(%error, key, "could not save the navigation setting");
    }
}

/// The sidebar replaces the tab strip.
pub(crate) fn enabled() -> bool {
    setting("unified_sidebar")
}

/// The sidebar stays open beside the editor rather than opening on hover.
pub(crate) fn pinned_open() -> bool {
    setting("sidebar_pinned")
}

/// The left sidebar: its state, and the actions its rows take.
pub struct NavSidebar {
    app: WeakEntity<PulsarApp>,
    drawer: Entity<FileManagerDrawer>,
    /// The shared-session badges of the content rows drawn.
    sync_badges: Option<ui_file_manager::SyncBadges>,
    project_path: Option<PathBuf>,
    pub(crate) model: SidebarModel,
    pub(crate) hover: HoverState,
    close_task: Option<Task<()>>,
    /// The group whose name is being edited, and its text field.
    renaming: Option<(u32, Entity<InputState>)>,
    _rename_events: Option<Subscription>,
    /// The content-tree row last clicked.
    selected: Option<PathBuf>,
    /// The content-tree file or folder being renamed, and its text field.
    renaming_path: Option<(PathBuf, Entity<InputState>)>,
    _path_rename_events: Option<Subscription>,
    /// Each pane's scrolling and the height its body last had.
    pane_views: std::collections::HashMap<PaneKind, PaneView>,
    /// The pane border being dragged.
    border_drag: Option<BorderDrag>,
    /// The drawer's right edge being dragged to resize it.
    width_drag: Option<WidthDrag>,
    /// The content tree's rows, rebuilt when `content_key` changes.
    content_list: std::rc::Rc<content_list::ContentList>,
    /// The top row of the content tree, which is not part of the list.
    content_root_row: Option<model::FolderRow>,
    /// `(expanded folders, drawer content)` revisions `content_list` was built at.
    content_key: Option<(u64, u64)>,
    /// A revealed file to scroll to once its folder has been read.
    pending_content_reveal: Option<PathBuf>,
    /// The Extensions pane's view, made the first time its section opens.
    extensions_view: Option<Entity<ui_plugin_manager::PluginManagerWindow>>,
    /// The Agents pane's view (the agent chat panel), made on first open.
    agents_view: Option<Entity<crate::app::agent_chat_panel::AgentChatPanel>>,
    /// The Tasks pane's view, made the first time its section opens (from the
    /// tool that provides one, `ui_common::editor_tools::tasks_view`).
    tasks_view: Option<gpui::AnyView>,
    /// The editors pane's rows, set each time the drawer is drawn.
    editor_list: std::rc::Rc<render::EditorList>,
    previews: HashMap<TabKey, Arc<gpui::RenderImage>>,
    preview_hover_key: Option<TabKey>,
    preview_hover_ready: bool,
    preview_hover_task: Option<Task<()>>,
    /// How many times it has rendered, for tests that check it replays.
    #[cfg(test)]
    pub(crate) renders: usize,
}

/// What a pane keeps between renders.
pub(crate) struct PaneView {
    pub scroll: gpui::UniformListScrollHandle,
    pub scrollbar: ui::scroll::ScrollbarState,
    /// The body's height when it was last drawn, for dragging a border.
    pub height: std::rc::Rc<std::cell::Cell<f32>>,
}

/// A pane border being dragged: the two open panes it moves between, and
/// what they were when the drag started.
struct BorderDrag {
    panes: (usize, usize),
    start_y: gpui::Pixels,
    heights: (f32, f32),
    weights: (f32, f32),
}

/// The drawer's right edge being dragged to resize it: where the pointer
/// started and what the drawer was worth then.
struct WidthDrag {
    start_x: gpui::Pixels,
    start_width: f32,
}

/// The drawer edge's drag value. Once a drag of this type is active, gpui
/// delivers every mouse move to the handle's `on_drag_move` — inside or
/// outside it — which is what lets the width follow the pointer over the
/// editor. Its preview renders nothing.
#[derive(Clone)]
pub(crate) struct DragResizeDrawer;

impl gpui::Render for DragResizeDrawer {
    fn render(
        &mut self,
        _: &mut gpui::Window,
        _: &mut gpui::Context<Self>,
    ) -> impl gpui::IntoElement {
        gpui::Empty
    }
}

impl NavSidebar {
    pub(crate) fn new(
        app: WeakEntity<PulsarApp>,
        drawer: Entity<FileManagerDrawer>,
        project_path: Option<PathBuf>,
    ) -> Self {
        Self {
            app,
            drawer,
            project_path,
            model: SidebarModel::default(),
            hover: HoverState::default(),
            sync_badges: None,
            close_task: None,
            renaming: None,
            _rename_events: None,
            selected: None,
            renaming_path: None,
            _path_rename_events: None,
            pane_views: PaneKind::ALL
                .into_iter()
                .map(|kind| {
                    let view = PaneView {
                        scroll: gpui::UniformListScrollHandle::new(),
                        scrollbar: Default::default(),
                        height: Default::default(),
                    };
                    (kind, view)
                })
                .collect(),
            border_drag: None,
            width_drag: None,
            content_list: Default::default(),
            content_root_row: None,
            content_key: None,
            pending_content_reveal: None,
            extensions_view: None,
            agents_view: None,
            tasks_view: None,
            editor_list: Default::default(),
            previews: HashMap::new(),
            preview_hover_key: None,
            preview_hover_ready: false,
            preview_hover_task: None,
            #[cfg(test)]
            renders: 0,
        }
    }

    pub(crate) fn store_preview(
        &mut self,
        key: TabKey,
        image: Arc<gpui::RenderImage>,
        cx: &mut Context<Self>,
    ) {
        if self.previews.len() >= 64 && !self.previews.contains_key(&key) {
            if let Some(evict) = self.previews.keys().next().cloned() {
                self.previews.remove(&evict);
            }
        }
        self.previews.insert(key.clone(), image);
        cx.notify();
    }

    pub(crate) fn preview_area_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        if hovered {
            return;
        }

        self.preview_hover_key = None;
        self.preview_hover_ready = false;
        self.preview_hover_task = None;
        cx.notify();
    }

    pub(crate) fn hover_preview(&mut self, key: TabKey, hovered: bool, cx: &mut Context<Self>) {
        if !hovered {
            if self.preview_hover_key.as_ref() == Some(&key) {
                self.preview_hover_key = None;
                self.preview_hover_task = None;
                cx.notify();
            }
            return;
        }

        if self.preview_hover_key.as_ref() == Some(&key) {
            return;
        }
        self.preview_hover_key = Some(key.clone());
        self.preview_hover_task = None;
        if self.preview_hover_ready && self.previews.contains_key(&key) {
            cx.notify();
            return;
        }
        let cached = self.previews.contains_key(&key);
        if cached {
            cx.notify();
        }
        let wait_for_hover = !self.preview_hover_ready;
        let path = self
            .project_path
            .as_deref()
            .and_then(|project| preview_path(project, &key));
        self.preview_hover_task = Some(cx.spawn(async move |sidebar, cx| {
            let loaded = if cached {
                None
            } else if let Some(path) = path {
                cx.background_spawn(
                    async move { image::open(path).ok().map(|image| image.to_rgba8()) },
                )
                .await
            } else {
                None
            };
            let _ = sidebar.update(cx, |sidebar, cx| {
                if sidebar.preview_hover_key.as_ref() != Some(&key) {
                    return;
                }
                if let Some(image) = loaded {
                    let frame = image::Frame::new(image);
                    sidebar.store_preview(
                        key.clone(),
                        Arc::new(gpui::RenderImage::new([frame])),
                        cx,
                    );
                }
                if sidebar.previews.contains_key(&key) {
                    cx.notify();
                }
            });
            if wait_for_hover {
                cx.background_executor()
                    .timer(Duration::from_millis(1200))
                    .await;
                let _ = sidebar.update(cx, |sidebar, cx| {
                    if sidebar.preview_hover_key.as_ref() == Some(&key) {
                        sidebar.preview_hover_ready = true;
                        cx.notify();
                    }
                });
            }
        }));
    }

    pub(crate) fn preview_for(&self, key: &TabKey) -> Option<Arc<gpui::RenderImage>> {
        self.previews.get(key).cloned()
    }

    /// Redraw when the project's folders or files change on disk, so the
    /// content tree stays current without anything else notifying the sidebar.
    pub(crate) fn observe_drawer(&mut self, cx: &mut Context<Self>) {
        self.sync_badges = Some(ui_file_manager::SyncBadges::new(cx));
        let drawer = self.drawer.clone();
        cx.observe(&drawer, |sidebar, drawer, cx| {
            let revision = drawer.read(cx).content_revision();
            if sidebar.content_key.map(|(_, drawer)| drawer) != Some(revision) {
                cx.notify();
            }
        })
        .detach();
    }

    /// The text field of the group being renamed, when it is `id`.
    pub(crate) fn rename_field(&self, id: u32) -> Option<&Entity<InputState>> {
        self.renaming
            .as_ref()
            .filter(|(renaming, _)| *renaming == id)
            .map(|(_, field)| field)
    }

    /// Ask the editor to save its layout soon, which includes this sidebar.
    fn save_layout(&self, cx: &mut Context<Self>) {
        _ = self.app.update(cx, |app, cx| app.schedule_layout_save(cx));
    }

    fn apply_hover(&mut self, action: HoverAction, cx: &mut Context<Self>) {
        match action {
            HoverAction::None => return,
            HoverAction::KeepOpen => self.close_task = None,
            HoverAction::CloseLater => {
                self.close_task = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(HOVER_CLOSE_DELAY).await;
                    _ = this.update(cx, |sidebar, cx| {
                        if sidebar.hover.close_if_unhovered() {
                            cx.notify();
                        }
                    });
                }));
            }
        }
        cx.notify();
    }

    pub(crate) fn hover_rail(&mut self, hovered: bool, cx: &mut Context<Self>) {
        let action = self.hover.set_rail(hovered);
        self.apply_hover(action, cx);
    }

    pub(crate) fn hover_drawer(&mut self, hovered: bool, cx: &mut Context<Self>) {
        let action = self.hover.set_drawer(hovered);
        self.apply_hover(action, cx);
    }

    pub(crate) fn pane_view(&self, kind: PaneKind) -> &PaneView {
        &self.pane_views[&kind]
    }

    /// Collapse or expand a pane.
    pub(crate) fn toggle_pane(&mut self, kind: PaneKind, cx: &mut Context<Self>) {
        self.model.panes.toggle(kind);
        self.save_layout(cx);
        cx.notify();
    }

    /// Start dragging the border between open panes `above` and `below`.
    pub(crate) fn start_border_drag(
        &mut self,
        (above, below): (usize, usize),
        y: gpui::Pixels,
        cx: &mut Context<Self>,
    ) {
        let panes = self.model.panes.panes();
        let height = |index: usize| self.pane_views[&panes[index].kind].height.get();
        self.border_drag = Some(BorderDrag {
            panes: (above, below),
            start_y: y,
            heights: (height(above), height(below)),
            weights: (panes[above].weight, panes[below].weight),
        });
        // The pointer may leave the hover drawer while dragging.
        self.hold_open(true, cx);
        cx.notify();
    }

    pub(crate) fn drag_border(&mut self, y: gpui::Pixels, cx: &mut Context<Self>) {
        let Some(drag) = &self.border_drag else {
            return;
        };
        let delta = f32::from(y - drag.start_y);
        self.model
            .panes
            .resize(drag.panes, drag.heights, drag.weights, delta);
        cx.notify();
    }

    pub(crate) fn end_border_drag(&mut self, cx: &mut Context<Self>) {
        if self.border_drag.take().is_some() {
            self.hold_open(false, cx);
            self.save_layout(cx);
            cx.notify();
        }
    }

    pub(crate) fn is_dragging_border(&self, index: usize) -> bool {
        self.border_drag
            .as_ref()
            .is_some_and(|drag| drag.panes.0 <= index && index < drag.panes.1)
    }

    /// Start dragging the drawer's right edge to resize it.
    pub(crate) fn start_width_drag(&mut self, x: gpui::Pixels, cx: &mut Context<Self>) {
        self.width_drag = Some(WidthDrag {
            start_x: x,
            start_width: self.drawer_width(),
        });
        // The pointer may leave the hover drawer while dragging.
        self.hold_open(true, cx);
        cx.notify();
    }

    pub(crate) fn drag_width(&mut self, x: gpui::Pixels, cx: &mut Context<Self>) {
        let Some(drag) = &self.width_drag else {
            return;
        };
        let delta = f32::from(x - drag.start_x);
        // A press without movement must not pin the section's default width.
        if delta == 0. && self.model.drawer_width.is_none() {
            return;
        }
        let width =
            (drag.start_width + delta).clamp(render::MIN_DRAWER_WIDTH, render::MAX_DRAWER_WIDTH);
        if self.model.drawer_width != Some(width) {
            self.model.drawer_width = Some(width);
            cx.notify();
            // The drawer's width changed, so the editor beside it moves.
            _ = self.app.update(cx, |_, cx| cx.notify());
        }
    }

    pub(crate) fn end_width_drag(&mut self, cx: &mut Context<Self>) {
        if self.width_drag.take().is_some() {
            self.hold_open(false, cx);
            self.save_layout(cx);
            cx.notify();
        }
    }

    /// Keep the hover drawer open while a menu opened from it is up.
    pub(crate) fn hold_open(&mut self, held: bool, cx: &mut Context<Self>) {
        let action = self.hover.set_held(held);
        self.apply_hover(action, cx);
    }

    /// Close the hover drawer, unless it is kept open.
    pub(crate) fn close_hover(&mut self, cx: &mut Context<Self>) {
        if !pinned_open() && self.hover.is_open() {
            self.hover.close();
            cx.notify();
        }
    }

    /// Show the tab a row stands for, reopening a closed pinned file.
    pub(crate) fn activate_tab(
        &mut self,
        tab: &SidebarTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let tab = tab.clone();
        _ = self
            .app
            .update(cx, |app, cx| app.activate_sidebar_tab(&tab, window, cx));
        self.close_hover(cx);
    }

    /// Close an open tab. The last tab stays, as it does in the tab strip.
    pub(crate) fn close_tab(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        _ = self
            .app
            .update(cx, |app, cx| app.close_sidebar_tab(index, window, cx));
    }

    pub(crate) fn toggle_pin(&mut self, key: &TabKey, cx: &mut Context<Self>) {
        self.model.toggle_pin(key);
        self.save_layout(cx);
        cx.notify();
    }

    /// A tab dropped on a section's header: into that user group, back to its
    /// editor-kind group, or pinned.
    pub(crate) fn drop_on_section(
        &mut self,
        section: &model::SectionId,
        drag: &DragPanel,
        cx: &mut Context<Self>,
    ) {
        let panel = drag.panel();
        let file = panel.panel_file_path(cx);
        let key = TabKey::of(panel.panel_name(cx), file.as_deref());
        match section {
            model::SectionId::Custom(id) => self.model.move_to_group(&key, Some(*id)),
            model::SectionId::Group(_) => self.model.move_to_group(&key, None),
            model::SectionId::Pinned => {
                if !self.model.is_pinned(&key) {
                    self.model.toggle_pin(&key);
                }
            }
        }
        self.save_layout(cx);
        cx.notify();
    }

    /// Put a tab in a user group, or with `None` back in its editor-kind group.
    pub(crate) fn move_tab(&mut self, key: &TabKey, to: Option<u32>, cx: &mut Context<Self>) {
        self.model.move_to_group(key, to);
        self.save_layout(cx);
        cx.notify();
    }

    /// Make a group, holding `first` if given, and start naming it.
    pub(crate) fn new_group(
        &mut self,
        first: Option<TabKey>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.model.create_group(self.model.next_group_name());
        if let Some(key) = first {
            self.model.move_to_group(&key, Some(id));
        }
        self.save_layout(cx);
        self.start_group_rename(id, window, cx);
    }

    /// Edit a group's name in place; Enter or leaving the field keeps it.
    pub(crate) fn start_group_rename(
        &mut self,
        id: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(name) = self.model.group(id).map(|g| g.name.clone()) else {
            return;
        };
        let field = cx.new(|cx| InputState::new(window, cx).default_value(name));
        field.update(cx, |field, cx| field.focus(window, cx));
        self._rename_events = Some(cx.subscribe(&field, |sidebar, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                sidebar.finish_group_rename(cx);
            }
        }));
        self.renaming = Some((id, field));
        cx.notify();
    }

    fn finish_group_rename(&mut self, cx: &mut Context<Self>) {
        let Some((id, field)) = self.renaming.take() else {
            return;
        };
        self._rename_events = None;
        let name = field.read(cx).value();
        self.model.rename_group(id, &name);
        self.save_layout(cx);
        cx.notify();
    }

    /// Remove a user group; its tabs go back to their editor-kind groups.
    pub(crate) fn delete_group(&mut self, id: u32, cx: &mut Context<Self>) {
        if self
            .renaming
            .as_ref()
            .is_some_and(|(renaming, _)| *renaming == id)
        {
            self.renaming = None;
            self._rename_events = None;
        }
        self.model.delete_group(id);
        self.save_layout(cx);
        cx.notify();
    }

    pub(crate) fn toggle_section(&mut self, id: &model::SectionId, cx: &mut Context<Self>) {
        self.model.toggle_section(id);
        self.save_layout(cx);
        cx.notify();
    }

    pub(crate) fn set_pinned_open(&mut self, pinned: bool, cx: &mut Context<Self>) {
        persist_setting("sidebar_pinned", pinned);
        if !pinned {
            self.hover.close();
        }
        cx.notify();
        // The sidebar's width changed, so the editor beside it moves.
        _ = self.app.update(cx, |_, cx| cx.notify());
    }

    // ---- Activity bar sections -----------------------------------------

    /// The drawer sits beside the editor rather than opening on hover: kept
    /// open, or showing a section whose view is not the editors and content.
    pub(crate) fn drawer_inline(&self) -> bool {
        pinned_open() || !self.model.section.is_files()
    }

    /// The sidebar's total width: the activity bar plus its rail or drawer.
    pub(crate) fn total_width(&self) -> f32 {
        render::ACTIVITY_WIDTH
            + if self.drawer_inline() {
                self.drawer_width()
            } else {
                render::RAIL_WIDTH
            }
    }

    /// The drawer's width: the one the user dragged it to, or the section's
    /// default — the wide one for an embedded section's view.
    pub(crate) fn drawer_width(&self) -> f32 {
        let default = if self.model.section.is_files() {
            render::DRAWER_WIDTH
        } else {
            render::WIDE_DRAWER_WIDTH
        };
        self.model
            .drawer_width
            .unwrap_or(default)
            .clamp(render::MIN_DRAWER_WIDTH, render::MAX_DRAWER_WIDTH)
    }

    /// The activity bar picked a section: the drawer shows its view. Clicking
    /// the Files icon while it is already selected toggles the pinned drawer,
    /// as VS Code's explorer icon does.
    pub(crate) fn select_section(&mut self, section: SidebarSection, cx: &mut Context<Self>) {
        if section.is_files() && self.model.section.is_files() {
            self.set_pinned_open(!pinned_open(), cx);
            return;
        }
        if self.model.section == section {
            return;
        }
        self.model.section = section;
        self.hover.close();
        self.save_layout(cx);
        // Notify both the sidebar (to re-render its content) and the app
        // (so `with_nav_sidebar` recomputes the cached view's width). The
        // app notify also invalidates gpui's view cache for this subtree.
        cx.notify();
        _ = self.app.update(cx, |_, cx| {
            cx.notify();
        });
    }

    // ---- Content tree --------------------------------------------------

    /// The content-tree row last clicked.
    pub(crate) fn selected_path(&self) -> Option<&Path> {
        self.selected.as_deref()
    }

    pub(crate) fn toggle_folder(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.model.toggle_folder(path);
        self.save_layout(cx);
        cx.notify();
    }

    /// Clicking a folder selects it and expands or collapses it.
    pub(crate) fn click_folder(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.model.toggle_folder(&path);
        self.selected = Some(path);
        self.save_layout(cx);
        cx.notify();
    }

    pub(crate) fn select(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.selected.as_ref() != Some(&path) {
            self.selected = Some(path);
            cx.notify();
        }
    }

    /// Open a file in its editor.
    pub(crate) fn open_file(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        self.selected = Some(path.clone());
        _ = self
            .app
            .update(cx, |app, cx| app.open_path(path, window, cx));
        self.close_hover(cx);
        cx.notify();
    }

    /// List a folder's assets in the bottom file drawer. With the unified
    /// sidebar on there is no file drawer: this does nothing.
    pub(crate) fn open_in_drawer(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        if enabled() {
            return;
        }
        self.drawer
            .update(cx, |drawer, cx| drawer.show_folder(folder, cx));
        self.show_file_drawer(cx);
    }

    /// List a file's folder in the bottom file drawer, with the file selected.
    /// With the unified sidebar on there is no file drawer: this does nothing.
    pub(crate) fn reveal_in_drawer(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if enabled() {
            return;
        }
        self.drawer.update(cx, |drawer, cx| drawer.reveal(path, cx));
        self.show_file_drawer(cx);
    }

    fn show_file_drawer(&mut self, cx: &mut Context<Self>) {
        _ = self.app.update(cx, |app, cx| {
            app.state.chrome.drawer_open = true;
            cx.notify();
        });
        self.close_hover(cx);
    }

    /// Whether the file drawer's clipboard holds something to paste.
    pub(crate) fn can_paste(&self, cx: &gpui::App) -> bool {
        self.drawer.read(cx).has_clipboard()
    }

    /// Cut or copy a file or folder, onto the file drawer's clipboard.
    pub(crate) fn put_on_clipboard(&mut self, path: PathBuf, cut: bool, cx: &mut Context<Self>) {
        self.drawer
            .update(cx, |drawer, _| drawer.set_clipboard(vec![path], cut));
    }

    /// Paste the clipboard into `folder`, and show it there.
    pub(crate) fn paste_into(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        let pasted = self
            .drawer
            .update(cx, |drawer, cx| drawer.paste_into(&folder, cx));
        if !self.model.folder_expanded(&folder) {
            self.model.toggle_folder(&folder);
            self.save_layout(cx);
        }
        if let Some(first) = pasted.into_iter().next() {
            self.selected = Some(first);
        }
        cx.notify();
    }

    pub(crate) fn delete_path(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.drawer.update(cx, |drawer, cx| {
            drawer.delete_paths(std::slice::from_ref(&path), window, cx)
        });
        if self
            .selected
            .as_ref()
            .is_some_and(|selected| selected.starts_with(&path))
        {
            self.selected = None;
        }
        cx.notify();
    }

    /// The text field of the content-tree row being renamed, when it is `path`.
    pub(crate) fn path_rename_field(&self, path: &Path) -> Option<&Entity<InputState>> {
        self.renaming_path
            .as_ref()
            .filter(|(renaming, _)| renaming == path)
            .map(|(_, field)| field)
    }

    /// Rename a file or folder in place; Enter or leaving the field applies it.
    pub(crate) fn start_path_rename(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let field = cx.new(|cx| InputState::new(window, cx).default_value(name));
        field.update(cx, |field, cx| field.focus(window, cx));
        self._path_rename_events =
            Some(cx.subscribe(&field, |sidebar, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                    sidebar.finish_path_rename(cx);
                }
            }));
        self.selected = Some(path.clone());
        self.renaming_path = Some((path, field));
        cx.notify();
    }

    pub(crate) fn finish_path_rename(&mut self, cx: &mut Context<Self>) {
        let Some((old, field)) = self.renaming_path.take() else {
            return;
        };
        self._path_rename_events = None;
        let name = field.read(cx).value().to_string();
        let renamed = self
            .drawer
            .update(cx, |drawer, cx| drawer.rename_path(&old, &name, cx));
        match renamed {
            Ok(new) => {
                self.model.folder_moved(&old, &new);
                if let Some(selected) = &self.selected {
                    if let Ok(rest) = selected.strip_prefix(&old) {
                        self.selected = Some(new.join(rest));
                    }
                }
                self.save_layout(cx);
            }
            Err(error) => tracing::warn!(%error, ?old, "could not rename"),
        }
        cx.notify();
    }
}

/// An open editor tab and where it lives.
struct OpenTab {
    tabs: Entity<TabPanel>,
    local_ix: usize,
    panel: Arc<dyn PanelView>,
}

impl PulsarApp {
    /// Every editor tab in the centre area, in order, across splits.
    fn center_tab_list(&self, cx: &gpui::App) -> Vec<OpenTab> {
        self.state
            .dock_area
            .read(cx)
            .tab_panels(cx)
            .into_iter()
            .filter(|(placement, _)| *placement == DockPlacement::Center)
            .flat_map(|(_, tabs)| {
                tabs.read(cx)
                    .all_panels()
                    .into_iter()
                    .enumerate()
                    .map(move |(local_ix, panel)| OpenTab {
                        tabs: tabs.clone(),
                        local_ix,
                        panel,
                    })
            })
            .collect()
    }

    /// The open editors as the sidebar lists them.
    pub(crate) fn sidebar_tabs(&self, cx: &gpui::App) -> Vec<SidebarTab> {
        profiling::profile_scope!("NavSidebar::sidebar_tabs");
        self.center_tab_list(cx)
            .into_iter()
            .enumerate()
            .map(|(index, open)| {
                let panel = &open.panel;
                // A panel answers these from its own state: the scope is
                // what a stall in a panel's lock is named by.
                profiling::profile_scope!(
                    "NavSidebar: a panel's tab decoration (file, icon, unsaved)"
                );
                let kind = panel.panel_name(cx).to_string();
                let file = panel.panel_file_path(cx);
                let title = file
                    .as_deref()
                    .and_then(Path::file_name)
                    .map(|name| name.to_string_lossy().into_owned())
                    .or_else(|| panel.tab_name(cx).map(|name| name.to_string()))
                    .unwrap_or_else(|| kind.clone());
                SidebarTab {
                    key: TabKey::of(&kind, file.as_deref()),
                    index: Some(index),
                    title,
                    icon: panel.tab_icon(cx),
                    active: open.tabs.read(cx).active_tab_index() == Some(open.local_ix),
                    unsaved: panel.tab_unsaved(cx),
                    asleep: panel.life(cx) == ui::dock::TabLife::Sleeping,
                    kind,
                }
            })
            .collect()
    }

    /// `editor_area` (the dock and its overlays) with the sidebar beside it, or
    /// unchanged while the sidebar is off.
    pub(crate) fn with_nav_sidebar(
        &self,
        editor_area: gpui::Div,
        cx: &gpui::App,
    ) -> gpui::AnyElement {
        use gpui::{InteractiveElement as _, IntoElement as _, ParentElement as _, Styled as _};
        if !enabled() {
            return editor_area.into_any_element();
        }
        let width = self.state.nav_sidebar.read(cx).total_width();
        ui::h_flex()
            .flex_1()
            .min_h_0()
            .w_full()
            .items_stretch()
            // Cached, so redrawing the editor replays the sidebar instead of
            // rebuilding it.
            .child(
                gpui::AnyView::from(self.state.nav_sidebar.clone()).cached(
                    gpui::StyleRefinement::default()
                        .w(gpui::px(width))
                        .h_full()
                        .flex_none(),
                ),
            )
            .child(
                editor_area
                    .h_full()
                    .min_w_0()
                    .debug_selector(|| "nav-sidebar-editor-area".into())
                    // After the editor, so the hover drawer lies on top of it.
                    .child(self.state.nav_overlay.clone()),
            )
            .into_any_element()
    }

    pub(crate) fn capture_panel_preview(
        &mut self,
        panel: Arc<dyn PanelView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let element_id =
            gpui::ElementId::NamedInteger("tab-content".into(), panel.panel_id(cx).as_u64());
        let Some(capture) =
            window.capture_element_from_last_frame(element_id, gpui::size(320, 180))
        else {
            return;
        };
        let key = TabKey::of(panel.panel_name(cx), panel.panel_file_path(cx).as_deref());
        let preview_path = self
            .state
            .project_path
            .as_deref()
            .and_then(|project| preview_path(project, &key));
        let sidebar = self.state.nav_sidebar.downgrade();
        cx.spawn(async move |_, cx| {
            let Ok(capture) = capture.await else {
                return;
            };
            if let Some(path) = preview_path {
                let pixels = capture.rgba.clone();
                let width = capture.width;
                let height = capture.height;
                cx.background_spawn(async move {
                    // Encode in memory; the VFS write creates the parent folders.
                    let mut png = std::io::Cursor::new(Vec::new());
                    if let Err(error) = image::write_buffer_with_format(
                        &mut png,
                        &pixels,
                        width,
                        height,
                        image::ColorType::Rgba8,
                        image::ImageFormat::Png,
                    ) {
                        tracing::warn!(%error, "could not encode tab preview");
                        return;
                    }
                    if let Err(error) = engine_fs::virtual_fs::write_file(&path, png.get_ref()) {
                        tracing::warn!(%error, "could not save tab preview");
                    }
                })
                .detach();
            }
            let image = image::RgbaImage::from_raw(capture.width, capture.height, capture.rgba);
            if let Some(image) = image {
                let render_image = Arc::new(gpui::RenderImage::new(vec![image::Frame::new(image)]));
                let _ = sidebar.update(cx, |sidebar, cx| {
                    sidebar.store_preview(key, render_image, cx)
                });
            }
        })
        .detach();
    }

    /// Show the tab a sidebar row stands for, reopening a closed pinned file.
    pub(crate) fn activate_sidebar_tab(
        &mut self,
        tab: &SidebarTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match tab.index {
            Some(index) => {
                if let Some(open) = self.center_tab_list(cx).into_iter().nth(index) {
                    open.tabs.update(cx, |tabs, cx| {
                        tabs.set_active_tab(open.local_ix, window, cx)
                    });
                }
            }
            None => {
                if let TabKey::File(path) = &tab.key {
                    self.open_path(path.clone(), window, cx);
                }
            }
        }
        self.refresh_open_editor_snapshot(cx);
        cx.notify();
    }

    /// Close an open tab from the sidebar. The last tab stays, as it does in
    /// the tab strip.
    pub(crate) fn close_sidebar_tab(
        &mut self,
        index: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let list = self.center_tab_list(cx);
        if list.len() <= 1 {
            return;
        }
        let Some(open) = list.into_iter().nth(index) else {
            return;
        };
        if !open.panel.closable(cx) {
            return;
        }
        // With unsaved changes, the group asks first.
        open.tabs.update(cx, |tabs, cx| {
            tabs.close_panels(vec![open.panel.clone()], window, cx)
        });
        self.refresh_open_editor_snapshot(cx);
        cx.notify();
    }

    /// A tab drag of the open tab at `index`, as its tab strip would start.
    #[cfg(test)]
    pub(crate) fn sidebar_tab_drag(&self, index: usize, cx: &gpui::App) -> Option<DragPanel> {
        let open = self.center_tab_list(cx).into_iter().nth(index)?;
        TabPanel::tab_drag(&open.tabs, open.local_ix, cx)
    }

    /// Match the dock and the file drawer to the setting: no tab strip, and no
    /// second folder tree in the drawer, while the sidebar is on.
    pub(crate) fn sync_sidebar_mode(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let on = enabled();
        let stale: Vec<Entity<TabPanel>> = self
            .state
            .dock_area
            .read(cx)
            .tab_panels(cx)
            .into_iter()
            .filter(|(placement, tabs)| {
                *placement == DockPlacement::Center && tabs.read(cx).tab_bar_hidden() != on
            })
            .map(|(_, tabs)| tabs)
            .collect();
        let drawer = self.state.file_manager_drawer.clone();
        let drawer_stale = drawer.read(cx).folder_tree_hidden() != on;
        // The bottom file drawer goes away with the mode: close it if open.
        let app = cx.weak_entity();
        let close_drawer = on && self.state.chrome.drawer_open;
        if stale.is_empty() && !drawer_stale && !close_drawer {
            return;
        }
        // Applied after this frame: the entities are not updated mid-render.
        cx.defer_in(window, move |_, _, cx| {
            for tabs in stale {
                tabs.update(cx, |tabs, cx| tabs.set_tab_bar_hidden(on, cx));
            }
            drawer.update(cx, |drawer, cx| drawer.set_folder_tree_hidden(on, cx));
            if close_drawer {
                if let Some(app) = app.upgrade() {
                    app.update(cx, |app, cx| {
                        app.state.chrome.drawer_open = false;
                        cx.notify();
                    });
                }
            }
        });
    }

    pub(crate) fn on_toggle_unified_sidebar(
        &mut self,
        _: &crate::actions::ToggleUnifiedSidebar,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        persist_setting("unified_sidebar", !enabled());
        self.state.nav_sidebar.update(cx, |sidebar, cx| {
            sidebar.hover.close();
            cx.notify();
        });
        self.sync_sidebar_mode(window, cx);
        cx.notify();
    }
}
