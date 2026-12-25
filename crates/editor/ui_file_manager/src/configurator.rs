//! Import configurator modal.
//!
//! Shown for importable files of the project: dropped into it, found by a scan,
//! or picked with Import… in the content drawer. Lists the files, renders the
//! format's import-options schema using the engine's reflection-based property
//! editors, and on confirm converts each source to a native asset with the
//! chosen options.

use std::any::Any;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use pulsar_reflection::{RuntimeTypeInfo, RUNTIME_TYPE_REGISTRY};
use rust_i18n::t;
use serde_json::Value as JsonValue;
use ui::checkbox::Checkbox;
use ui::notification::Notification;
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, ActiveTheme as _, ContextModal as _, TitleBar,
};
use ui_common::reflected_properties_panel::PropertyStateManager;
use ui_common::render_property_row_runtime;
use window_manager::{default_window_options, PulsarWindow};

use asset_import::{ImportField, OptionsSchema};

use crate::utils::actions::CloseImportWindow;

/// The key context of the window, for its shortcuts.
pub(crate) const KEY_CONTEXT: &str = "ImportWindow";

/// The height of a row in the list of files, and how many show at once: the
/// half row says that the list scrolls.
const FILE_ROW_HEIGHT: f32 = 20.0;
const FILE_ROWS_SHOWN: f32 = 5.5;

/// Parameters for opening the import configurator as its own window: one
/// window per source format, covering every source of that format.
pub struct ImportConfiguratorParams {
    pub project_root: PathBuf,
    /// Source files already inside the project.
    pub sources: Vec<PathBuf>,
    /// Lower-case extension all `sources` share (e.g. `fbx`).
    pub ext: String,
    pub schema: OptionsSchema,
    /// Extra work plugins offer for these sources, each with whether the user
    /// has it switched on.
    pub companions: Vec<(asset_import::CompanionOffer, bool)>,
    /// The window the import was offered from, which shows that it started.
    pub host: AnyWindowHandle,
}

