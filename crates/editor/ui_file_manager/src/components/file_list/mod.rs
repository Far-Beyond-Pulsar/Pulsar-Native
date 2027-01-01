//! The file manager drawer: [`FileManagerDrawer`] state, construction and its
//! `Render` impl. The folder-contents rendering lives in siblings:
//! [`content`] (pane and view-mode dispatch), [`grid`], [`list`] and
//! [`toolbar`].

use engine_state::{ConfigValue, GlobalSettings};
use gpui::prelude::*;
use gpui::*;
use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use ui::{input::InputState, resizable::ResizableState, scroll::ScrollbarState, ActiveTheme as _};
use ui_common::tokens;

mod content;
mod grid;
mod list;
mod toolbar;

use content::render_content;

use crate::components::commit_picker::{CommitPicker, CommitSelected};
use crate::utils::{
    actions::*, fs_metadata::FsMetadataManager, operations::FileOperations, tree::FolderNode,
    types::*,
};

pub struct FileManagerDrawer {
    pub(crate) picker: Option<crate::picker::PickerMode>,
    pub project_path: Option<PathBuf>,
    pub(crate) folder_tree: Option<FolderNode>,
    /// Bumped whenever the folder tree or the cached file listings change, so
    /// views built from them (the sidebar's content tree) know to rebuild.
    pub(crate) content_revision: u64,
    pub(crate) selected_folder: Option<PathBuf>,
    pub(crate) selected_items: HashSet<PathBuf>,
    /// Items a delete is searching the references of (`utils/references.rs`).
    pub(crate) checking_delete: HashSet<PathBuf>,
    /// Items that are moved once their references are found (`utils/moves.rs`).
    pub(crate) moving: HashSet<PathBuf>,
    /// Anchor item for Shift-click range selection.
    pub(crate) selection_anchor: Option<PathBuf>,
    /// Focus handle so the drawer participates in keyboard dispatch (Ctrl+C/V/X/A).
    pub(crate) focus_handle: FocusHandle,
    pub(crate) operations: FileOperations,
    pub(crate) fs_metadata: FsMetadataManager,
    pub(crate) hovered_drop_folder: Option<PathBuf>,
    pub(crate) show_drop_hint: bool,
    pub(crate) breadcrumb_hover_timer: Option<gpui::Task<()>>,
    pub(crate) breadcrumb_hover_path: Option<PathBuf>,
    /// Where the element a drag is held over is: only leaving that element
    /// stops the wait, as another may show the same folder.
    pub(crate) breadcrumb_hover_bounds: Option<gpui::Bounds<gpui::Pixels>>,
    pub(crate) asset_drag_emitted: bool,
    pub(crate) resizable_state: Entity<ResizableState>,
    pub(crate) view_mode: ViewMode,
    pub(crate) sort_by: SortBy,
    pub(crate) sort_order: SortOrder,
    pub(crate) show_hidden_files: bool,
    /// The one file type shown (a `FileItem::display_name`). Folders are
    /// always shown, so that they can still be opened.
    pub(crate) type_filter: Option<String>,
    pub(crate) renaming_item: Option<PathBuf>,
    pub(crate) rename_input_state: Entity<InputState>,
    pub(crate) registered_file_types: Vec<plugin_editor_api::FileTypeDefinition>,
    pub(crate) search_query: String,
    pub(crate) folder_search_state: Entity<InputState>,
    pub(crate) file_filter_query: String,
    pub(crate) file_filter_state: Entity<InputState>,
    pub(crate) directory_cache: Option<(PathBuf, Rc<[FileItem]>)>,
    /// The filtered and sorted listing ([`Self::get_filtered_items`]).
    pub(crate) shown_items: crate::utils::shown_items::ShownItems,
    pub(crate) directory_cache_dirty: bool,
    /// The folder being read for the listing, and its task (dropping it skips the result).
    pub(crate) directory_load: Option<(PathBuf, gpui::Task<()>)>,
    /// The listings behind [`Self::tree_listing`].
    pub(crate) tree_files: crate::utils::tree_listings::TreeListings,
    /// An item [`Self::reveal`] asked to scroll into view on the next render.
    pub(crate) pending_reveal: Option<PathBuf>,
    pub(crate) fs_event_listener: Option<gpui::Task<()>>,
    disk_listener: Option<gpui::Task<()>>,
    /// The running folder-tree rebuild ([`Self::refresh_folder_tree`]).
    pub(crate) folder_tree_refresh: Option<gpui::Task<()>>,
    /// Another rebuild was asked for while one ran.
    pub(crate) folder_tree_stale: bool,
    /// Rescans for imports when importable files change.
    pub(crate) import_watch: Option<crate::utils::import_scan::ImportWatch>,
    /// Import state of the open folder's files, for their context menus and
    /// out-of-date badges.
    pub(crate) import_states: crate::utils::import_state::FolderImportStates,
    pub(crate) clipboard: Option<(Vec<PathBuf>, bool)>,
    /// Where the copies still running will put their files
    /// ([`Self::start_copies`]): those names are taken already.
    pub(crate) copying: HashSet<PathBuf>,
    /// The running read of [`Self::deleted_files`]; dropping it skips it.
    pub(crate) deleted_files_load: Option<gpui::Task<()>>,
    pub(crate) grid_scroll_handle: UniformListScrollHandle,
    pub(crate) list_scroll_handle: UniformListScrollHandle,
    pub(crate) grid_scrollbar_state: ScrollbarState,
    pub(crate) list_scrollbar_state: ScrollbarState,
    pub(crate) thumbnails:
        std::collections::HashMap<std::path::PathBuf, Option<std::sync::Arc<gpui::RenderImage>>>,
    pub(crate) thumbnail_cache_root: std::path::PathBuf,
    pub(crate) show_deleted_files: bool,
    pub(crate) selected_deleted_commit: Option<String>,
    /// The deletes and switch changes made here, for Ctrl+Z.
    pub(crate) history: plugin_editor_api::History<crate::utils::history::DrawerEdit>,
    pub(crate) deleted_files: Rc<[crate::utils::git_integration::DeletedFileEntry]>,
    pub(crate) recent_commits: Vec<crate::utils::git_integration::CommitInfo>,
    pub(crate) commit_picker: gpui::Entity<crate::components::commit_picker::CommitPicker>,
    /// Show only the folder's contents, without the folder tree beside them.
    /// The editor's left sidebar sets this when it supplies the tree itself.
    pub(crate) folder_tree_hidden: bool,
    /// What is wrong with how the project meets its read-only mounts (an
    /// on-disk `plugins/` or `pulsar/` folder the mount hides), shown above
    /// the files (`engine_fs::virtual_fs::mount_problems`).
    pub(crate) mount_problems: Vec<String>,
    /// The shared-session badges of the rows drawn (`utils::sync_badge`).
    pub(crate) sync_badges: crate::utils::sync_badge::SyncBadges,
}

