//! The sidebar's content tree: the project's folders, and the files in each
//! expanded folder.
//!
//! Clicking a folder expands it; double-clicking a file opens it. Nothing here
//! opens the bottom file drawer unless asked to from a row's right-click menu
//! (t!("Sidebar.OpenInDrawer"), t!("Sidebar.RevealInDrawer")), which also renames,
//! deletes, cuts, copies and pastes through the drawer's operations.

use rust_i18n::t;
use std::path::{Path, PathBuf};
use ui_common::tokens;

use gpui::{
    div, prelude::*, px, uniform_list, AnyElement, Context, ElementId, IntoElement, SharedString,
    Window,
};
use ui::button::{Button, ButtonVariants as _};
use ui::input::TextInput;
use ui::menu::context_menu::ContextMenuExt as _;
use ui::popup_menu::PopupMenu;
use ui::{h_flex, ActiveTheme as _, Icon, IconName, Sizable as _};

use super::content_list::ContentList;
use super::model::{content_root, ContentFile, ContentRow, FolderRow};
use super::panes::PaneKind;
use super::render::hold_while_open;
use super::NavSidebar;

const ROW_HEIGHT: f32 = 26.;
/// Indent per tree level.
const INDENT: f32 = 12.;

/// What a right-click menu is for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Entry {
    /// The tree's top folder: it can't be renamed, moved or deleted here.
    Root,
    Folder,
    File,
}

impl NavSidebar {
    /// Expand the asset's ancestors, select its row and scroll it into view.
    pub(crate) fn reveal_in_content(&mut self, path: &Path, cx: &mut Context<Self>) -> bool {
        let Some(root) = self.drawer.read(cx).folder_tree().map(content_root) else {
            return false;
        };
        let Ok(relative) = path.strip_prefix(&root.path) else {
            return false;
        };
        if relative.as_os_str().is_empty() {
            return false;
        }
        if relative.components().next().is_some_and(|first| {
            first
                .as_os_str()
                .to_str()
                .is_some_and(|name| super::model::SKIPPED_FOLDERS.contains(&name))
        }) {
            return false;
        }
        let root_path = root.path.clone();
        for parent in path
            .ancestors()
            .skip(1)
            .take_while(|parent| *parent != root_path)
        {
            if !self.model.folder_expanded(parent) {
                self.model.toggle_folder(parent);
            }
        }
        self.refresh_content_list(cx);
        let index = self.content_list.index_of(path);
        // Folders not read yet: the row is scrolled to when they arrive.
        if index.is_none() && !self.drawer.read(cx).tree_listings_pending() {
            return false;
        }
        if self.model.panes.is_collapsed(PaneKind::Content) {
            self.model.panes.toggle(PaneKind::Content);
        }
        self.model.section = super::model::SidebarSection::Files;
        self.selected = Some(path.to_path_buf());
        match index {
            Some(index) => self.scroll_to_content_row(index),
            None => self.pending_content_reveal = Some(path.to_path_buf()),
        }
        self.close_task = None;
        self.hover.open();
        cx.notify();
        true
    }

    fn scroll_to_content_row(&self, index: usize) {
        let root = usize::from(self.content_root_row.is_some());
        self.pane_view(PaneKind::Content)
            .scroll
            .scroll_to_item(index + root, gpui::ScrollStrategy::Nearest);
    }

    /// Rebuild the content tree's rows when a folder was expanded or
    /// collapsed, or the project's files changed. Otherwise the rows built
    /// last time are kept, so drawing the tree costs nothing per change of
    /// hover or selection.
    ///
    /// No folder is read here: ones not read yet list no files until the
    /// drawer's task delivers them, which changes its revision.
    fn refresh_content_list(&mut self, cx: &mut Context<Self>) {
        let drawer = self.drawer.read(cx);
        let key = (self.model.folder_revision(), drawer.content_revision());
        if self.content_key == Some(key) {
            return;
        }
        let tree = drawer.folder_tree().map(content_root);
        self.content_root_row = tree.map(|root| FolderRow {
            path: root.path.clone(),
            name: root.name.clone(),
            depth: 0,
            has_children: false,
            expanded: true,
            asset: None,
        });
        self.content_list = std::rc::Rc::new(match tree {
            Some(root) => {
                ContentList::build(&self.model, root, &|folder| drawer.tree_listing(folder))
            }
            None => ContentList::default(),
        });
        self.content_key = Some(key);
        self.drawer
            .update(cx, |drawer, cx| drawer.load_tree_listings(cx));
        if let Some(path) = self.pending_content_reveal.take() {
            if let Some(index) = self.content_list.index_of(&path) {
                self.scroll_to_content_row(index);
            } else if self.drawer.read(cx).tree_listings_pending() {
                self.pending_content_reveal = Some(path);
            }
        }
    }

