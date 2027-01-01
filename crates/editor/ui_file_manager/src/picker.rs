//! Read-only picking variant of the File Manager window.

pub(crate) mod places;

use editor_task_queue::{TaskDescription, TaskDuration};
use engine_fs::picker::{Browser, Entry, Options, Scope, Selection};
use gpui::{prelude::*, *};
use rust_i18n::t;
use std::{collections::HashMap, path::PathBuf, sync::Arc};
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{InputEvent, InputState, TextInput},
    ActiveTheme as _, Disableable as _, Sizable as _,
};
use ui_common::{file_picker::Completion, in_task::InTask as _};

use crate::{utils::types::FileItem, FileManagerDrawer, FileManagerWindow};

pub(crate) fn open(
    title: &str,
    options: Options,
    completion: Completion,
    cx: &mut App,
) -> anyhow::Result<()> {
    let mut window_options = window_manager::default_window_options(1250.0, 680.0);
    let title: SharedString = title.to_owned().into();
    window_options.titlebar = Some(TitlebarOptions {
        title: Some(title.clone()),
        ..ui::TitleBar::title_bar_options()
    });
    cx.open_window(window_options, move |window, cx| {
        let drawer = cx.new(|cx| {
            let address = cx.new(|cx| InputState::new(window, cx).placeholder("Folder path"));
            FileManagerDrawer::new_in_mode(
                None,
                Some(PickerMode::new(options, completion, address)),
                window,
                cx,
            )
        });
        let picker = cx.new(|cx| FileManagerWindow::with_title(drawer, title, window, cx));
        cx.new(|cx| ui::Root::new(picker.into(), window, cx))
    })?;
    Ok(())
}

pub(crate) fn install_path_prompt(cx: &mut App) {
    cx.set_path_prompt_handler(|prompt, complete, cx| {
        let selection = match (prompt.files, prompt.directories) {
            (true, true) => Selection::FilesAndFolders,
            (true, false) => Selection::Files(Vec::new()),
            (false, true) => Selection::Folders,
            (false, false) => anyhow::bail!("A file or folder selection is required"),
        };
        let mut options = Options::new(Scope::Unsandboxed, selection);
        options.multiple = prompt.multiple;
        options.start_directory = engine_state::get_project_path().map(PathBuf::from);
        open(
            prompt.prompt.as_deref().unwrap_or("Select a path"),
            options,
            complete,
            cx,
        )
    });
}

pub(crate) struct PickerMode {
    options: Options,
    places: places::Sidebar,
    address: Entity<InputState>,
    browser: Option<Arc<Browser>>,
    entries: HashMap<PathBuf, EntryAccess>,
    error: Option<String>,
    busy: bool,
    completion: Option<Completion>,
    task: Option<Task<()>>,
}

#[derive(Clone, Copy)]
pub(crate) struct EntryAccess {
    pub selectable: bool,
    pub can_open: bool,
}

impl PickerMode {
    pub(crate) fn new(
        options: Options,
        completion: Completion,
        address: Entity<InputState>,
    ) -> Self {
        Self {
            options,
            places: places::Sidebar::default(),
            address,
            browser: None,
            entries: HashMap::new(),
            error: None,
            busy: false,
            completion: Some(completion),
            task: None,
        }
    }
}

impl Drop for PickerMode {
    fn drop(&mut self) {
        if let Some(complete) = self.completion.take() {
            complete(None);
        }
    }
}

