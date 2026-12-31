//! The import window.
//!
//! One window for all the files an import was asked for, whatever their
//! formats: which files, the settings of each format, and what happens to the
//! source files. Once the import starts, the same window shows how it goes
//! ([`results`]).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use asset_import::{ImportMode, ImportRequest};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::notification::Notification;
use ui::radio::Radio;
use ui::{h_flex, v_flex, ActiveTheme as _, ContextModal as _, Disableable as _, TitleBar};
use window_manager::{default_window_options, PulsarWindow};

use crate::utils::actions::{CloseImportWindow, StartImport};

mod files;
mod presets;
mod preview;
mod results;
mod settings;

use files::SourceFile;
pub(crate) use presets::save_presets;
use presets::NewPreset;
use preview::Preview;
use results::Results;
pub(crate) use results::{tell_host, Ended};
use settings::{FieldInput, Format};

/// The key context of the window, for its shortcuts.
pub(crate) const KEY_CONTEXT: &str = "ImportWindow";

type FilesByFormat = BTreeMap<String, Vec<PathBuf>>;

/// The open import windows, one per project at most.
#[derive(Default)]
struct OpenWindows(HashMap<PathBuf, (WeakEntity<ImportConfigurator>, AnyWindowHandle)>);

impl Global for OpenWindows {}

/// The project's import window, if one is open.
fn open_window(
    project_root: &Path,
    cx: &mut App,
) -> Option<(Entity<ImportConfigurator>, AnyWindowHandle)> {
    let (view, window) = cx.default_global::<OpenWindows>().0.get(project_root)?;
    Some((view.upgrade()?, *window))
}

/// Offer to import `sources` (project files by lower-case extension) in the
/// project's import window, which opens or gets them added. `host` is the
/// window that asks: it hears how the import ended if the import window is
/// closed by then.
pub fn offer_import(
    project_root: PathBuf,
    by_ext: FilesByFormat,
    host: AnyWindowHandle,
    cx: &mut App,
) {
    offer(project_root, by_ext, Offer::Asked, host, cx);
}

/// [`offer_import`] for files a scan found a while ago: those that are gone,
/// linked or ignored by now are left out.
pub(crate) fn offer_found_files(
    project_root: PathBuf,
    by_ext: FilesByFormat,
    host: AnyWindowHandle,
    cx: &mut App,
) {
    offer(project_root, by_ext, Offer::Found, host, cx);
}

/// [`offer_found_files`], imported at once with the settings of the last
/// import. The window shows how that goes, or what stands in the way: it
/// does not start when an asset would be replaced.
pub(crate) fn import_with_last_settings(
    project_root: PathBuf,
    by_ext: FilesByFormat,
    host: AnyWindowHandle,
    cx: &mut App,
) {
    offer(project_root, by_ext, Offer::FoundWithLast, host, cx);
}

#[derive(Clone, Copy, PartialEq)]
enum Offer {
    /// The user picked the files.
    Asked,
    /// A scan found them, a while ago.
    Found,
    /// As [`Self::Found`], and the import starts with the last settings.
    FoundWithLast,
}

fn offer(
    project_root: PathBuf,
    mut by_ext: FilesByFormat,
    how: Offer,
    host: AnyWindowHandle,
    cx: &mut App,
) {
    // Files dropped into the project set off a scan, which would offer them a
    // second time.
    for sources in by_ext.values() {
        crate::utils::import_scan::mark_offered(&project_root, sources);
    }
    if let Some((view, _)) = open_window(&project_root, cx) {
        // A companion's offer is about all the files of a format.
        for format in &view.read(cx).formats {
            if let Some(sources) = by_ext.get_mut(&format.ext) {
                let shown = format.files.iter().map(|file| file.path.clone());
                sources.extend(shown);
                sources.sort();
                sources.dedup();
            }
        }
    }
    // Sizes, existing assets and companions are read from the disk.
    let (tx, rx) = smol::channel::bounded(1);
    let root = project_root.clone();
    editor_task_queue::global().submit(
        editor_task_queue::TaskDescription::new(
            "Look for import extras",
            "import",
            editor_task_queue::TaskDuration::Short,
        ),
        move |_| {
            if how != Offer::Asked {
                by_ext = asset_import::still_unlinked(&root, by_ext);
            }
            let mut presets = asset_import::ImportPresets::load(&root).formats;
            let formats: Vec<Format> = by_ext
                .into_iter()
                .filter_map(|(ext, sources)| {
                    let presets = presets.remove(&ext).unwrap_or_default();
                    Format::read(&root, ext, &sources, presets)
                })
                .collect();
            let _ = tx.send_blocking(formats);
            Ok::<(), String>(())
        },
    );
    cx.spawn(async move |cx| {
        // A closed channel means the task failed; its log says why.
        if let Ok(formats) = rx.recv().await {
            let start = how == Offer::FoundWithLast;
            cx.update(|cx| show(project_root, formats, start, host, cx));
        }
    })
    .detach();
}

