//! Memory Explorer: where the process's memory is, by owner.
//!
//! Five views over sources that no single tool covers:
//!
//! - **Heap** — live allocations of at least a threshold, grouped by call stack,
//!   from the allocation tracker. Click a row for the whole stack.
//! - **GPU** — each device's allocations by name, and how full its memory
//!   blocks are, from wgpu's allocator report.
//! - **Owners** — what the plugins report they own, item by item (a mesh's
//!   classic geometry, its virtual-geometry fallback and pages), through
//!   `engine_backend::services::memory_owners`.
//! - **Textures** — every shared GPU texture: resident vs native bytes, levels held,
//!   demand, slots, with sorting and filters (`utils/texture_view.rs`, data from
//!   `helio_textures::texture_report`, taken only while the view is visible).
//! - **Process** — committed address space by type and protection. Write-combined
//!   regions are GPU-visible memory, which the heap tracker cannot see.
//!
//! Tracking is off by default (it captures a backtrace per large allocation).
//! The GPU and Process views work without it.

use crate::utils::gpu_alloc_report::{self, GpuReport};
use crate::utils::large_allocs::{self, LargeSnapshot};
use crate::utils::memory_report;
use crate::utils::process_memory::{self, ProcessMemory, RegionKind};
use crate::utils::texture_view::{self, EntryChange, Filter, SortKey, SortSpec};
use crate::utils::tracking_allocator::{disable_tracking, enable_tracking, is_tracking_active};
use editor_task_queue::{TaskDescription, TaskDuration};
use engine_backend::services::memory_owners::{self, MemoryTable};
use gpui::prelude::FluentBuilder as _;
use gpui::*;
use helio_textures::texture_groups::{self, OverrideEntry};
use helio_textures::texture_report::{self, ReportUse, TextureSnapshot};
use parking_lot::RwLock;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};
use ui::{
    dock::{Panel, PanelEvent},
    h_flex, v_flex, ActiveTheme,
};
use ui_common::chrome;
use ui_common::in_task::InTask as _;
use ui_common::tokens;

#[derive(Clone, Copy, PartialEq, Eq)]
enum View {
    Heap,
    Gpu,
    Owners,
    Textures,
    Process,
}

/// What the Textures view shows: the last snapshot, and which of its rows are
/// listed in which order (indices, so a re-sort copies no row).
struct TextureState {
    snapshot: Arc<TextureSnapshot>,
    order: Arc<Vec<u32>>,
    sort: SortSpec,
    filter: Filter,
    /// When the running refresh started; a refresh that never reports back
    /// (its task failed) is given up on after [`TEXTURE_REFRESH_GIVE_UP`].
    busy_since: Option<Instant>,
    /// The running refresh; dropping it would skip showing its result.
    task: Option<Task<()>>,
}

impl Default for TextureState {
    fn default() -> Self {
        Self::starting_with(&texture_view::settings())
    }
}

impl TextureState {
    /// The state a new panel opens in: the order and filters of
    /// `editor.memory_explorer` (resident bytes, largest first, no filter, until
    /// they are changed).
    fn starting_with(settings: &pulsar_settings::editor::memory_explorer::TexturesView) -> Self {
        let (sort, filter) = texture_view::start_state(settings);
        Self {
            snapshot: Arc::new(TextureSnapshot::default()),
            order: Arc::new(Vec::new()),
            sort,
            filter,
            busy_since: None,
            task: None,
        }
    }
}

/// The texture whose entry of the project's overrides file is being edited.
struct SelectedTexture {
    /// The row's source path.
    source: Arc<str>,
    /// Its key in the file; `None` for a texture outside the project.
    key: Option<String>,
    /// The entry as last read; `None` until it has been.
    entry: Option<Result<OverrideEntry, String>>,
    /// Why the last change was not saved.
    save_error: Option<String>,
}

#[derive(Default)]
struct TextureEditor {
    selected: Option<SelectedTexture>,
    /// The running read; a newer selection drops it.
    load: Option<Task<()>>,
    /// The running save. One at a time: each reads the file, changes one value
    /// and writes it.
    save: Option<Task<()>>,
    saving_since: Option<Instant>,
}

const TEXTURE_REFRESH_GIVE_UP: Duration = Duration::from_secs(5);
/// Height of a row of the textures table, in pixels (the list is uniform).
const TEXTURE_ROW_HEIGHT: f32 = 22.0;

#[derive(Default)]
struct Data {
    large: LargeSnapshot,
    gpu: GpuReport,
    process: ProcessMemory,
    owners: Vec<MemoryTable>,
}

/// Thresholds offered in the toolbar, in MiB.
const THRESHOLDS_MIB: [usize; 4] = [4, 16, 64, 256];

pub struct MemoryExplorerPanel {
    focus_handle: FocusHandle,
    view: View,
    data: Arc<RwLock<Data>>,
    expanded: HashSet<u64>,
    /// When the panel last drew; the refresh loop sleeps while it is hidden.
    last_render: Instant,
    /// What the last export did, shown in the toolbar.
    status: Arc<RwLock<String>>,
    textures: TextureState,
    editor: TextureEditor,
    _refresh_task: Task<()>,
}