impl FileManagerDrawer {
    pub(crate) fn start_picker(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        cx.subscribe_in(
            &self.picker.as_ref().expect("picker mode").address,
            window,
            |drawer, input, event, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let folder = PathBuf::from(input.read(cx).value().to_string());
                    drawer.navigate_picker(Some(folder), window, cx);
                }
            },
        )
        .detach();
        self.focus_handle.focus(window, cx);
        self.navigate_picker(None, window, cx);
    }

    pub(crate) fn navigate_picker(
        &mut self,
        target: Option<PathBuf>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(picker) = &mut self.picker else {
            return;
        };
        if picker.busy {
            return;
        }
        picker.busy = true;
        picker.error = None;
        let browser = picker.browser.clone();
        let options = picker.options.clone();
        let handle = window.window_handle();
        picker.task = Some(cx.try_in_task(
            TaskDescription::new("Browse files", "filesystem", TaskDuration::Short),
            move |task| {
                task.set_phase("Listing folder");
                let sidebar_locations =
                    browser.is_none().then(|| places::locations(&options.scope));
                let browser = match browser {
                    Some(browser) => browser,
                    None => Arc::new(Browser::new(options)?),
                };
                let folder = match target {
                    Some(folder) => folder,
                    None => browser.initial_directory()?,
                };
                let entries = browser.list(&folder)?;
                Ok::<_, anyhow::Error>((browser, folder, entries, sidebar_locations))
            },
            move |drawer, result, cx| {
                let Some(picker) = &mut drawer.picker else {
                    return;
                };
                picker.busy = false;
                match result.unwrap_or_else(|failed| Err(anyhow::anyhow!(failed.to_string()))) {
                    Ok((browser, folder, entries, sidebar_locations)) => {
                        if let Some(locations) = sidebar_locations {
                            picker.places.locations = locations;
                        }
                        apply_listing(drawer, browser, folder, entries, handle, cx)
                    }
                    Err(error) => picker.error = Some(error.to_string()),
                }
                cx.notify();
            },
        ));
        cx.notify();
    }

    pub(crate) fn picker_entry(&self, item: &FileItem) -> Option<EntryAccess> {
        self.picker.as_ref().map(|picker| {
            picker
                .entries
                .get(&item.path)
                .copied()
                .unwrap_or(EntryAccess {
                    selectable: false,
                    can_open: false,
                })
        })
    }

    /// The same activation handler serves the grid, tiles and list rows.
    pub(crate) fn activate_entry(
        &mut self,
        item: &FileItem,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(access) = self.picker_entry(item) {
            let picker = self
                .picker
                .as_ref()
                .expect("entry policy belongs to picker mode");
            if picker.busy {
                return;
            }
            if access.can_open && event.click_count == 2 {
                self.navigate_picker(Some(item.path.clone()), window, cx);
            } else if access.selectable && event.click_count == 2 {
                let paths = if self.selected_items.contains(&item.path) {
                    let mut paths: Vec<_> = self.selected_items.iter().cloned().collect();
                    paths.sort();
                    paths
                } else {
                    vec![item.path.clone()]
                };
                self.confirm_picker(paths, window, cx);
            } else if access.selectable {
                let modifiers = if picker.options.multiple {
                    event.modifiers
                } else {
                    Modifiers::default()
                };
                crate::handlers::handle_item_click(self, item, &modifiers, cx);
            }
        } else if event.click_count == 2 {
            crate::handlers::handle_item_double_click(self, item, cx);
        } else {
            crate::handlers::handle_item_click(self, item, &event.modifiers, cx);
        }
    }

    fn confirm_picker(&mut self, paths: Vec<PathBuf>, window: &Window, cx: &mut Context<Self>) {
        let Some(picker) = &mut self.picker else {
            return;
        };
        if picker.busy || paths.is_empty() {
            return;
        }
        let Some(browser) = picker.browser.clone() else {
            return;
        };
        picker.busy = true;
        picker.error = None;
        let handle = window.window_handle();
        picker.task = Some(cx.try_in_task(
            TaskDescription::new("Confirm file selection", "filesystem", TaskDuration::Short),
            move |task| {
                task.set_phase("Checking selected paths");
                browser.validate(&paths).map(|()| paths)
            },
            move |drawer, result, cx| {
                let Some(picker) = &mut drawer.picker else {
                    return;
                };
                picker.busy = false;
                match result.unwrap_or_else(|failed| Err(anyhow::anyhow!(failed.to_string()))) {
                    Ok(paths) => {
                        if let Some(complete) = picker.completion.take() {
                            complete(Some(paths));
                        }
                        let _ = handle.update(cx, |_, window, _| window.remove_window());
                    }
                    Err(error) => picker.error = Some(error.to_string()),
                }
                cx.notify();
            },
        ));
        cx.notify();
    }

    pub(crate) fn picker_navigation(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let picker = self
            .picker
            .as_ref()
            .expect("picker navigation requires picker mode");
        let root = picker
            .browser
            .as_ref()
            .and_then(|browser| browser.root())
            .map(ToOwned::to_owned);
        let up = self
            .selected_folder
            .as_ref()
            .filter(|folder| Some(*folder) != root.as_ref())
            .and_then(|folder| folder.parent())
            .filter(|parent| !parent.as_os_str().is_empty())
            .map(ToOwned::to_owned);
        h_flex()
            .flex_1()
            .min_w_0()
            .gap_2()
            .child(
                Button::new("up")
                    .label("Up")
                    .small()
                    .disabled(picker.busy || up.is_none())
                    .on_click(cx.listener(move |drawer, _, window, cx| {
                        if let Some(path) = &up {
                            drawer.navigate_picker(Some(path.clone()), window, cx);
                        }
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(TextInput::new(&picker.address).small()),
            )
    }

    pub(crate) fn picker_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let picker = self
            .picker
            .as_ref()
            .expect("picker footer requires picker mode");
        let current_folder = self.selected_items.is_empty()
            && matches!(
                picker.options.selection,
                Selection::Folders | Selection::FilesAndFolders
            );
        let mut paths: Vec<_> = self.selected_items.iter().cloned().collect();
        if current_folder {
            paths.extend(self.selected_folder.clone());
        }
        paths.sort();
        let status = if picker.busy {
            "Working…".to_owned()
        } else if let Some(error) = &picker.error {
            error.clone()
        } else {
            match &picker.options.selection {
                Selection::Files(extensions) if !extensions.is_empty() => {
                    format!("File types · {}", extensions.join(", "))
                }
                Selection::Folders => "Folders".to_owned(),
                _ => String::new(),
            }
        };
        h_flex()
            .justify_between()
            .gap_3()
            .px_3()
            .py_2()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(status),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("cancel")
                            .label(t!("FileManager.Import.Cancel").to_string())
                            .on_click(|_, window, _| window.remove_window()),
                    )
                    .child(
                        Button::new("select")
                            .primary()
                            .label(if current_folder {
                                "Select This Folder"
                            } else {
                                "Select"
                            })
                            .disabled(picker.busy || paths.is_empty())
                            .on_click(cx.listener(move |drawer, _, window, cx| {
                                drawer.confirm_picker(paths.clone(), window, cx)
                            })),
                    ),
            )
    }
}