thread_local! {
    /// Configurators waiting for the open one to close, so formats are
    /// configured one after another rather than in a pile of windows.
    static PENDING: std::cell::RefCell<std::collections::VecDeque<ImportConfiguratorParams>> =
        const { std::cell::RefCell::new(std::collections::VecDeque::new()) };
    static OPEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Offer to import `sources` (project files), grouped by extension: one
/// configurator per format, shown in turn. Formats whose importer advertises
/// no options are linked straight away with defaults. `host` is the window
/// that asks; it shows that an import started.
pub fn offer_import(
    project_root: PathBuf,
    by_ext: std::collections::BTreeMap<String, Vec<PathBuf>>,
    host: AnyWindowHandle,
    cx: &mut App,
) {
    // Files dropped into the project set off a scan, which would offer them a
    // second time.
    for sources in by_ext.values() {
        crate::utils::import_scan::mark_offered(&project_root, sources);
    }
    // Companions look through the folders around each source.
    let (tx, rx) = smol::channel::bounded(1);
    editor_task_queue::global().submit(
        editor_task_queue::TaskDescription::new(
            "Look for import extras",
            "import",
            editor_task_queue::TaskDuration::Short,
        ),
        move |_| {
            let found: Vec<_> = by_ext
                .into_iter()
                .map(|(ext, sources)| {
                    let companions = companions_for(&ext, &sources);
                    (ext, sources, companions)
                })
                .collect();
            let _ = tx.send_blocking(found);
            Ok::<(), String>(())
        },
    );
    cx.spawn(async move |cx| {
        // A closed channel means the task failed; its log says why.
        if let Ok(found) = rx.recv().await {
            cx.update(|cx| configure_imports(project_root, found, host, cx));
        }
    })
    .detach();
}

type Companions = Vec<(asset_import::CompanionOffer, bool)>;

/// The companions offered for `sources` of the format `ext`, each with its
/// default. Reads the disk.
fn companions_for(ext: &str, sources: &[PathBuf]) -> Companions {
    asset_import::importer_for(ext)
        .map(|i| asset_import::offers_for(i.id(), sources))
        .unwrap_or_default()
        .into_iter()
        .map(|offer| {
            let enabled = offer.offer.default_enabled;
            (offer, enabled)
        })
        .collect()
}

fn configure_imports(
    project_root: PathBuf,
    found: Vec<(String, Vec<PathBuf>, Companions)>,
    host: AnyWindowHandle,
    cx: &mut App,
) {
    for (ext, sources, companions) in found {
        let importer = asset_import::importer_for(&ext);
        let Some(schema) = importer.and_then(|i| i.options_schema(&ext)) else {
            announce_import(host, sources.len(), cx);
            asset_import::submit_import_with_companions(
                project_root.clone(),
                sources,
                asset_import::ImportMode::Link,
                Arc::new(parking_lot::Mutex::new(HashMap::new())),
                enabled_ids(&companions),
            );
            continue;
        };
        PENDING.with(|queue| {
            queue.borrow_mut().push_back(ImportConfiguratorParams {
                project_root: project_root.clone(),
                sources,
                ext,
                schema,
                companions,
                host,
            })
        });
    }
    open_next(cx);
}

fn enabled_ids(companions: &[(asset_import::CompanionOffer, bool)]) -> Vec<String> {
    companions
        .iter()
        .filter(|(_, enabled)| *enabled)
        .map(|(offer, _)| offer.companion_id.clone())
        .collect()
}

fn open_next(cx: &mut App) {
    use ui_common::PulsarWindowExt as _;
    if OPEN.with(|open| open.get()) {
        return;
    }
    if let Some(params) = PENDING.with(|queue| queue.borrow_mut().pop_front()) {
        OPEN.with(|open| open.set(true));
        ImportConfigurator::open(params, cx);
    }
}

pub struct ImportConfigurator {
    project_root: PathBuf,
    sources: Vec<PathBuf>,
    ext: String,
    fields: Vec<ImportField>,
    companions: Vec<(asset_import::CompanionOffer, bool)>,
    values_shared: Arc<parking_lot::Mutex<HashMap<String, Box<dyn Any + Send>>>>,
    /// Caches the current value of each field as JSON so that
    /// `render_field` can produce a `&dyn Any` that reflects the
    /// user's edits (via JSON deserialisation) rather than always
    /// passing the default — which would reset every editor each
    /// frame.
    field_json: Arc<Mutex<HashMap<String, JsonValue>>>,
    property_state: PropertyStateManager,
    focus_handle: FocusHandle,
    host: AnyWindowHandle,
}

impl ImportConfigurator {
    pub fn new(params: ImportConfiguratorParams, cx: &mut Context<Self>) -> Self {
        let values_shared = Arc::new(parking_lot::Mutex::new(HashMap::new()));
        let field_json = Arc::new(Mutex::new(HashMap::new()));

        // Whatever closes this window (a button, the title bar), the next
        // format's configurator opens.
        cx.on_release(|_this, cx| {
            OPEN.with(|open| open.set(false));
            open_next(cx);
        })
        .detach();

        Self {
            project_root: params.project_root,
            sources: params.sources,
            ext: params.ext,
            fields: params.schema.fields,
            companions: params.companions,
            values_shared,
            field_json,
            property_state: PropertyStateManager::new(),
            focus_handle: cx.focus_handle(),
            host: params.host,
        }
    }

    /// Queue one import task per source (they run in the Tasks window) and
    /// close. The user can follow progress and errors there.
    fn run_import(
        &mut self,
        mode: asset_import::ImportMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = self.sources.len();
        // The shared options map moves into the tasks; this window is done
        // with it.
        let options = std::mem::take(&mut *self.values_shared.lock());
        asset_import::submit_import_with_companions(
            self.project_root.clone(),
            self.sources.clone(),
            mode,
            Arc::new(parking_lot::Mutex::new(options)),
            enabled_ids(&self.companions),
        );
        announce_import(self.host, count, cx);
        window.remove_window();
    }

    /// Leave the sources alone and stop offering them.
    fn skip_forever(&mut self, window: &mut Window, _cx: &mut Context<Self>) {
        if let Err(error) = asset_import::ignore_sources(&self.project_root, &self.sources) {
            tracing::warn!(%error, "could not record ignored import sources");
        }
        window.remove_window();
    }

    /// The files the window imports: name and folder, scrolling past
    /// [`FILE_ROWS_SHOWN`].
    fn render_files(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.sources.len();
        let height = FILE_ROW_HEIGHT * (count as f32).min(FILE_ROWS_SHOWN);
        div()
            .flex_none()
            .p_2()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().border)
            .child(
                uniform_list(
                    "cfg-files",
                    count,
                    cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                        range
                            .filter_map(|index| {
                                Some(this.render_file(this.sources.get(index)?, cx))
                            })
                            .collect::<Vec<_>>()
                    }),
                )
                .h(px(height)),
            )
    }

    fn render_file(&self, source: &Path, cx: &App) -> Div {
        let (name, folder) = name_and_folder(&self.project_root, source);
        h_flex()
            .w_full()
            .h(px(FILE_ROW_HEIGHT))
            .gap_2()
            .text_sm()
            .child(
                div()
                    .flex_none()
                    .max_w(relative(0.6))
                    .truncate()
                    .text_color(cx.theme().foreground)
                    .child(name),
            )
            .child(help_text(folder, cx).flex_1().min_w_0().truncate())
    }

    fn render_field(
        &mut self,
        field: &ImportField,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let vs = self.values_shared.clone();
        let fj = self.field_json.clone();
        let k = field.key.clone();
        let type_info = field.type_info;

        // The user's edit when there is one: the editor is given its value on
        // every render, so the default would overwrite the edit.
        let edited = fj.lock().ok().and_then(|guard| guard.get(&k).cloned());
        let current_value = edited
            .and_then(|json| editor_value(type_info, json))
            .or_else(|| {
                let default = RUNTIME_TYPE_REGISTRY.serialize_json_for_any(field.default.as_ref());
                editor_value(type_info, default.ok()?)
            })
            .unwrap_or_else(|| {
                tracing::error!("import field {} default not reflectable", field.key);
                Box::new(())
            });

        let write_back = Arc::new(
            move |new_val: Box<dyn Any + Send>, _window: &mut Window, _cx: &mut App| {
                let mut v = vs.lock();
                v.insert(k.clone(), stored_value(type_info, new_val));
                if let Some(stored) = v.get(&k) {
                    if let Ok(json) = RUNTIME_TYPE_REGISTRY.serialize_json_for_any(stored.as_ref())
                    {
                        if let Ok(mut j) = fj.lock() {
                            j.insert(k.clone(), json);
                        }
                    }
                }
            },
        );

        let row = render_property_row_runtime(
            &mut self.property_state,
            "import",
            // One flat config panel -- the key IS the unique per-card identity.
            &field.key,
            &field.key,
            &field.label,
            &field.key,
            field.type_info,
            current_value.as_ref(),
            write_back,
            window,
            cx,
        );
        v_flex()
            .child(row)
            .when(!field.doc.is_empty(), |field_box| {
                field_box.child(help_text(field.doc.clone(), cx))
            })
            .into_any_element()
    }
}