/// Show `formats` in the project's import window. With `start`, a new window
/// starts the import with the last settings.
fn show(
    project_root: PathBuf,
    formats: Vec<Format>,
    start: bool,
    host: AnyWindowHandle,
    cx: &mut App,
) {
    use ui_common::PulsarWindowExt as _;
    if formats.is_empty() {
        let message = t!("FileManager.Import.NothingLeft").to_string();
        let _ = host.update(cx, |_, window, cx| {
            window.push_notification(Notification::info(message), cx);
        });
        return;
    }
    let Some((view, window)) = open_window(&project_root, cx) else {
        ImportConfigurator::open_additional(
            ImportConfiguratorParams {
                project_root,
                formats,
                start,
                host,
            },
            cx,
        );
        return;
    };
    if view.read(cx).results.is_some() {
        // It shows an import that runs. These files wait in the message.
        let with_last = formats
            .iter()
            .filter(|format| format.presets.last.is_some());
        let with_last = with_last.map(|format| format.ext.clone()).collect();
        let by_ext = formats
            .into_iter()
            .map(|format| {
                let files = format.files.into_iter().map(|file| file.path);
                (format.ext, files.collect())
            })
            .collect();
        crate::utils::import_scan::announce_new_files(project_root, by_ext, with_last, host, cx);
        return;
    }
    view.update(cx, |view, cx| view.add(formats, cx));
    let _ = window.update(cx, |_, window, _| window.activate_window());
}

/// Parameters for opening the import window.
pub struct ImportConfiguratorParams {
    project_root: PathBuf,
    formats: Vec<Format>,
    /// Import at once, with the last settings.
    start: bool,
    host: AnyWindowHandle,
}

/// A row in the list of files.
#[derive(Clone, Copy)]
enum Row {
    Format(usize),
    /// A format and one of its files.
    File(usize, usize),
}

pub struct ImportConfigurator {
    project_root: PathBuf,
    formats: Vec<Format>,
    /// The text boxes that showed so far, by format and field key.
    inputs: HashMap<(String, String), FieldInput>,
    /// The format whose settings show.
    selected: usize,
    mode: ImportMode,
    /// The list of files, one entry per row.
    rows: Vec<Row>,
    /// Assets that two or more checked files would write.
    contested: HashSet<PathBuf>,
    /// The preset that is given a name, if one is.
    new_preset: Option<NewPreset>,
    /// What the last preview that was asked for says.
    preview: Option<Preview>,
    /// How the import goes, once it started.
    results: Option<Results>,
    focus_handle: FocusHandle,
    host: AnyWindowHandle,
}

impl ImportConfigurator {
    fn new(params: ImportConfiguratorParams, cx: &mut Context<Self>) -> Self {
        let mut this = Self {
            project_root: params.project_root,
            formats: params.formats,
            inputs: HashMap::new(),
            selected: 0,
            mode: ImportMode::Link,
            rows: Vec::new(),
            contested: HashSet::new(),
            new_preset: None,
            preview: None,
            results: None,
            focus_handle: cx.focus_handle(),
            host: params.host,
        };
        this.files_changed(cx);
        if params.start {
            this.apply_last(cx);
            // What would be replaced is for the user to see first.
            let mut files = this.formats.iter().flat_map(|format| &format.files);
            if !files.any(|file| file.replaces.is_some()) {
                this.start_import(cx);
            }
        }
        this
    }