fn apply_listing(
    drawer: &mut FileManagerDrawer,
    browser: Arc<Browser>,
    folder: PathBuf,
    entries: Vec<Entry>,
    handle: AnyWindowHandle,
    cx: &mut Context<FileManagerDrawer>,
) {
    let Some(picker) = &mut drawer.picker else {
        return;
    };
    places::record_recent(folder.clone(), cx);
    picker.browser = Some(browser);
    picker.entries = entries
        .iter()
        .map(|entry| {
            (
                entry.path.clone(),
                EntryAccess {
                    selectable: entry.selectable,
                    can_open: entry.can_open,
                },
            )
        })
        .collect();
    let items: Vec<FileItem> = entries
        .into_iter()
        .map(|entry| FileItem {
            path: entry.path,
            name: entry.name,
            file_type_def: None,
            is_folder: entry.is_dir,
            class_language: None,
            size: entry.size,
            modified: entry.modified.and_then(|seconds| {
                std::time::UNIX_EPOCH.checked_add(std::time::Duration::from_secs(seconds))
            }),
            is_ghost: false,
            restore_commit: None,
            read_only_mount: None,
        })
        .collect();
    let path = folder.to_string_lossy().into_owned();
    drawer.selected_folder = Some(folder.clone());
    drawer.selected_items.clear();
    drawer.selection_anchor = None;
    drawer.file_filter_query.clear();
    drawer.directory_cache = Some((folder, items.into()));
    drawer.grid_scroll_handle = UniformListScrollHandle::new();
    drawer.list_scroll_handle = UniformListScrollHandle::new();
    let address = picker.address.clone();
    let filter = drawer.file_filter_state.clone();
    let _ = handle.update(cx, |_, window, cx| {
        address.update(cx, |input, cx| input.set_value_silent(path, window, cx));
        filter.update(cx, |input, cx| input.set_value("", window, cx));
    });
}