/// The value of a field as its editor takes it. A choice is stored by name,
/// and its editor works with the index.
fn editor_value(type_info: &RuntimeTypeInfo, stored: JsonValue) -> Option<Box<dyn Any>> {
    let json = match (type_info.enum_variants(), stored.as_str()) {
        (Some(names), Some(name)) => names.iter().position(|n| *n == name)?.into(),
        _ => stored,
    };
    RUNTIME_TYPE_REGISTRY
        .deserialize_json_for_type(type_info, json)
        .ok()
}

/// The value of a field as an import stores it: the inverse of
/// [`editor_value`], a choice's index as its name.
fn stored_value(type_info: &RuntimeTypeInfo, edited: Box<dyn Any + Send>) -> Box<dyn Any + Send> {
    let name = type_info.enum_variants().and_then(|names| {
        let index = usize::try_from(*edited.downcast_ref::<u64>()?).ok()?;
        names.get(index)
    });
    match name {
        Some(name) => Box::new((*name).to_owned()),
        None => edited,
    }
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

impl PulsarWindow for ImportConfigurator {
    type Params = ImportConfiguratorParams;

    fn window_name() -> &'static str {
        "ImportConfigurator"
    }

    fn window_options(_: &Self::Params) -> gpui::WindowOptions {
        default_window_options(640.0, 860.0)
    }

    fn build(
        params: Self::Params,
        window: &mut gpui::Window,
        cx: &mut gpui::App,
    ) -> gpui::Entity<Self> {
        window.set_window_title(&window_title());
        let configurator = cx.new(|cx| ImportConfigurator::new(params, cx));
        // The window's shortcuts reach it only while something in it has focus.
        configurator.focus_handle(cx).focus(window, cx);
        configurator
    }
}