    /// Add `found` to the files on offer. What the user already chose stays.
    fn add(&mut self, found: Vec<Format>, cx: &mut Context<Self>) {
        for format in found {
            match self.formats.iter_mut().find(|f| f.ext == format.ext) {
                Some(shown) => shown.merge(format),
                None => self.formats.push(format),
            }
        }
        self.files_changed(cx);
    }

    /// The files, or which of them are checked, changed.
    fn files_changed(&mut self, cx: &mut Context<Self>) {
        self.selected = self.selected.min(self.formats.len().saturating_sub(1));
        self.rows = (0..self.formats.len())
            .flat_map(|format| {
                let files = 0..self.formats[format].files.len();
                std::iter::once(Row::Format(format))
                    .chain(files.map(move |file| Row::File(format, file)))
            })
            .collect();
        let checked = self.formats.iter().flat_map(Format::checked);
        self.contested = files::contested_assets(checked);
        cx.notify();
    }

    fn checked_count(&self) -> usize {
        self.formats.iter().flat_map(Format::checked).count()
    }

    /// Whether the main button works.
    fn can_import(&self) -> bool {
        self.results.is_none()
            && self.checked_count() > 0
            && self.contested.is_empty()
            && !self.has_invalid_input()
    }

    /// Import the checked files, one request per format, and show how it goes.
    fn start_import(&mut self, cx: &mut Context<Self>) {
        if !self.can_import() {
            return;
        }
        self.remember_last(cx);
        let requests = self
            .formats
            .iter()
            .filter(|format| format.checked().next().is_some())
            .map(|format| ImportRequest {
                project_root: self.project_root.clone(),
                sources: format.checked().map(|file| file.path.clone()).collect(),
                mode: self.mode,
                options: format.options(),
                companions: format.enabled_companions(),
            })
            .collect();
        self.run(requests, cx);
    }

    /// Stop offering the checked files. The others stay in the window.
    fn ignore_checked(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let checked: Vec<PathBuf> = self
            .formats
            .iter()
            .flat_map(Format::checked)
            .map(|file| file.path.clone())
            .collect();
        if let Err(error) = asset_import::ignore_sources(&self.project_root, &checked) {
            let message = t!("FileManager.Import.IgnoreFailed", error = error).to_string();
            window.push_notification(Notification::error(message), cx);
            return;
        }
        for format in &mut self.formats {
            format.files.retain(|file| !file.checked);
        }
        self.formats.retain(|format| !format.files.is_empty());
        if self.formats.is_empty() {
            window.remove_window();
        } else {
            self.files_changed(cx);
        }
    }

    /// What happens to the source files: one card per answer.
    fn render_sources(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let card = |id: &'static str, mode: ImportMode, title: String, help: String| {
            let chosen = self.mode == mode;
            let theme = cx.theme();
            let (border, background) = if chosen {
                (theme.primary, theme.primary.opacity(0.1))
            } else {
                (theme.border, theme.transparent)
            };
            h_flex()
                .id(id)
                .flex_1()
                .min_w_0()
                .items_start()
                .gap_3()
                .p_3()
                .rounded(theme.radius)
                .border_1()
                .border_color(border)
                .bg(background)
                .cursor_pointer()
                .child(
                    Radio::new((id, 0_usize))
                        .checked(chosen)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.mode = mode;
                            cx.notify();
                        })),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(title),
                        )
                        .child(help_text(help, cx)),
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.mode = mode;
                    cx.notify();
                }))
        };
        h_flex()
            .flex_none()
            .items_stretch()
            .gap_3()
            .p_4()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(card(
                "import-keep",
                ImportMode::Link,
                t!("FileManager.Import.Keep").to_string(),
                t!("FileManager.Import.KeepHelp").to_string(),
            ))
            .child(card(
                "import-convert",
                ImportMode::ConvertInPlace,
                t!("FileManager.Import.ConvertOnce").to_string(),
                t!("FileManager.Import.ConvertOnceHelp").to_string(),
            ))
    }

    fn render_buttons(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.checked_count();
        let convert = self.mode == ImportMode::ConvertInPlace;
        let label = match (convert, count) {
            (false, 1) => t!("FileManager.Import.ImportOne"),
            (false, _) => t!("FileManager.Import.ImportMany", count = count),
            (true, 1) => t!("FileManager.Import.ConvertOne"),
            (true, _) => t!("FileManager.Import.ConvertMany", count = count),
        };
        let blocked = (!self.contested.is_empty())
            .then(|| help_text(t!("FileManager.Import.Contested").to_string(), cx));
        h_flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_4()
            .py_3()
            .border_t_1()
            .border_color(cx.theme().border)
            .child(div().flex_1().min_w_0().children(blocked))
            .child(
                Button::new("import-never")
                    .label(t!("FileManager.Import.Never").to_string())
                    .tooltip(t!("FileManager.Import.NeverHelp").to_string())
                    .ghost()
                    .disabled(count == 0)
                    .on_click(cx.listener(|this, _, window, cx| this.ignore_checked(window, cx))),
            )
            .child(
                Button::new("import-later")
                    .label(t!("FileManager.Import.Later").to_string())
                    .tooltip(t!("FileManager.Import.LaterHelp").to_string())
                    .outline()
                    .on_click(|_, window, _| window.remove_window()),
            )
            .child(
                Button::new("import-start")
                    .label(label.to_string())
                    .primary()
                    .disabled(!self.can_import())
                    .on_click(cx.listener(|this, _, _, cx| this.start_import(cx))),
            )
    }
}