impl MemoryExplorerPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let data = Arc::new(RwLock::new(Data::default()));
        let refresh = cx.spawn(async move |this, cx| {
            loop {
                // The Textures view's period is a setting (`editor.memory_explorer`,
                // live: read once a tick, never per frame); the other views tick once
                // a second.
                let period = match cx.update(|cx| {
                    this.upgrade()
                        .map(|this| this.update(cx, |panel, _| panel.view))
                }) {
                    Some(View::Textures) => texture_view::refresh_period(),
                    _ => Duration::from_secs(1),
                };
                smol::Timer::after(period).await;
                let state = cx.update(|cx| {
                    this.upgrade().map(|this| {
                        this.update(cx, |panel, _| {
                            (
                                panel.view,
                                panel.data.clone(),
                                // Drawn within three ticks: a view that is not drawn is hidden.
                                panel.last_render.elapsed()
                                    < Duration::from_secs(3).max(period * 3),
                            )
                        })
                    })
                });
                let Some((view, data, visible)) = state else {
                    break;
                };
                if !visible {
                    continue;
                }
                if view == View::Textures {
                    // An editor task takes the snapshot and orders it (see
                    // `refresh_textures`); nothing else runs for this view.
                    cx.update(|cx| {
                        if let Some(this) = this.upgrade() {
                            this.update(cx, |panel, cx| panel.refresh_textures(true, cx));
                        }
                    });
                    continue;
                }
                cx.background_executor()
                    .spawn(async move {
                        match view {
                            View::Heap => {
                                let snapshot = large_allocs::build_snapshot();
                                data.write().large = snapshot;
                            }
                            View::Gpu => {
                                let report = gpu_alloc_report::collect();
                                data.write().gpu = report;
                            }
                            View::Owners => {
                                data.write().owners = memory_owners::memory_tables();
                            }
                            View::Process => {
                                let memory = process_memory::scan();
                                data.write().process = memory;
                            }
                            View::Textures => {}
                        }
                    })
                    .await;
                cx.update(|cx| {
                    if let Some(this) = this.upgrade() {
                        this.update(cx, |_, cx| cx.notify());
                    }
                });
            }
        });
        Self {
            focus_handle: cx.focus_handle(),
            view: View::Heap,
            data,
            expanded: HashSet::new(),
            last_render: Instant::now(),
            status: Arc::new(RwLock::new(String::new())),
            textures: TextureState::default(),
            editor: TextureEditor::default(),
            _refresh_task: refresh,
        }
    }

    /// Order (and, when `retake`, first take) the textures snapshot in an
    /// editor task, off the UI thread, and show the result when it is done.
    /// Called once a second while the Textures view is visible, and when its
    /// sort or filter changes; it does nothing while a run is in flight, and
    /// nothing runs while the view is closed.
    fn refresh_textures(&mut self, retake: bool, cx: &mut Context<Self>) {
        if let Some(since) = self.textures.busy_since {
            if since.elapsed() < TEXTURE_REFRESH_GIVE_UP {
                return;
            }
        }
        self.textures.busy_since = Some(Instant::now());
        let previous = self.textures.snapshot.clone();
        let (sort, filter) = (self.textures.sort, self.textures.filter);
        self.textures.task = Some(cx.in_task(
            TaskDescription::new("Texture residency snapshot", "memory", TaskDuration::Short),
            move |ctx| {
                ctx.set_phase("Snapshot of the shared textures");
                let snapshot = if retake {
                    Arc::new(texture_report::snapshot())
                } else {
                    previous
                };
                ctx.set_phase("Sorting and filtering");
                let order = Arc::new(texture_view::order(&snapshot.rows, sort, filter));
                (snapshot, order)
            },
            move |panel, (snapshot, order), cx| {
                panel.textures.busy_since = None;
                // Ordered with what has since been changed? Go again.
                let stale = (panel.textures.sort, panel.textures.filter) != (sort, filter);
                panel.textures.snapshot = snapshot;
                panel.textures.order = order;
                if stale {
                    panel.refresh_textures(false, cx);
                }
                cx.notify();
            },
        ));
    }

    /// Show the entry of the texture at `source`, read in a task.
    fn select_texture(&mut self, source: Arc<str>, cx: &mut Context<Self>) {
        let key = texture_groups::override_key(&source);
        let root = engine_state::get_project_path().map(std::path::PathBuf::from);
        self.editor.selected = Some(SelectedTexture {
            source: source.clone(),
            key: key.clone(),
            entry: None,
            save_error: None,
        });
        self.editor.load = None;
        if let (Some(key), Some(root)) = (key, root) {
            self.editor.load = Some(cx.in_task(
                TaskDescription::new("Read texture settings", "memory", TaskDuration::Short),
                move |ctx| {
                    ctx.set_phase("Reading the overrides file");
                    texture_groups::read_override_entry(&root, &key)
                },
                move |panel, entry, cx| {
                    if let Some(selected) = panel
                        .editor
                        .selected
                        .as_mut()
                        .filter(|selected| selected.source == source)
                    {
                        selected.entry = Some(entry);
                        cx.notify();
                    }
                },
            ));
        }
        cx.notify();
    }

    /// Change one value of the selected texture's entry and save the file; the
    /// renderer takes it from there.
    fn change_entry(&mut self, change: EntryChange, cx: &mut Context<Self>) {
        if self
            .editor
            .saving_since
            .is_some_and(|since| since.elapsed() < TEXTURE_REFRESH_GIVE_UP)
        {
            return;
        }
        let Some(selected) = self.editor.selected.as_ref() else {
            return;
        };
        let root = engine_state::get_project_path().map(std::path::PathBuf::from);
        let (Some(key), Some(root)) = (selected.key.clone(), root) else {
            return;
        };
        let source = selected.source.clone();
        self.editor.saving_since = Some(Instant::now());
        self.editor.save = Some(cx.in_task(
            TaskDescription::new("Save texture settings", "memory", TaskDuration::Short),
            move |ctx| {
                ctx.set_phase("Writing the overrides file");
                let saved =
                    texture_groups::read_override_entry(&root, &key).and_then(|mut entry| {
                        change.apply(&mut entry.values);
                        texture_groups::save_override_entry(&root, &key, &entry.values)
                    });
                (saved, texture_groups::read_override_entry(&root, &key))
            },
            move |panel, (saved, entry), cx| {
                panel.editor.saving_since = None;
                if let Some(selected) = panel
                    .editor
                    .selected
                    .as_mut()
                    .filter(|selected| selected.source == source)
                {
                    selected.save_error = saved.err();
                    selected.entry = Some(entry);
                }
                panel.refresh_textures(true, cx);
                cx.notify();
            },
        ));
        cx.notify();
    }

    /// The strip under the table: the selected texture's entry, one row of
    /// choices per value.
    fn render_texture_editor(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let theme = cx.theme().clone();
        let selected = self.editor.selected.as_ref()?;
        let note = |text: String, color: Hsla| div().text_xs().text_color(color).child(text);
        let mut strip = v_flex()
            .w_full()
            .px_3()
            .py_2()
            .gap_1()
            .border_t_1()
            .border_color(theme.border)
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .overflow_hidden()
                            .text_ellipsis()
                            .child(selected.key.clone().map_or_else(
                                || selected.source.to_string(),
                                |key| format!("{key} ({})", texture_groups::OVERRIDES_FILE),
                            )),
                    )
                    .child(self.chip("tex-edit-close", "Close", false, cx, |this, cx| {
                        this.editor.selected = None;
                        cx.notify();
                    })),
            );
        if let Some(error) = &selected.save_error {
            strip = strip.child(note(format!("Not saved: {error}"), theme.danger));
        }
        let entry = match (&selected.key, &selected.entry) {
            (None, _) => {
                let text =
                    "This texture is outside the project: the project's file cannot name it.";
                return Some(
                    strip
                        .child(note(text.into(), theme.muted_foreground))
                        .into_any_element(),
                );
            }
            (Some(_), None) => {
                return Some(
                    strip
                        .child(note("Reading…".into(), theme.muted_foreground))
                        .into_any_element(),
                );
            }
            (Some(_), Some(Err(error))) => {
                return Some(
                    strip
                        .child(note(
                            format!("The file cannot be edited until it is fixed: {error}"),
                            theme.danger,
                        ))
                        .into_any_element(),
                );
            }
            (Some(_), Some(Ok(entry))) => entry,
        };
        if entry.rule_matches {
            strip = strip.child(note(
                "A rule of the file matches this texture too; a value set here wins over it."
                    .into(),
                theme.muted_foreground,
            ));
        }
        let values = &entry.values;
        let mut rows: Vec<(&str, Vec<(String, bool, EntryChange)>)> = Vec::new();
        let mut groups = vec![(
            "inherit".to_string(),
            values.group.is_none(),
            EntryChange::Group(None),
        )];
        groups.extend(texture_groups::group_ids().into_iter().map(|id| {
            (
                id.to_string(),
                values.group.as_deref() == Some(id),
                EntryChange::Group(Some(id)),
            )
        }));
        rows.push(("Group", groups));
        let numbers =
            |usual: &[u32], current: Option<u32>, change: fn(Option<u32>) -> EntryChange| {
                texture_view::value_choices(usual, current)
                    .into_iter()
                    .map(|value| {
                        let label = value.map_or_else(|| "inherit".to_string(), |v| v.to_string());
                        (label, value == current, change(value))
                    })
                    .collect::<Vec<_>>()
            };
        rows.push((
            "Max size (0: no limit)",
            numbers(
                &[0, 256, 512, 1024, 2048, 4096, 8192],
                values.max_size,
                EntryChange::MaxSize,
            ),
        ));
        rows.push((
            "Smallest mip kept",
            numbers(
                &[0, 32, 64, 128, 256],
                values.min_resident_mip_size,
                EntryChange::MinResident,
            ),
        ));
        rows.push((
            "Mip bias",
            numbers(&[0, 1, 2, 3, 4], values.mip_bias, EntryChange::MipBias),
        ));
        rows.push((
            "First version",
            numbers(
                &[0, 64, 128, 256],
                values.coarse_size,
                EntryChange::CoarseSize,
            ),
        ));
        for (row, (label, choices)) in rows.into_iter().enumerate() {
            let mut line = h_flex().gap_1().items_center().flex_wrap().child(
                div()
                    .w(px(150.0))
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(label),
            );
            for (index, (text, active, change)) in choices.into_iter().enumerate() {
                line = line.child(self.chip(
                    SharedString::from(format!("tex-edit-{row}-{index}")),
                    text,
                    active,
                    cx,
                    move |this, cx| this.change_entry(change.clone(), cx),
                ));
            }
            strip = strip.child(line);
        }
        Some(strip.into_any_element())
    }

    /// Write a Markdown report of all three views and the cache to
    /// `<project>/.pulsar/profiling/memory/`, off the UI thread.
    fn export(&mut self, cx: &mut Context<Self>) {
        let status = self.status.clone();
        *status.write() = "Exporting…".into();
        let tracking = is_tracking_active();
        cx.spawn(async move |this, cx| {
            let message = cx
                .background_executor()
                .spawn(async move {
                    let heap = large_allocs::build_snapshot();
                    let gpu = gpu_alloc_report::collect();
                    let process = process_memory::scan();
                    let owners = memory_owners::memory_tables();
                    let textures = texture_report::snapshot();
                    let unix_time = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map_or(0, |since| since.as_secs());
                    let markdown = memory_report::render(&memory_report::ReportInput {
                        heap: &heap,
                        gpu: &gpu,
                        process: &process,
                        owners: &owners,
                        textures: Some(&textures),
                        cache: pulsar_scenedb::residency_stats(),
                        loads: pulsar_scenedb::load_budget_use(),
                        derived: pulsar_scenedb::derived_stats(),
                        tracking_was_on: tracking,
                        label: "",
                        unix_time,
                    });
                    let root = engine_state::get_project_path()
                        .map(std::path::PathBuf::from)
                        .unwrap_or_else(std::env::temp_dir);
                    match memory_report::write(&root, unix_time, &markdown) {
                        Ok(path) => format!("Saved {}", path.display()),
                        Err(error) => format!("Export failed: {error}"),
                    }
                })
                .await;
            *status.write() = message;
            cx.update(|cx| {
                if let Some(this) = this.upgrade() {
                    this.update(cx, |_, cx| cx.notify());
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn set_view(&mut self, view: View, cx: &mut Context<Self>) {
        self.view = view;
        if view == View::Textures {
            self.refresh_textures(true, cx);
        }
        cx.notify();
    }

    fn toggle_group(&mut self, key: u64, cx: &mut Context<Self>) {
        if !self.expanded.remove(&key) {
            self.expanded.insert(key);
        }
        cx.notify();
    }
}

fn fmt_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    let b = bytes as f64;
    if b >= KIB * KIB * KIB {
        format!("{:.2} GiB", b / (KIB * KIB * KIB))
    } else if b >= KIB * KIB {
        format!("{:.1} MiB", b / (KIB * KIB))
    } else if b >= KIB {
        format!("{:.1} KiB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

fn fmt_age(secs: f64) -> String {
    if secs >= 3600.0 {
        format!("{:.1} h", secs / 3600.0)
    } else if secs >= 60.0 {
        format!("{:.0} min", secs / 60.0)
    } else {
        format!("{secs:.0} s")
    }
}

impl EventEmitter<PanelEvent> for MemoryExplorerPanel {}

ui_common::panel_boilerplate!(MemoryExplorerPanel);

impl Panel for MemoryExplorerPanel {
    fn panel_name(&self) -> &'static str {
        "memory_explorer"
    }
    fn title(&self, _window: &Window, _cx: &App) -> AnyElement {
        "Memory Explorer".into_any_element()
    }
}

impl Render for MemoryExplorerPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.last_render = Instant::now();
        let theme = cx.theme().clone();
        let tracking = is_tracking_active();

        let toolbar = chrome::toolbar(cx)
            .flex_wrap()
            .child(self.chip(
                "view-heap",
                "Heap",
                self.view == View::Heap,
                cx,
                |this, cx| this.set_view(View::Heap, cx),
            ))
            .child(
                self.chip("view-gpu", "GPU", self.view == View::Gpu, cx, |this, cx| {
                    this.set_view(View::Gpu, cx)
                }),
            )
            .child(self.chip(
                "view-owners",
                "Owners",
                self.view == View::Owners,
                cx,
                |this, cx| this.set_view(View::Owners, cx),
            ))
            .child(self.chip(
                "view-textures",
                "Textures",
                self.view == View::Textures,
                cx,
                |this, cx| this.set_view(View::Textures, cx),
            ))
            .child(self.chip(
                "view-process",
                "Process",
                self.view == View::Process,
                cx,
                |this, cx| this.set_view(View::Process, cx),
            ))
            .child(div().w(px(12.0)))
            .child(
                div()
                    .px_3()
                    .py_1()
                    .rounded(px(4.0))
                    .bg(if tracking {
                        theme.success.opacity(0.2)
                    } else {
                        theme.muted.opacity(0.3)
                    })
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if tracking {
                        theme.success
                    } else {
                        theme.muted_foreground
                    })
                    .cursor_pointer()
                    .id("tracking-toggle")
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|_, _, _, cx| {
                            if is_tracking_active() {
                                disable_tracking();
                            } else {
                                enable_tracking();
                            }
                            cx.notify();
                        }),
                    )
                    .child(if tracking {
                        "Heap tracking: ON"
                    } else {
                        "Heap tracking: OFF"
                    }),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("record from"),
            )
            .children(THRESHOLDS_MIB.iter().map(|&mib| {
                let active = large_allocs::threshold() == mib * 1024 * 1024;
                self.chip(
                    SharedString::from(format!("threshold-{mib}")),
                    format!("{mib} MiB"),
                    active,
                    cx,
                    move |_, cx| {
                        large_allocs::set_threshold(mib * 1024 * 1024);
                        cx.notify();
                    },
                )
            }))
            .child(self.chip("clear", "Clear", false, cx, |_, cx| {
                large_allocs::clear();
                cx.notify();
            }))
            .child(self.chip("export", "Export report", false, cx, |this, cx| {
                this.export(cx)
            }))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(self.status.read().clone()),
            );

        // The textures table is a list that scrolls itself (only the rows in
        // view are built), so its body does not scroll as a whole.
        if self.view == View::Textures {
            return v_flex()
                .size_full()
                .bg(theme.background)
                .child(toolbar)
                .child(
                    div()
                        .id("memory-explorer-body")
                        .flex_1()
                        .min_h_0()
                        .child(self.render_textures(cx)),
                );
        }

        let body = match self.view {
            View::Heap => self.render_heap(tracking, cx),
            View::Gpu => self.render_gpu(cx),
            View::Owners => self.render_owners(cx),
            View::Textures => div().into_any_element(),
            View::Process => self.render_process(cx),
        };

        v_flex()
            .size_full()
            .bg(theme.background)
            .child(toolbar)
            .child(
                div()
                    .id("memory-explorer-body")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .child(body),
            )
    }
}