impl Focusable for ImportConfigurator {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ImportConfigurator {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.sources.len();
        let ext = self.ext.to_uppercase();
        let heading = if count == 1 {
            t!("FileManager.Import.HeadingOne", format = ext).to_string()
        } else {
            t!("FileManager.Import.Heading", count = count, format = ext).to_string()
        };

        let body = v_flex()
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .p_4()
            .child(
                v_flex()
                    .flex_none()
                    .gap_2()
                    .child(
                        div()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(cx.theme().foreground)
                            .child(heading),
                    )
                    .child(self.render_files(cx)),
            )
            .child(
                v_flex()
                    // Scrolling keeps its offset by id: without one the list
                    // clips, and options past the window cannot be reached.
                    .id("cfg-fields")
                    .flex_1()
                    .min_h_0()
                    .py_2()
                    .gap_2()
                    .overflow_y_scroll()
                    .children({
                        let fields = std::mem::take(&mut self.fields);
                        let result: Vec<_> = fields
                            .iter()
                            .map(|f| self.render_field(f, window, cx))
                            .collect();
                        self.fields = fields;
                        result
                    })
                    .children(self.companions.iter().enumerate().map(
                        |(index, (offer, enabled))| {
                            v_flex()
                                .gap_1()
                                .child(
                                    Checkbox::new(SharedString::from(format!(
                                        "cfg-companion-{}",
                                        offer.companion_id
                                    )))
                                    .label(offer.offer.label.clone())
                                    .checked(*enabled)
                                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                        this.companions[index].1 = *checked;
                                        cx.notify();
                                    })),
                                )
                                .child(help_text(offer.offer.description.clone(), cx).pl_6())
                        },
                    )),
            )
            .child(
                v_flex().pt_3().gap_1().children(
                    [
                        t!("FileManager.Import.LinkHelp"),
                        t!("FileManager.Import.ConvertHelp"),
                        t!("FileManager.Import.LaterHelp"),
                        t!("FileManager.Import.SkipHelp"),
                    ]
                    .map(|text| help_text(text.to_string(), cx)),
                ),
            )
            .child(
                h_flex()
                    .w_full()
                    .justify_end()
                    .gap_2()
                    .pt_3()
                    .child(
                        Button::new("cfg-skip")
                            .label(t!("FileManager.Import.Skip").to_string())
                            .outline()
                            .on_click(cx.listener(|this, _, w, cx| this.skip_forever(w, cx))),
                    )
                    .child(
                        Button::new("cfg-later")
                            .label(t!("FileManager.Import.Later").to_string())
                            .outline()
                            .on_click(cx.listener(|_this, _, w, _cx| {
                                w.remove_window();
                            })),
                    )
                    .child(
                        Button::new("cfg-convert")
                            .label(t!("FileManager.Import.Convert").to_string())
                            .outline()
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.run_import(asset_import::ImportMode::ConvertInPlace, w, cx)
                            })),
                    )
                    .child(
                        Button::new("cfg-link")
                            .label(t!("FileManager.Import.Link").to_string())
                            .primary()
                            .on_click(cx.listener(|this, _, w, cx| {
                                this.run_import(asset_import::ImportMode::Link, w, cx)
                            })),
                    ),
            );

        v_flex()
            .key_context(KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .on_action(cx.listener(|_, _: &CloseImportWindow, window, _| window.remove_window()))
            .size_full()
            .bg(cx.theme().background)
            .child(TitleBar::new().child(window_title()))
            .child(body)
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
        .text_color(cx.theme().foreground.opacity(0.75))
        .child(text.into())
}

/// Say in the window the import was offered from that `count` files are being
/// imported: the configurator itself is closing.
fn announce_import(host: AnyWindowHandle, count: usize, cx: &mut App) {
    let message = if count == 1 {
        t!("FileManager.Import.StartedOne").to_string()
    } else {
        t!("FileManager.Import.Started", count = count).to_string()
    };
    // The window may be closed by now; the Tasks window shows the import.
    let _ = host.update(cx, |_, window, cx| {
        window.push_notification(Notification::info(message), cx);
    });
}

#[cfg(test)]
mod tests;