impl FileManagerDrawer {
    fn persisted_choice(key: &str, fallback: &str) -> String {
        engine_state::settings::global_config()
            .get(engine_state::settings::NS_EDITOR, "file_manager", key)
            .ok()
            .and_then(|value| value.as_str().ok().map(str::to_owned))
            .unwrap_or_else(|| fallback.to_owned())
    }

    pub(crate) fn persist_preference(&self, key: &str, value: ConfigValue) {
        let Some(handle) = engine_state::settings::global_config()
            .owner_handle(engine_state::settings::NS_EDITOR, "file_manager")
        else {
            return;
        };
        if let Err(error) = handle.set(key, value) {
            tracing::warn!(%error, key, "Could not update file manager preference");
            return;
        }
        if let Err(error) = GlobalSettings::new().save_owner_keys("file_manager", &[key]) {
            tracing::warn!(%error, key, "Could not persist file manager preference");
        }
    }

    pub fn new(project_path: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new_in_mode(project_path, None, window, cx)
    }

    pub(crate) fn new_in_mode(
        project_path: Option<PathBuf>,
        picker: Option<crate::picker::PickerMode>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let picking = picker.is_some();
        let resizable_state = ResizableState::new(cx);
        let rename_input_state = cx.new(|cx| InputState::new(window, cx));
        let folder_search_state = cx.new(|cx| InputState::new(window, cx));
        let file_filter_state =
            cx.new(|cx| InputState::new(window, cx).placeholder("Filter files…"));

        cx.subscribe(
            &rename_input_state,
            |drawer, _input, event: &ui::input::InputEvent, cx| {
                if let ui::input::InputEvent::PressEnter { .. } = event {
                    drawer.commit_rename(cx);
                }
            },
        )
        .detach();

        cx.subscribe(
            &folder_search_state,
            |drawer, _input, event: &ui::input::InputEvent, cx| {
                if let ui::input::InputEvent::Change = event {
                    drawer.search_query = drawer.folder_search_state.read(cx).text().to_string();
                    cx.notify();
                }
            },
        )
        .detach();

        cx.subscribe(
            &file_filter_state,
            |drawer, _input, event: &ui::input::InputEvent, cx| {
                if let ui::input::InputEvent::Change = event {
                    drawer.file_filter_query = drawer.file_filter_state.read(cx).text().to_string();
                    cx.notify();
                }
            },
        )
        .detach();

        let commit_picker = cx.new(|cx| CommitPicker::new(Vec::new(), window, cx));
        cx.subscribe(
            &commit_picker,
            |drawer, _picker, event: &CommitSelected, cx| {
                crate::handlers::handle_select_deleted_commit(
                    drawer,
                    &crate::utils::actions::SelectDeletedCommit {
                        commit: event.0.clone(),
                    },
                    cx,
                );
            },
        )
        .detach();

        let operations = FileOperations::new();
        let mut fs_metadata = FsMetadataManager::new();
        if let Some(ref p) = project_path {
            crate::handlers::load_folder_colors(&mut fs_metadata, p, cx);
        }
        let folder_tree = if picking {
            None
        } else {
            crate::preload::take_preloaded_tree()
                .or_else(|| project_path.as_ref().and_then(|p| FolderNode::from_path(p)))
        };

        let view_mode = ViewMode::from_key(&Self::persisted_choice("view_mode", "grid"));
        let sort_by = match Self::persisted_choice("sort_by", "name").as_str() {
            "modified" => SortBy::Modified,
            "size" => SortBy::Size,
            "type" => SortBy::Type,
            _ => SortBy::Name,
        };
        let sort_order = match Self::persisted_choice("sort_order", "ascending").as_str() {
            "descending" => SortOrder::Descending,
            _ => SortOrder::Ascending,
        };
        let show_hidden_files = engine_state::settings::global_config()
            .get(
                engine_state::settings::NS_EDITOR,
                "file_manager",
                "show_hidden_files",
            )
            .ok()
            .and_then(|value| value.as_bool().ok())
            .unwrap_or(false);

        let mut this = Self {
            picker,
            folder_tree,
            project_path: project_path.clone(),
            selected_folder: project_path.clone(),
            selected_items: HashSet::new(),
            checking_delete: HashSet::new(),
            moving: HashSet::new(),
            selection_anchor: None,
            focus_handle: cx.focus_handle(),
            operations,
            fs_metadata,
            hovered_drop_folder: None,
            show_drop_hint: false,
            breadcrumb_hover_timer: None,
            breadcrumb_hover_path: None,
            breadcrumb_hover_bounds: None,
            asset_drag_emitted: false,
            resizable_state,
            renaming_item: None,
            rename_input_state,
            view_mode,
            sort_by,
            sort_order,
            search_query: String::new(),
            folder_search_state,
            file_filter_query: String::new(),
            file_filter_state,
            directory_cache: None,
            shown_items: Default::default(),
            directory_cache_dirty: true,
            directory_load: None,
            tree_files: Default::default(),
            content_revision: 0,
            pending_reveal: None,
            fs_event_listener: None,
            disk_listener: None,
            folder_tree_refresh: None,
            folder_tree_stale: false,
            import_watch: None,
            import_states: Default::default(),
            show_hidden_files: picking || show_hidden_files,
            type_filter: None,
            clipboard: None,
            copying: HashSet::new(),
            deleted_files_load: None,
            registered_file_types: Vec::new(),
            grid_scroll_handle: UniformListScrollHandle::new(),
            list_scroll_handle: UniformListScrollHandle::new(),
            grid_scrollbar_state: ScrollbarState::default(),
            list_scrollbar_state: ScrollbarState::default(),
            thumbnails: std::collections::HashMap::new(),
            thumbnail_cache_root: project_path
                .as_deref()
                .map(std::path::PathBuf::from)
                .unwrap_or_else(|| {
                    std::env::current_dir().unwrap_or_else(|_| std::path::PathBuf::from("."))
                }),
            show_deleted_files: false,
            selected_deleted_commit: None,
            history: Default::default(),
            deleted_files: Rc::default(),
            recent_commits: Vec::new(),
            commit_picker,
            folder_tree_hidden: false,
            sync_badges: crate::utils::sync_badge::SyncBadges::new(cx),
            mount_problems: project_path
                .as_deref()
                .map(engine_fs::virtual_fs::mount_problems)
                .unwrap_or_default(),
        };

        if picking {
            this.start_picker(window, cx);
            return this;
        }

        // File events arrive in bursts (a generated project, a checkout):
        // take every queued one, then update once. The folder tree is rebuilt
        // by a task, never here on the UI thread.
        this.fs_event_listener = Some(cx.spawn(async move |drawer, cx| {
            use tokio::sync::broadcast::error::{RecvError, TryRecvError};
            let mut rx = engine_fs::subscribe();
            loop {
                let mut events = Vec::new();
                // `None` stands for events that were dropped because this
                // listener fell behind: treat them as a structural change.
                match rx.recv().await {
                    Ok(event) => events.push(Some(event)),
                    Err(RecvError::Lagged(_)) => events.push(None),
                    Err(RecvError::Closed) => break,
                }
                loop {
                    match rx.try_recv() {
                        Ok(event) => events.push(Some(event)),
                        Err(TryRecvError::Lagged(_)) => events.push(None),
                        Err(TryRecvError::Empty | TryRecvError::Closed) => break,
                    }
                }
                let alive = drawer.update(cx, |drawer, cx| {
                    let Some(project_root) = drawer.project_path.clone() else {
                        return;
                    };
                    let mut touched = false;
                    let mut structural = false;
                    for event in &events {
                        match event {
                            Some(event) => {
                                if !event.path.starts_with(&project_root)
                                    || engine_fs::file_index::is_unindexed_path(
                                        &project_root,
                                        &event.path,
                                    )
                                {
                                    continue;
                                }
                                touched = true;
                                structural |=
                                    !matches!(event.kind, engine_fs::FsChangeKind::Modified);
                            }
                            None => {
                                touched = true;
                                structural = true;
                            }
                        }
                    }
                    if !touched {
                        return;
                    }
                    drawer.mark_directory_cache_dirty();
                    if structural {
                        drawer.refresh_folder_tree(cx);
                    }
                    cx.notify();
                });
                if alive.is_err() {
                    break;
                }
            }
        }));

        // What another program writes is in the file index but sends no file
        // event: the watcher only says that something on disk changed.
        this.disk_listener = Some(cx.spawn(async move |drawer, cx| {
            use tokio::sync::broadcast::error::RecvError;
            let mut changes = engine_fs::events::subscribe_disk_changes();
            while !matches!(changes.recv().await, Err(RecvError::Closed)) {
                let alive = drawer.update(cx, |drawer, cx| drawer.refresh(cx));
                if alive.is_err() {
                    break;
                }
            }
        }));

        if let Some(root) = this.project_path.clone() {
            crate::utils::references::read_ahead(root);
        }
        this.scan_for_imports(window, cx);
        this.import_watch = this.watch_for_imports(window, cx);
        this
    }