impl MemoryExplorerPanel {
    fn chip(
        &self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        active: bool,
        cx: &mut Context<Self>,
        on_click: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        div()
            .id(id)
            .px_2()
            .py_1()
            .rounded(px(4.0))
            .text_xs()
            .cursor_pointer()
            .bg(if active {
                theme.accent
            } else {
                theme.muted.opacity(0.2)
            })
            .text_color(if active {
                theme.accent_foreground
            } else {
                theme.muted_foreground
            })
            .hover(|s| s.bg(theme.accent.opacity(0.15)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| on_click(this, cx)),
            )
            .child(label.into())
    }

    fn stat(&self, label: &str, value: String, cx: &App) -> impl IntoElement {
        let theme = cx.theme();
        v_flex()
            .px_3()
            .py_1()
            .rounded(px(4.0))
            .bg(theme.muted.opacity(0.15))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(label.to_string()),
            )
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.foreground)
                    .child(value),
            )
    }

    fn render_heap(&mut self, tracking: bool, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let data = self.data.read();
        let snapshot = &data.large;

        let summary = h_flex()
            .gap_2()
            .p_3()
            .flex_wrap()
            .child(self.stat("Live (≥ threshold)", fmt_bytes(snapshot.live_bytes), cx))
            .child(self.stat("Blocks live", snapshot.live_count.to_string(), cx))
            .child(self.stat("Peak", fmt_bytes(snapshot.peak_bytes), cx))
            .child(self.stat(
                "Allocated / freed",
                format!("{} / {}", snapshot.total_allocs, snapshot.total_frees),
                cx,
            ))
            .child(self.stat(
                "Threshold",
                fmt_bytes(snapshot.threshold.max(large_allocs::threshold()) as u64),
                cx,
            ))
            .child({
                // SceneDB's budgeted cache of rebuildable data (decoded
                // images): resident bytes stay within the budget, and
                // evictions/rebuilds show the cache working.
                let cache = pulsar_scenedb::residency_stats();
                self.stat(
                    "Rebuildable-data cache",
                    format!(
                        "{} / {} · {} values · {} evicted · {} rebuilt · {} prefetched · {} joined",
                        fmt_bytes(cache.resident_bytes as u64),
                        fmt_bytes(cache.budget as u64),
                        cache.resident_values,
                        cache.evictions,
                        cache.rebuilds,
                        cache.prefetches,
                        cache.joined,
                    ),
                    cx,
                )
            })
            .child({
                // What large assets take while they load, against
                // `streaming.load_budget_mb`.
                let loads = pulsar_scenedb::load_budget_use();
                self.stat(
                    "Load budget",
                    format!(
                        "{} / {} · {} waiting · peak {}",
                        fmt_bytes(loads.in_flight),
                        fmt_bytes(loads.limit),
                        loads.waiting,
                        fmt_bytes(loads.peak),
                    ),
                    cx,
                )
            })
            .child({
                // SceneDB's derived-data cache on disk: a hit is a file read,
                // a miss is a cook (decode, mips, encode).
                let derived = pulsar_scenedb::derived_stats();
                self.stat(
                    "Derived-data cache (disk)",
                    format!(
                        "{} hits · {} cooked · {} read · {} written",
                        derived.hits,
                        derived.misses,
                        fmt_bytes(derived.bytes_read),
                        fmt_bytes(derived.bytes_written),
                    ),
                    cx,
                )
            });

        let hint = (!tracking).then(|| {
            div()
                .mx_3()
                .mb_2()
                .p_2()
                .rounded(px(4.0))
                .bg(theme.warning.opacity(0.12))
                .text_xs()
                .text_color(theme.warning)
                .child(
                    "Heap tracking is off. Turn it on, then load or place the assets you want to \
                     inspect. Allocations made before tracking was enabled are not listed.",
                )
        });

        let rows: Vec<AnyElement> = snapshot
            .groups
            .iter()
            .map(|group| {
                let key = group.key;
                let open = self.expanded.contains(&key);
                let mut row = v_flex().w_full().child(
                    h_flex()
                        .w_full()
                        .px_3()
                        .py_1p5()
                        .gap_2()
                        .items_center()
                        .cursor_pointer()
                        .id(SharedString::from(format!("group-{key}")))
                        .hover(|s| s.bg(theme.accent.opacity(0.1)))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| this.toggle_group(key, cx)),
                        )
                        .child(
                            div()
                                .w(px(14.0))
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(if open { "▾" } else { "▸" }),
                        )
                        .child(
                            div()
                                .flex_1()
                                .text_xs()
                                .text_color(theme.foreground)
                                .overflow_hidden()
                                .text_ellipsis()
                                .child(group.label.clone()),
                        )
                        .child(cell(format!("{}×", group.count), theme.muted_foreground))
                        .child(cell(fmt_bytes(group.largest), theme.muted_foreground))
                        .child(cell(fmt_bytes(group.live_bytes), theme.danger))
                        .child(cell(fmt_age(group.oldest_secs), theme.muted_foreground)),
                );
                if open {
                    row = row.child(
                        v_flex()
                            .mx_3()
                            .mb_2()
                            .p_2()
                            .gap_0p5()
                            .rounded(px(4.0))
                            .bg(theme.muted.opacity(0.12))
                            .children(group.stack.iter().enumerate().map(|(i, frame)| {
                                div()
                                    .text_xs()
                                    .font_family(tokens::MONO)
                                    .text_color(if frame == &group.label {
                                        theme.foreground
                                    } else {
                                        theme.muted_foreground
                                    })
                                    .child(format!("{i:>2}  {frame}"))
                            }))
                            .child(
                                div()
                                    .pt_1()
                                    .text_xs()
                                    .text_color(theme.muted_foreground)
                                    .child(format!(
                                        "threads: {}",
                                        group
                                            .threads
                                            .iter()
                                            .map(|t| t.to_string())
                                            .collect::<Vec<_>>()
                                            .join(", ")
                                    )),
                            ),
                    );
                }
                row.into_any_element()
            })
            .collect();

        let empty = rows.is_empty().then(|| {
            div()
                .p_3()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("No live allocations at or above the threshold.")
        });

        v_flex()
            .child(summary)
            .children(hint)
            .child(header_row(
                &theme,
                &[
                    "Call site (attributed frame)",
                    "Count",
                    "Largest",
                    "Live",
                    "Oldest",
                ],
            ))
            .children(rows)
            .children(empty)
            .into_any_element()
    }

    /// Each plugin's table of what it owns: an item a row, a column of bytes
    /// for each thing the owner names, and the totals.
    fn render_owners(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let data = self.data.read();
        if data.owners.is_empty() {
            return div()
                .p_3()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("No plugin reports the memory it owns.")
                .into_any_element();
        }
        v_flex()
            .children(data.owners.iter().map(|table| {
                let mut labels = vec!["Item"];
                labels.extend(table.columns.iter().copied());
                let totals: Vec<u64> = (0..table.columns.len())
                    .map(|c| {
                        table
                            .rows
                            .iter()
                            .map(|row| row.bytes.get(c).copied().unwrap_or(0))
                            .sum()
                    })
                    .collect();
                v_flex()
                    .child(
                        h_flex()
                            .gap_2()
                            .p_3()
                            .flex_wrap()
                            .child(self.stat("Owner", table.owner.to_string(), cx))
                            .child(self.stat("Items", table.rows.len().to_string(), cx))
                            .children(
                                table.columns.iter().zip(&totals).map(|(column, total)| {
                                    self.stat(column, fmt_bytes(*total), cx)
                                }),
                            ),
                    )
                    .child(header_row(&theme, &labels))
                    .children(table.rows.iter().map(|row| {
                        h_flex()
                            .w_full()
                            .px_3()
                            .py_1()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .text_color(theme.foreground)
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(row.label.clone()),
                            )
                            .children(
                                row.bytes
                                    .iter()
                                    .map(|bytes| cell(fmt_bytes(*bytes), theme.muted_foreground)),
                            )
                    }))
            }))
            .into_any_element()
    }

    fn render_gpu(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let data = self.data.read();
        let report = &data.gpu;

        if report.devices.is_empty() {
            return div()
                .p_3()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(if report.unsupported > 0 {
                    "This graphics backend does not provide an allocator report."
                } else {
                    "No engine GPU device has reported yet."
                })
                .into_any_element();
        }

        v_flex()
            .children(report.devices.iter().map(|device| {
                v_flex()
                    .child(
                        h_flex()
                            .gap_2()
                            .p_3()
                            .flex_wrap()
                            .child(self.stat("Device", format!("#{}", device.index), cx))
                            .child(self.stat("Allocated", fmt_bytes(device.allocated), cx))
                            .child(self.stat("Reserved", fmt_bytes(device.reserved), cx))
                            .child(self.stat("Blocks", device.blocks.len().to_string(), cx)),
                    )
                    .child(header_row(
                        &theme,
                        &["Allocation name", "Count", "Largest", "Total", ""],
                    ))
                    .children(device.groups.iter().map(|group| {
                        h_flex()
                            .w_full()
                            .px_3()
                            .py_1()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .text_xs()
                                    .text_color(theme.foreground)
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(group.name.clone()),
                            )
                            .child(cell(format!("{}×", group.count), theme.muted_foreground))
                            .child(cell(fmt_bytes(group.largest), theme.muted_foreground))
                            .child(cell(fmt_bytes(group.bytes), theme.danger))
                            .child(cell(String::new(), theme.muted_foreground))
                    }))
                    .child(
                        div()
                            .px_3()
                            .pt_3()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.muted_foreground)
                            .child("Memory blocks (used of reserved)"),
                    )
                    .children(device.blocks.iter().map(|block| {
                        let used = if block.size == 0 {
                            0.0
                        } else {
                            block.used as f32 / block.size as f32
                        };
                        h_flex()
                            .w_full()
                            .px_3()
                            .py_1()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .h(px(8.0))
                                    .rounded(px(2.0))
                                    .bg(theme.muted.opacity(0.25))
                                    .child(
                                        div()
                                            .h_full()
                                            .rounded(px(2.0))
                                            .bg(theme.info)
                                            .w(relative(used.clamp(0.0, 1.0))),
                                    ),
                            )
                            .child(cell(
                                format!("{} / {}", fmt_bytes(block.used), fmt_bytes(block.size)),
                                theme.muted_foreground,
                            ))
                            .child(cell(
                                format!("{}×", block.allocations),
                                theme.muted_foreground,
                            ))
                    }))
            }))
            .into_any_element()
    }

    /// Every shared GPU texture: a summary, the resident bytes by use, filters,
    /// and a table of which only the rows in view are built.
    fn render_textures(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let snapshot = self.textures.snapshot.clone();
        let order = self.textures.order.clone();
        let (sort, filter) = (self.textures.sort, self.textures.filter);
        let totals = &snapshot.totals;
        let demand_known = totals.with_demand > 0;

        let budget = if totals.budget_bytes == 0 {
            "no limit".to_string()
        } else {
            fmt_bytes(totals.budget_bytes)
        };
        let cache = pulsar_scenedb::residency_stats();
        let summary = h_flex()
            .gap_2()
            .px_3()
            .pt_3()
            .pb_1()
            .flex_wrap()
            .child(self.stat(
                "Resident / native",
                format!(
                    "{} / {}",
                    fmt_bytes(totals.resident_bytes),
                    fmt_bytes(totals.native_bytes)
                ),
                cx,
            ))
            .child(self.stat("Budget", budget, cx))
            .child(self.stat("Detail bias", format!("{} levels", totals.bias), cx))
            .child(self.stat(
                "Slots used / capacity",
                format!("{} / {}", totals.slots_in_use, totals.slots_capacity),
                cx,
            ))
            .child(self.stat(
                "Textures",
                format!(
                    "{} · {} vacated · {} uploading ({})",
                    totals.textures,
                    totals.vacated,
                    totals.pending,
                    fmt_bytes(totals.pending_bytes)
                ),
                cx,
            ))
            .child(self.stat(
                "Rebuildable-data cache",
                format!(
                    "{} / {} · {} evicted · {} rebuilt",
                    fmt_bytes(cache.resident_bytes as u64),
                    fmt_bytes(cache.budget as u64),
                    cache.evictions,
                    cache.rebuilds
                ),
                cx,
            ))
            .children(
                texture_view::tile_summary(&snapshot.tiles)
                    .into_iter()
                    .map(|(label, value)| self.stat(label, value, cx)),
            );

        // Resident bytes by use, as one bar and its legend.
        let colors = [
            theme.info,
            theme.success,
            theme.warning,
            theme.muted_foreground,
        ];
        let resident = totals.resident_bytes.max(1) as f32;
        let bar = h_flex()
            .w_full()
            .h(px(8.0))
            .rounded(px(2.0))
            .overflow_hidden()
            .bg(theme.muted.opacity(0.25))
            .children(ReportUse::ALL.iter().map(|usage| {
                let bytes = totals.resident_by_use[usage.index()];
                div()
                    .h_full()
                    .bg(colors[usage.index()])
                    .w(relative((bytes as f32 / resident).clamp(0.0, 1.0)))
            }));
        let legend = h_flex()
            .gap_3()
            .flex_wrap()
            .children(ReportUse::ALL.iter().map(|usage| {
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(
                        div()
                            .w(px(8.0))
                            .h(px(8.0))
                            .rounded(px(2.0))
                            .bg(colors[usage.index()]),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "{} {}",
                                usage.label(),
                                fmt_bytes(totals.resident_by_use[usage.index()])
                            )),
                    )
            }));
        let any_predicted = snapshot
            .rows
            .iter()
            .any(|row| row.demand.is_some_and(|demand| demand.predicted));
        let legend = legend.children(any_predicted.then(|| {
            div()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(format!(
                    "{} in Demanded: asked for in advance (predicted demand), finer than any view measured",
                    texture_view::PREDICTED_MARK
                ))
        }));

        let filters = h_flex()
            .gap_2()
            .px_3()
            .py_1()
            .items_center()
            .flex_wrap()
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child("Only:"),
            )
            .child(self.chip(
                "tex-over",
                if demand_known {
                    "Over-resident"
                } else {
                    "Over-resident (no demand reported)"
                },
                filter.over_resident,
                cx,
                |this, cx| {
                    this.textures.filter.over_resident = !this.textures.filter.over_resident;
                    this.refresh_textures(false, cx);
                },
            ))
            .child(self.chip(
                "tex-pending",
                "Uploading",
                filter.pending,
                cx,
                |this, cx| {
                    this.textures.filter.pending = !this.textures.filter.pending;
                    this.refresh_textures(false, cx);
                },
            ))
            .child(self.chip(
                "tex-vacated",
                "Fallback / vacated",
                filter.vacated,
                cx,
                |this, cx| {
                    this.textures.filter.vacated = !this.textures.filter.vacated;
                    this.refresh_textures(false, cx);
                },
            ))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.muted_foreground)
                    .child(format!(
                        "{} of {} listed (checked conditions are or-ed)",
                        order.len(),
                        snapshot.rows.len()
                    )),
            );

        let columns: [(&str, SortKey, bool); 8] = [
            ("Texture", SortKey::Name, true),
            ("Size", SortKey::Size, false),
            ("Format", SortKey::Format, false),
            ("Level held / chain", SortKey::Level, false),
            ("Resident", SortKey::Resident, false),
            ("Native", SortKey::Native, false),
            ("Demanded", SortKey::Demanded, false),
            ("Age", SortKey::Age, false),
        ];
        let header = h_flex()
            .w_full()
            .px_3()
            .py_1()
            .gap_2()
            .bg(theme.sidebar)
            .border_y_1()
            .border_color(theme.border)
            .children(columns.iter().map(|&(label, key, grows)| {
                let arrow = if sort.key == key {
                    if sort.descending {
                        " ▼"
                    } else {
                        " ▲"
                    }
                } else {
                    ""
                };
                let head = div()
                    .id(SharedString::from(format!("tex-sort-{label}")))
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(if sort.key == key {
                        theme.foreground
                    } else {
                        theme.muted_foreground
                    })
                    .cursor_pointer()
                    .overflow_hidden()
                    .text_ellipsis()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            this.textures.sort = this.textures.sort.clicked(key);
                            this.refresh_textures(false, cx);
                        }),
                    )
                    .child(format!("{label}{arrow}"));
                if grows {
                    head.flex_1().min_w_0()
                } else {
                    head.w(px(84.0))
                }
            }));

        let table: AnyElement = if order.is_empty() {
            div()
                .p_3()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child(if snapshot.rows.is_empty() {
                    "No shared GPU texture yet: open a level with textured materials. \
                     (The first snapshot arrives within a second.)"
                } else {
                    "No texture meets the checked conditions."
                })
                .into_any_element()
        } else {
            let rows = snapshot.clone();
            let order = order.clone();
            uniform_list(
                "textures-table",
                order.len(),
                cx.processor(move |this, range: std::ops::Range<usize>, _window, cx| {
                    let theme = cx.theme().clone();
                    let selected = this
                        .editor
                        .selected
                        .as_ref()
                        .map(|selected| selected.source.clone());
                    range
                        .filter_map(|ix| {
                            let row = rows.rows.get(*order.get(ix)? as usize)?;
                            let source = row.path.clone();
                            let is_selected = source.is_some() && source == selected;
                            let dim = if row.is_vacated() {
                                theme.muted_foreground.opacity(0.6)
                            } else {
                                theme.muted_foreground
                            };
                            Some(
                                h_flex()
                                    .id(("tex-row", ix))
                                    .when(is_selected, |row| row.bg(theme.accent.opacity(0.15)))
                                    .when_some(source, |element, source| {
                                        element.cursor_pointer().on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(move |this, _, _, cx| {
                                                this.select_texture(source.clone(), cx)
                                            }),
                                        )
                                    })
                                    .w_full()
                                    .h(px(TEXTURE_ROW_HEIGHT))
                                    .px_3()
                                    .gap_2()
                                    .items_center()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_xs()
                                            .text_color(theme.foreground)
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .child(row.display_name()),
                                    )
                                    .child(cell(texture_view::fmt_size(row.native_size), dim))
                                    .child(cell(row.format_name().into_owned(), dim))
                                    .child(cell(texture_view::fmt_level(row), dim))
                                    .child(cell(
                                        fmt_bytes(row.resident_bytes),
                                        if row.is_over_resident() {
                                            theme.warning
                                        } else {
                                            theme.danger
                                        },
                                    ))
                                    .child(cell(fmt_bytes(row.native_bytes), dim))
                                    .child(cell(texture_view::fmt_demanded(row), dim))
                                    .child(cell(texture_view::fmt_demand_age(row), dim))
                                    .into_any_element(),
                            )
                        })
                        .collect::<Vec<_>>()
                }),
            )
            .size_full()
            .into_any_element()
        };

        let editor = self.render_texture_editor(cx);

        v_flex()
            .size_full()
            .child(summary)
            .child(div().px_3().pb_1().child(bar))
            .child(div().px_3().pb_1().child(legend))
            .children((!demand_known && !snapshot.rows.is_empty()).then(|| {
                div()
                    .mx_3()
                    .mb_1()
                    .p_2()
                    .rounded(px(4.0))
                    .bg(theme.warning.opacity(0.12))
                    .text_xs()
                    .text_color(theme.warning)
                    .child(
                        "No demanded level is reported yet: nothing feeds the per-texture demand \
                         to this view, so \"Demanded\" and \"Age\" read none and no texture can be \
                         over-resident.",
                    )
            }))
            .child(filters)
            .child(header)
            .child(div().flex_1().min_h_0().child(table))
            .children(editor)
            .into_any_element()
    }

    fn render_process(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme().clone();
        let data = self.data.read();
        let memory = &data.process;

        if memory.committed == 0 {
            return div()
                .p_3()
                .text_xs()
                .text_color(theme.muted_foreground)
                .child("Scanning the address space… (not available on this platform)")
                .into_any_element();
        }

        v_flex()
            .child(
                h_flex()
                    .gap_2()
                    .p_3()
                    .flex_wrap()
                    .child(self.stat("Committed", fmt_bytes(memory.committed), cx))
                    .child(self.stat("Private", fmt_bytes(memory.private), cx))
                    .child(self.stat(
                        "Write-combined (GPU-visible)",
                        fmt_bytes(memory.write_combined),
                        cx,
                    )),
            )
            .child(header_row(
                &theme,
                &["Type · protection", "Regions", "", "Size", ""],
            ))
            .children(memory.totals.iter().take(24).map(|total| {
                h_flex()
                    .w_full()
                    .px_3()
                    .py_1()
                    .gap_2()
                    .items_center()
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(if total.write_combined {
                                theme.warning
                            } else {
                                theme.foreground
                            })
                            .child(format!("{} · {}", total.kind.label(), total.protection)),
                    )
                    .child(cell(total.regions.to_string(), theme.muted_foreground))
                    .child(cell(String::new(), theme.muted_foreground))
                    .child(cell(fmt_bytes(total.bytes), theme.danger))
                    .child(cell(String::new(), theme.muted_foreground))
            }))
            .child(
                div()
                    .px_3()
                    .pt_3()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child("Largest regions"),
            )
            .children(memory.largest.iter().map(|region| {
                h_flex()
                    .w_full()
                    .px_3()
                    .py_1()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .font_family(tokens::MONO)
                            .text_color(theme.muted_foreground)
                            .child(format!(
                                "{:#018x}  {}  {}",
                                region.base,
                                region.kind.label(),
                                process_memory::describe_protection(region.protect)
                            )),
                    )
                    .child(cell(
                        fmt_bytes(region.bytes),
                        if region.kind == RegionKind::Private {
                            theme.danger
                        } else {
                            theme.muted_foreground
                        },
                    ))
            }))
            .into_any_element()
    }
}

fn header_row(theme: &ui::Theme, labels: &[&str]) -> impl IntoElement {
    let mut row = h_flex()
        .w_full()
        .px_3()
        .py_1()
        .gap_2()
        .bg(theme.sidebar)
        .border_y_1()
        .border_color(theme.border);
    for (i, label) in labels.iter().enumerate() {
        let cell = div()
            .text_xs()
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme.muted_foreground)
            .child(label.to_string());
        row = row.child(if i == 0 {
            cell.flex_1()
        } else {
            cell.w(px(84.0))
        });
    }
    row
}

fn cell(text: String, color: Hsla) -> impl IntoElement {
    div()
        .w(px(84.0))
        .text_xs()
        .text_color(color)
        .overflow_hidden()
        .text_ellipsis()
        .child(text)
}