    /// The project's content as a windowed list: the root folder, then every
    /// shown folder and file. Only the rows in view are built.
    pub(super) fn render_content_tree(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.refresh_content_list(cx);
        if let Some(badges) = &self.sync_badges {
            badges.begin_frame();
        }
        let root = usize::from(self.content_root_row.is_some());
        // An empty tree gets one row saying so.
        let count = root + self.content_list.len().max(1);
        uniform_list(
            "nav-content-list",
            count,
            cx.processor(|sidebar, range: std::ops::Range<usize>, _window, cx| {
                range
                    .map(|ix| sidebar.render_content_index(ix, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.pane_view(PaneKind::Content).scroll)
        .size_full()
        .into_any_element()
    }

    /// Row `ix` of the content pane, in a cell of the list's fixed row height.
    fn render_content_index(&self, ix: usize, cx: &mut Context<Self>) -> AnyElement {
        let cell = || div().w_full().h(px(ROW_HEIGHT)).px_1();
        let list = self.content_list.clone();
        let ix = match &self.content_root_row {
            Some(root) if ix == 0 => {
                return cell()
                    .child(self.render_folder_row(root, true, cx))
                    .into_any_element()
            }
            Some(_) => ix - 1,
            None => ix,
        };
        match list.row(ix) {
            Some(ContentRow::Folder(folder)) => cell()
                .child(self.render_folder_row(&folder, false, cx))
                .into_any_element(),
            Some(ContentRow::File { file, depth }) => cell()
                .child(self.render_file_row(&file, depth, cx))
                .into_any_element(),
            None => cell()
                .flex()
                .items_center()
                .px_3()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(t!("Sidebar.NoFiles").to_string())
                .into_any_element(),
        }
    }

    /// The icon at a row's end that shows it in the bottom file drawer: a
    /// file revealed in its folder, a folder's own assets. It shows while the
    /// row is hovered or selected. With the unified sidebar on there is no
    /// file drawer, so the button does not exist.
    fn reveal_button(
        &self,
        path: &Path,
        name: &str,
        entry: Entry,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if super::enabled() {
            return div().into_any_element();
        }
        let path = path.to_path_buf();
        let selector = format!("nav-reveal-{name}");
        let (icon, tooltip) = match entry {
            Entry::File => (IconName::FolderOpen, t!("Sidebar.RevealInDrawer")),
            Entry::Root | Entry::Folder => (IconName::FolderOpen, t!("Sidebar.OpenInDrawer")),
        };
        div()
            .flex_none()
            .debug_selector(move || selector)
            .when(!selected, |el| {
                el.invisible()
                    .group_hover(row_group(&path), |el| el.visible())
            })
            .child(
                Button::new(ElementId::Name(
                    format!("nav-reveal-{}", path.display()).into(),
                ))
                .ghost()
                .xsmall()
                .icon(Icon::new(icon).size(tokens::ICON_ROW))
                .tooltip(tooltip)
                .on_click(cx.listener(move |sidebar, _, _, cx| {
                    cx.stop_propagation();
                    match entry {
                        Entry::File => sidebar.reveal_in_drawer(path.clone(), cx),
                        Entry::Root | Entry::Folder => sidebar.open_in_drawer(path.clone(), cx),
                    }
                })),
            )
            .into_any_element()
    }

    /// A folder. Clicking it expands or collapses it. Double-clicking opens a
    /// folder-based asset (a blueprint class) in its editor, and lists any
    /// other folder's assets in the file drawer.
    fn render_folder_row(
        &self,
        row: &FolderRow,
        is_root: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let selected = self.selected_path() == Some(row.path.as_path());
        let path = row.path.clone();
        let toggle_path = row.path.clone();
        // The root sits level with the top-level folders' chevrons.
        let indent = if is_root {
            0.
        } else {
            INDENT * (row.depth as f32 + 1.)
        };
        let open = selected || (row.expanded && row.has_children);
        let entry = if is_root { Entry::Root } else { Entry::Folder };
        let is_asset = row.asset.is_some();

        tree_row(
            ElementId::Name(format!("nav-folder-{}", row.path.display()).into()),
            &row.path,
            &row.name,
            indent,
            selected,
            cx,
        )
        .child(
            div()
                .id(ElementId::Name(
                    format!("nav-folder-toggle-{}", row.path.display()).into(),
                ))
                .size(px(14.))
                .flex()
                .items_center()
                .justify_center()
                .when(row.has_children, |el| {
                    el.child(
                        Icon::new(if row.expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .size(tokens::ICON_ROW)
                        .text_color(theme.muted_foreground),
                    )
                    .on_click(cx.listener(move |sidebar, _, _, cx| {
                        cx.stop_propagation();
                        sidebar.toggle_folder(&toggle_path, cx);
                    }))
                }),
        )
        .child(match &row.asset {
            Some(asset) => Icon::new(asset.icon.clone())
                .size(tokens::ICON_BUTTON)
                .text_color(asset.color.unwrap_or(theme.muted_foreground)),
            None => Icon::new(if open {
                IconName::FolderOpen
            } else {
                IconName::Folder
            })
            .size(tokens::ICON_BUTTON)
            .text_color(if selected {
                theme.primary
            } else {
                theme.muted_foreground
            }),
        })
        .child(self.render_name(&row.path, &row.name))
        .children(self.sync_badge(&row.path, true, cx))
        .child(self.reveal_button(&row.path, &row.name, entry, selected, cx))
        .on_click(
            cx.listener(move |sidebar, event: &gpui::ClickEvent, window, cx| {
                if event.click_count() >= 2 {
                    // The first click already expanded or collapsed it.
                    if is_asset {
                        sidebar.open_file(path.clone(), window, cx);
                    } else if !super::enabled() {
                        sidebar.open_in_drawer(path.clone(), cx);
                    }
                } else if is_root {
                    sidebar.select(path.clone(), cx);
                } else {
                    sidebar.click_folder(path.clone(), cx);
                }
            }),
        )
        .context_menu(self.entry_menu(row.path.clone(), entry, is_asset, cx))
        .into_any_element()
    }

    /// A file. Clicking selects it; double-clicking opens it.
    fn render_file_row(
        &self,
        file: &ContentFile,
        depth: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = cx.theme().clone();
        let selected = self.selected_path() == Some(file.path.as_path());
        let path = file.path.clone();

        tree_row(
            ElementId::Name(format!("nav-file-{}", file.path.display()).into()),
            &file.path,
            &file.name,
            INDENT * (depth as f32 + 1.),
            selected,
            cx,
        )
        // In the chevron's column, so names line up with folders'.
        .child(div().size(px(14.)).flex_none())
        .child(
            Icon::new(file.icon.clone())
                .size(tokens::ICON_BUTTON)
                .text_color(file.color.unwrap_or(theme.muted_foreground)),
        )
        .child(self.render_name(&file.path, &file.name))
        .children(self.sync_badge(&file.path, false, cx))
        .child(self.reveal_button(&file.path, &file.name, Entry::File, selected, cx))
        .on_click(
            cx.listener(move |sidebar, event: &gpui::ClickEvent, window, cx| {
                if event.click_count() >= 2 {
                    sidebar.open_file(path.clone(), window, cx);
                } else {
                    sidebar.select(path.clone(), cx);
                }
            }),
        )
        .context_menu(self.entry_menu(file.path.clone(), Entry::File, false, cx))
        .into_any_element()
    }

    /// A row's shared-session badge; nothing outside a session.
    fn sync_badge(&self, path: &Path, folder: bool, cx: &gpui::App) -> Option<AnyElement> {
        let badge = self.sync_badges.as_ref()?.badge(path, folder)?;
        Some(ui_file_manager::sync_badge(&badge, path, folder, cx))
    }

    /// A row's name, or its text field while it is being renamed.
    fn render_name(&self, path: &Path, name: &str) -> AnyElement {
        match self.path_rename_field(path) {
            Some(field) => div()
                .flex_1()
                .min_w_0()
                .child(TextInput::new(field).xsmall())
                .into_any_element(),
            None => div()
                .flex_1()
                .min_w_0()
                .truncate()
                .child(name.to_string())
                .into_any_element(),
        }
    }

    /// A row's right-click menu.
    fn entry_menu(
        &self,
        path: PathBuf,
        entry: Entry,
        asset: bool,
        cx: &mut Context<Self>,
    ) -> impl Fn(PopupMenu, &mut Window, &mut Context<PopupMenu>) -> PopupMenu + 'static {
        let sidebar = cx.entity().downgrade();
        move |mut menu, _, cx| {
            hold_while_open(&sidebar, cx);
            let can_paste = sidebar
                .read_with(cx, |sidebar, cx| sidebar.can_paste(cx))
                .unwrap_or(false);
            // Where a paste goes: into a folder, or beside a file.
            let paste_target = match entry {
                Entry::File => path.parent().map(Path::to_path_buf),
                Entry::Root | Entry::Folder => Some(path.clone()),
            };
            let act = |f: fn(&mut NavSidebar, PathBuf, &mut Window, &mut Context<NavSidebar>),
                       path: PathBuf| {
                let sidebar = sidebar.clone();
                move |window: &mut Window, cx: &mut gpui::App| {
                    _ = sidebar.update(cx, |sidebar, cx| f(sidebar, path.clone(), window, cx));
                }
            };

            // With the unified sidebar on there is no file drawer to reveal
            // or open in, so those entries do not exist.
            let drawer = !super::enabled();
            match entry {
                Entry::File => {
                    menu = menu.menu_handler_with_icon(
                        t!("Sidebar.Open"),
                        Icon::new(IconName::BookOpen),
                        act(|s, p, w, cx| s.open_file(p, w, cx), path.clone()),
                    );
                    if drawer {
                        menu = menu.menu_handler_with_icon(
                            t!("Sidebar.RevealInDrawer"),
                            Icon::new(IconName::FolderOpen),
                            act(|s, p, _, cx| s.reveal_in_drawer(p, cx), path.clone()),
                        );
                    }
                }
                Entry::Root | Entry::Folder => {
                    if asset {
                        menu = menu.menu_handler_with_icon(
                            t!("Sidebar.Open"),
                            Icon::new(IconName::BookOpen),
                            act(|s, p, w, cx| s.open_file(p, w, cx), path.clone()),
                        );
                    }
                    if drawer {
                        menu = menu.menu_handler_with_icon(
                            t!("Sidebar.OpenInDrawer"),
                            Icon::new(IconName::FolderOpen),
                            act(|s, p, _, cx| s.open_in_drawer(p, cx), path.clone()),
                        );
                    }
                }
            }
            menu = menu.separator();
            if entry != Entry::Root {
                menu = menu
                    .menu_handler_with_icon(
                        t!("Sidebar.Cut"),
                        Icon::new(IconName::Scissor),
                        act(|s, p, _, cx| s.put_on_clipboard(p, true, cx), path.clone()),
                    )
                    .menu_handler_with_icon(
                        t!("Sidebar.Copy"),
                        Icon::new(IconName::Copy),
                        act(|s, p, _, cx| s.put_on_clipboard(p, false, cx), path.clone()),
                    );
            }
            if let Some(target) = paste_target.filter(|_| can_paste) {
                menu = menu.menu_handler_with_icon(
                    t!("Sidebar.Paste"),
                    Icon::new(IconName::PasteClipboard),
                    act(|s, p, _, cx| s.paste_into(p, cx), target),
                );
            }
            if entry != Entry::Root {
                menu = menu
                    .separator()
                    .menu_handler_with_icon(
                        t!("Sidebar.Rename"),
                        Icon::new(IconName::EditPencil),
                        act(|s, p, w, cx| s.start_path_rename(p, w, cx), path.clone()),
                    )
                    .menu_handler_with_icon(
                        t!("Sidebar.Delete"),
                        Icon::new(IconName::Trash),
                        act(|s, p, w, cx| s.delete_path(p, w, cx), path.clone()),
                    );
            }
            menu
        }
    }
}

/// A row of the tree, indented by `indent`. Tests find it as
/// `nav-entry-<name>`.
/// The hover group of a tree row, which its reveal button follows.
fn row_group(path: &Path) -> SharedString {
    format!("nav-row-{}", path.display()).into()
}

fn tree_row(
    id: ElementId,
    path: &Path,
    name: &str,
    indent: f32,
    selected: bool,
    cx: &Context<NavSidebar>,
) -> gpui::Stateful<gpui::Div> {
    let theme = cx.theme();
    let selector = format!("nav-entry-{name}");
    h_flex()
        .id(id)
        .group(row_group(path))
        .debug_selector(move || selector)
        .h(px(ROW_HEIGHT))
        .pl(px(8. + indent))
        .pr_2()
        .gap_1()
        .rounded(theme.radius)
        .cursor_pointer()
        .text_sm()
        .text_color(theme.sidebar_foreground)
        .when(selected, |el| {
            el.bg(theme.sidebar_accent)
                .text_color(theme.sidebar_accent_foreground)
        })
        .when(!selected, |el| el.hover(|el| el.bg(theme.list_hover)))
}