    pub fn new_in_window(
        project_path: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new(project_path, window, cx)
    }

    pub fn update_file_types(&mut self, file_types: Vec<plugin_editor_api::FileTypeDefinition>) {
        self.registered_file_types = file_types;
    }
}

impl EventEmitter<FileSelected> for FileManagerDrawer {}
impl EventEmitter<PopoutFileManagerEvent> for FileManagerDrawer {}
impl EventEmitter<DockFileManagerEvent> for FileManagerDrawer {}
impl EventEmitter<ui_types_common::DragEvent> for FileManagerDrawer {}

impl Render for FileManagerDrawer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_badges.begin_frame();
        if self.asset_drag_emitted && !cx.has_active_drag() {
            self.asset_drag_emitted = false;
            cx.emit(ui_types_common::DragEvent::AssetDragCancelled);
        }

        let picking = self.picker.is_some();
        ui::v_flex()
            .size_full()
            .track_focus(&self.focus_handle)
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .when(picking, |element| {
                element.on_key_down(cx.listener(|_, event: &KeyDownEvent, window, _| {
                    if event.keystroke.key == "escape" {
                        window.remove_window();
                    }
                }))
            })
            .when(!picking, |element| self.manager_actions(element, cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(render_content(self, window, cx)),
            )
            .when(picking, |element| element.child(self.picker_footer(cx)))
    }
}