impl PulsarWindow for ImportConfigurator {
    type Params = ImportConfiguratorParams;

    fn window_name() -> &'static str {
        "ImportConfigurator"
    }

    fn window_options(_: &Self::Params) -> gpui::WindowOptions {
        default_window_options(1040.0, 760.0)
    }

    fn build(
        params: Self::Params,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> gpui::Entity<Self> {
        window.set_window_title(&window_title());
        let project_root = params.project_root.clone();
        let view = cx.new(|cx| ImportConfigurator::new(params, cx));
        cx.default_global::<OpenWindows>()
            .0
            .insert(project_root, (view.downgrade(), window.window_handle()));
        // The window's shortcuts reach it only while something in it has focus.
        view.focus_handle(cx).focus(window, cx);
        view
    }
}

impl Focusable for ImportConfigurator {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ImportConfigurator {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = if self.results.is_some() {
            vec![self.render_results(cx).into_any_element()]
        } else {
            let choices = h_flex()
                .flex_1()
                .min_h_0()
                .items_stretch()
                .child(self.render_files(cx))
                .child(self.render_settings(window, cx));
            vec![
                choices.into_any_element(),
                self.render_sources(cx).into_any_element(),
                self.render_buttons(cx).into_any_element(),
            ]
        };
        v_flex()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|this, _: &CloseImportWindow, window, cx| {
                if !this.stop_naming(window, cx) {
                    window.remove_window();
                }
            }))
            .on_action(cx.listener(|this, _: &StartImport, window, cx| {
                // Enter belongs to what has focus: a number field takes its
                // value, a button is pressed.
                if this.focus_handle.is_focused(window) {
                    this.start_import(cx);
                } else {
                    cx.propagate();
                }
            }))
            .size_full()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(TitleBar::new().child(window_title()))
            .children(content)
    }
}

/// The name of the window, in its title bar and in the taskbar.
fn window_title() -> String {
    t!("FileManager.Import.WindowTitle").to_string()
}

/// Small explaining text. Lighter than the theme's muted colour, which is too
/// faint for sentences of this size.
fn help_text(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .text_xs()
        .text_color(cx.theme().foreground.opacity(HELP_OPACITY))
        .child(text.into())
}

const HELP_OPACITY: f32 = 0.75;

/// A heading over a group of rows.
fn group_heading(text: impl Into<SharedString>, cx: &App) -> Div {
    help_text(text, cx)
        .font_weight(FontWeight::SEMIBOLD)
        .pb_1()
        .border_b_1()
        .border_color(cx.theme().border)
}

/// A source's file name, and its folder in the project (empty for a file at
/// the project's root).
fn name_and_folder(project_root: &Path, source: &Path) -> (String, String) {
    let key = asset_import::db::relative_key(project_root, source);
    match key.rsplit_once('/') {
        Some((folder, name)) => (name.to_owned(), folder.to_owned()),
        None => (key, String::new()),
    }
}

#[cfg(test)]
mod tests;