impl FileManagerDrawer {
    fn manager_actions(&self, element: Div, cx: &mut Context<Self>) -> Div {
        element
            .key_context("FileManagerDrawer")
            .on_action(cx.listener(|this, _: &RefreshFileManager, _w, cx| {
                this.refresh_folder_tree(cx);
                this.mark_directory_cache_dirty();
                cx.notify();
            }))
            .on_action(cx.listener(|this, a: &FilterByType, _w, cx| {
                this.type_filter = Some(a.kind.clone()).filter(|kind| !kind.is_empty());
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleHiddenFiles, _w, cx| {
                this.show_hidden_files = !this.show_hidden_files;
                cx.notify();
            }))
            .on_action(cx.listener(|this, _: &ToggleDeletedFiles, _w, cx| {
                crate::handlers::handle_toggle_deleted_files(this, cx)
            }))
            .on_action(cx.listener(|_this, _: &PopoutFileManager, w, cx| {
                cx.emit(PopoutFileManagerEvent {
                    position: w.mouse_position(),
                });
            }))
            .on_action(cx.listener(|_, _: &DockFileManager, _w, cx| {
                cx.emit(DockFileManagerEvent);
            }))
            .on_action(cx.listener(|this, a: &OpenItem, _w, cx| {
                crate::handlers::handle_open_item(this, a, cx)
            }))
            .on_action(cx.listener(|this, a: &CreateAsset, _w, cx| {
                crate::handlers::handle_create_asset(this, a, cx)
            }))
            .on_action(cx.listener(|this, a: &NewFile, w, cx| {
                crate::handlers::handle_new_file(this, a, w, cx)
            }))
            .on_action(cx.listener(|this, a: &NewFolder, w, cx| {
                crate::handlers::handle_new_folder(this, a, w, cx)
            }))
            .on_action(cx.listener(|this, _: &DeleteItem, w, cx| {
                crate::handlers::handle_delete_item(this, w, cx)
            }))
            .on_action(cx.listener(|this, _: &RenameItem, w, cx| {
                crate::handlers::handle_rename_item(this, w, cx)
            }))
            .on_action(cx.listener(|this, _: &ui::input::Escape, _w, cx| {
                if this.renaming_item.is_some() {
                    this.renaming_item = None;
                    cx.notify();
                }
                crate::utils::cancel_drag(this, cx);
            }))
            .on_action(cx.listener(|this, _: &DuplicateItem, _w, cx| {
                crate::handlers::handle_duplicate_item(this, cx)
            }))
            .on_action(cx.listener(|this, a: &CopyClassToProject, _w, cx| {
                crate::handlers::handle_copy_class_to_project(this, a, cx)
            }))
            .on_action(
                cx.listener(|this, _: &crate::utils::actions::Copy, _w, cx| {
                    crate::handlers::handle_copy(this, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &crate::utils::actions::Cut, _w, cx| {
                crate::handlers::handle_cut(this, cx)
            }))
            .on_action(
                cx.listener(|this, _: &crate::utils::actions::Paste, _w, cx| {
                    crate::handlers::handle_paste(this, cx)
                }),
            )
            .on_action(
                cx.listener(|this, _: &crate::utils::actions::SelectAll, _w, cx| {
                    crate::handlers::handle_select_all(this, cx)
                }),
            )
            .on_action(cx.listener(|this, a: &OpenInFileManager, _w, cx| {
                crate::handlers::handle_open_in_file_manager(this, a, cx)
            }))
            .on_action(cx.listener(|this, a: &OpenTerminalHere, _w, cx| {
                crate::handlers::handle_open_terminal_here(this, a, cx)
            }))
            .on_action(cx.listener(|this, a: &ReimportSource, w, cx| {
                crate::utils::import_state::handle_reimport_source(this, a, w, cx)
            }))
            .on_action(
                cx.listener(|this, a: &crate::utils::actions::SetAssetSwitch, w, cx| {
                    crate::utils::asset_switches::handle_set_asset_switch(this, a, w, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &plugin_editor_api::Undo, w, cx| {
                crate::utils::history::handle_undo(this, w, cx)
            }))
            .on_action(cx.listener(|this, _: &plugin_editor_api::Redo, w, cx| {
                crate::utils::history::handle_redo(this, w, cx)
            }))
            .on_action(cx.listener(|this, a: &ExportAsset, w, cx| {
                crate::utils::export::handle_export_asset(this, a, w, cx)
            }))
            .on_action(cx.listener(|this, a: &ImportSource, w, cx| {
                crate::utils::import_state::handle_import_source(this, a, w, cx)
            }))
            .on_action(cx.listener(|this, a: &UnlinkSource, w, cx| {
                crate::utils::import_state::handle_unlink_source(this, a, w, cx)
            }))
            .on_action(cx.listener(|this, a: &ValidateAsset, _w, cx| {
                crate::handlers::handle_validate_asset(this, a, cx)
            }))
            .on_action(cx.listener(|this, a: &ToggleFavorite, _w, cx| {
                crate::handlers::handle_toggle_favorite(this, a, cx)
            }))
            .on_action(cx.listener(|this, a: &ToggleGitignore, _w, cx| {
                crate::handlers::handle_toggle_gitignore(this, a, cx)
            }))
            .on_action(cx.listener(|this, a: &ToggleHidden, _w, cx| {
                crate::handlers::handle_toggle_hidden(this, a, cx)
            }))
            .on_action(cx.listener(|this, a: &ShowReferences, w, cx| {
                crate::utils::references::handle_show_references(this, a, w, cx)
            }))
            .on_action(cx.listener(|this, a: &ShowHistory, _w, cx| {
                crate::handlers::handle_show_history(this, a, cx)
            }))
            .on_action(cx.listener(|this, a: &CheckMultiuserSync, _w, cx| {
                crate::handlers::handle_check_multiuser_sync(this, a, cx)
            }))
            .on_action(cx.listener(|this, a: &SetColorOverride, _w, cx| {
                crate::handlers::handle_set_color_override(this, a, cx)
            }))
            .on_action(cx.listener(|this, _: &ToggleDeletedFiles, _w, cx| {
                crate::handlers::handle_toggle_deleted_files(this, cx)
            }))
            .on_action(cx.listener(|this, a: &SelectDeletedCommit, _w, cx| {
                crate::handlers::handle_select_deleted_commit(this, a, cx)
            }))
            .on_action(cx.listener(|this, a: &RestoreFile, _w, cx| {
                crate::handlers::handle_restore_file(this, a, _w, cx)
            }))
            .when(!self.sync_badges.may_edit(), |element| {
                let warning =
                    crate::components::sync_badge::readable(cx.theme().warning, cx.theme());
                element.child(
                    ui::h_flex()
                        .w_full()
                        .gap_2()
                        .items_center()
                        .px_3()
                        .py_1()
                        .text_xs()
                        .bg(warning.opacity(0.12))
                        .child(
                            ui::Icon::new(ui::IconName::Lock)
                                .text_color(warning)
                                .size(tokens::ICON_ROW),
                        )
                        .child("Editing is disabled until your files are synced with the session."),
                )
            })
            .children(self.mount_problems.iter().map(|problem| {
                div()
                    .w_full()
                    .px_3()
                    .py_1()
                    .text_xs()
                    .bg(cx.theme().warning.opacity(0.15))
                    .text_color(cx.theme().warning)
                    .child(problem.clone())
            }))
    }
}
