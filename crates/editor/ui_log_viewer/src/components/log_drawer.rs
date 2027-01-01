use editor_task_queue::TaskLog;
use gpui::{prelude::*, *};
use rust_i18n::t;
use std::{cell::RefCell, collections::VecDeque, ops::Range, rc::Rc, sync::Arc, time::Duration};
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{InputState, TextInput},
    table::{Column, Table, TableDelegate},
    v_flex, ActiveTheme as _, ContextModal, IconName,
};
use ui_common::chrome;

const MAX_BUFFERED_LINES: usize = 250_000;
const TRIM_CHUNK_LINES: usize = 10_000;
const LIVE_BATCH_MAX_LINES: usize = 2_048;
const INGEST_FLUSH_INTERVAL_MS: u64 = 100;
const TASK_LOG_POLL_MS: u64 = 150;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LogLevel {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
    Unknown,
}

impl LogLevel {
    /// The level a log line was written at. Every line this view shows is
    /// `<date> <time> <LEVEL> <target>: <message>` (the engine's live log and
    /// each task's log write them so), so the level is read from that place,
    /// never from the message: a warning that mentions "error" is a warning.
    /// A line without that prefix has no level.
    fn from_line(line: &str) -> Self {
        let Some(token) = line.split_whitespace().nth(2) else {
            return LogLevel::Unknown;
        };
        match token {
            "ERROR" => LogLevel::Error,
            "WARN" => LogLevel::Warn,
            "INFO" => LogLevel::Info,
            "DEBUG" => LogLevel::Debug,
            "TRACE" => LogLevel::Trace,
            _ => LogLevel::Unknown,
        }
    }

    fn color(&self, theme: &ui::Theme) -> Hsla {
        match self {
            LogLevel::Error => theme.danger,
            LogLevel::Warn => theme.warning,
            LogLevel::Info => theme.info,
            LogLevel::Debug => theme.muted_foreground,
            LogLevel::Trace => theme.muted_foreground.opacity(0.7),
            LogLevel::Unknown => theme.foreground,
        }
    }

    fn label(&self) -> &'static str {
        match self {
            LogLevel::Error => "ERROR",
            LogLevel::Warn => "WARN",
            LogLevel::Info => "INFO",
            LogLevel::Debug => "DEBUG",
            LogLevel::Trace => "TRACE",
            LogLevel::Unknown => "OTHER",
        }
    }

    fn tint(&self, theme: &ui::Theme) -> Hsla {
        self.color(theme).opacity(0.16)
    }
}

#[derive(Clone)]
struct LogRow {
    abs_line: usize,
    level: LogLevel,
    text: String,
}

struct LogStore {
    rows: VecDeque<LogRow>,
    filtered_indices: Vec<usize>,
    total_seen: usize,
    dropped_total: usize,
    level_filter: Option<LogLevel>,
    search_query: String,
}

#[derive(Clone)]
struct LogEntryDetails {
    abs_line: usize,
    level: LogLevel,
    text: String,
    chars: usize,
    bytes: usize,
    buffered_rows: usize,
    filtered_active: bool,
}

fn open_log_entry_modal(details: LogEntryDetails, window: &mut Window, cx: &mut App) {
    window.open_modal(cx, move |modal, _w, cx| {
        let theme = cx.theme();
        let level_color = details.level.color(theme);

        let metadata_row = |label: String, value: String| {
            h_flex()
                .w_full()
                .px_2()
                .py_1()
                .justify_between()
                .border_b_1()
                .border_color(theme.border.opacity(0.2))
                .child(
                    div()
                        .w(px(180.0))
                        .text_color(theme.muted_foreground)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(label),
                )
                .child(div().flex_1().text_color(theme.foreground).child(value))
        };

        modal
            .width(px(980.0))
            .max_w(px(1200.0))
            .show_close(true)
            .title(t!("LogDrawer.EntryDetails").to_string())
            .child(
                v_flex()
                    .w_full()
                    .gap_3()
                    .child(
                        div()
                            .w_full()
                            .px_3()
                            .py_2()
                            .rounded(px(8.0))
                            .bg(level_color.opacity(0.12))
                            .border_1()
                            .border_color(level_color.opacity(0.35))
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .px_2()
                                            .py_0p5()
                                            .rounded(px(999.0))
                                            .bg(level_color.opacity(0.2))
                                            .text_color(level_color)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(details.level.label()),
                                    )
                                    .child(
                                        div()
                                            .text_color(theme.foreground)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(
                                                t!(
                                                    "LogDrawer.LineNumber",
                                                    number = details.abs_line
                                                )
                                                .into_owned(),
                                            ),
                                    ),
                            ),
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.background)
                            .child(metadata_row(
                                t!("LogDrawer.Line").to_string(),
                                details.abs_line.to_string(),
                            ))
                            .child(metadata_row(
                                t!("LogDrawer.Level").to_string(),
                                details.level.label().to_string(),
                            ))
                            .child(metadata_row(
                                t!("LogDrawer.Characters").to_string(),
                                details.chars.to_string(),
                            ))
                            .child(metadata_row(
                                t!("LogDrawer.Utf8Bytes").to_string(),
                                details.bytes.to_string(),
                            ))
                            .child(metadata_row(
                                t!("LogDrawer.BufferedRows").to_string(),
                                details.buffered_rows.to_string(),
                            ))
                            .child(metadata_row(
                                t!("LogDrawer.FilterActive").to_string(),
                                if details.filtered_active {
                                    t!("LogDrawer.Yes").to_string()
                                } else {
                                    t!("LogDrawer.No").to_string()
                                },
                            )),
                    )
                    .child(
                        v_flex()
                            .w_full()
                            .gap_1()
                            .child(
                                div()
                                    .text_color(theme.muted_foreground)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(t!("LogDrawer.FullMessage").to_string()),
                            )
                            .child(
                                div()
                                    .w_full()
                                    .px_3()
                                    .py_2()
                                    .rounded(px(8.0))
                                    .bg(theme.muted.opacity(0.08))
                                    .border_1()
                                    .border_color(theme.border.opacity(0.35))
                                    .text_color(theme.foreground)
                                    .child(details.text.clone()),
                            ),
                    ),
            )
    });
}

impl LogStore {
    fn new() -> Self {
        Self {
            rows: VecDeque::new(),
            filtered_indices: Vec::new(),
            total_seen: 0,
            dropped_total: 0,
            level_filter: None,
            search_query: String::new(),
        }
    }

    fn clear(&mut self) {
        self.rows.clear();
        self.filtered_indices.clear();
        self.total_seen = 0;
        self.dropped_total = 0;
    }

    fn has_active_filter(&self) -> bool {
        self.level_filter.is_some() || !self.search_query.is_empty()
    }

    fn visible_count(&self) -> usize {
        if self.has_active_filter() {
            self.filtered_indices.len()
        } else {
            self.rows.len()
        }
    }

    fn refilter_all(&mut self) {
        self.filtered_indices.clear();
        if !self.has_active_filter() {
            return;
        }

        let query = self.search_query.to_ascii_lowercase();
        let has_query = !query.is_empty();
        for (ix, row) in self.rows.iter().enumerate() {
            if let Some(level) = self.level_filter {
                if row.level != level {
                    continue;
                }
            }

            if has_query && !row.text.to_ascii_lowercase().contains(&query) {
                continue;
            }

            self.filtered_indices.push(ix);
        }
    }

    fn append_batch(&mut self, lines: Vec<String>) {
        if lines.is_empty() {
            return;
        }

        let query = self.search_query.to_ascii_lowercase();
        let has_query = !query.is_empty();
        let level_filter = self.level_filter;

        for line in lines {
            self.total_seen += 1;
            let row = LogRow {
                abs_line: self.total_seen,
                level: LogLevel::from_line(&line),
                text: line,
            };

            let row_ix = self.rows.len();
            let matches = if let Some(level) = level_filter {
                if row.level != level {
                    false
                } else if has_query {
                    row.text.to_ascii_lowercase().contains(&query)
                } else {
                    true
                }
            } else if has_query {
                row.text.to_ascii_lowercase().contains(&query)
            } else {
                false
            };

            self.rows.push_back(row);

            if self.has_active_filter() && matches {
                self.filtered_indices.push(row_ix);
            }
        }

        self.trim_if_needed();
    }

    fn trim_if_needed(&mut self) {
        if self.rows.len() <= MAX_BUFFERED_LINES {
            return;
        }

        let drop_count = TRIM_CHUNK_LINES.min(self.rows.len());
        for _ in 0..drop_count {
            let _ = self.rows.pop_front();
        }
        self.dropped_total += drop_count;

        if self.has_active_filter() {
            self.filtered_indices.retain(|ix| *ix >= drop_count);
            for ix in &mut self.filtered_indices {
                *ix -= drop_count;
            }
        }
    }

    fn set_level_filter(&mut self, level: Option<LogLevel>) {
        self.level_filter = level;
        self.refilter_all();
    }

    fn set_search_query(&mut self, query: String) {
        let next = query.trim().to_ascii_lowercase();
        if self.search_query == next {
            return;
        }
        self.search_query = next;
        self.refilter_all();
    }

    fn row_for_visible(&self, visible_row: usize) -> Option<&LogRow> {
        if self.has_active_filter() {
            let base_ix = *self.filtered_indices.get(visible_row)?;
            self.rows.get(base_ix)
        } else {
            self.rows.get(visible_row)
        }
    }

    fn entry_details_for_visible(&self, visible_row: usize) -> Option<LogEntryDetails> {
        let row = self.row_for_visible(visible_row)?;
        Some(LogEntryDetails {
            abs_line: row.abs_line,
            level: row.level,
            text: row.text.clone(),
            chars: row.text.chars().count(),
            bytes: row.text.len(),
            buffered_rows: self.rows.len(),
            filtered_active: self.has_active_filter(),
        })
    }
}

#[derive(Clone)]
struct LogTableDelegate {
    store: Rc<RefCell<LogStore>>,
    columns: Vec<Column>,
}

impl LogTableDelegate {
    fn new(store: Rc<RefCell<LogStore>>) -> Self {
        Self {
            store,
            columns: vec![
                Column::new("line", t!("LogDrawer.Line").to_string())
                    .width(px(90.0))
                    .resizable(true),
                Column::new("level", t!("LogDrawer.Level").to_string())
                    .width(px(88.0))
                    .resizable(true),
                Column::new("message", t!("LogDrawer.Message").to_string())
                    .width(px(1600.0))
                    .resizable(true),
            ],
        }
    }
}

impl TableDelegate for LogTableDelegate {
    fn columns_count(&self, _cx: &App) -> usize {
        self.columns.len()
    }

    fn rows_count(&self, _cx: &App) -> usize {
        self.store.borrow().visible_count()
    }

    fn column(&self, col_ix: usize, _cx: &App) -> &Column {
        &self.columns[col_ix]
    }

    fn render_tr(
        &self,
        row_ix: usize,
        _window: &mut Window,
        cx: &mut Context<Table<Self>>,
    ) -> Stateful<Div> {
        let theme = cx.theme();
        let base_bg = if row_ix.is_multiple_of(2) {
            theme.background
        } else {
            theme.background.opacity(0.96)
        };

        h_flex()
            .id(("row", row_ix))
            .cursor_pointer()
            .hover(|s| s.bg(theme.accent.opacity(0.08)))
            .bg(base_bg)
            .border_b_1()
            .border_color(theme.border.opacity(0.25))
    }

    fn render_td(
        &self,
        row_ix: usize,
        col_ix: usize,
        _window: &mut Window,
        cx: &mut Context<Table<Self>>,
    ) -> impl IntoElement {
        let theme = cx.theme().clone();
        let store = self.store.clone();
        let borrowed = self.store.borrow();
        let Some(row) = borrowed.row_for_visible(row_ix) else {
            return div().into_any_element();
        };

        match col_ix {
            0 => div()
                .id(format!("log-cell-{}-{}", row_ix, 0))
                .w_full()
                .px_2()
                .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    let details = {
                        let borrowed = store.borrow();
                        borrowed.entry_details_for_visible(row_ix)
                    };

                    if let Some(details) = details {
                        open_log_entry_modal(details, window, cx);
                    }
                })
                .text_color(theme.muted_foreground)
                .child(format!("{}", row.abs_line))
                .into_any_element(),
            1 => {
                let level_color = row.level.color(&theme);
                let store = self.store.clone();
                div()
                    .id(format!("log-cell-{}-{}", row_ix, 1))
                    .w_full()
                    .px_2()
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        let details = {
                            let borrowed = store.borrow();
                            borrowed.entry_details_for_visible(row_ix)
                        };

                        if let Some(details) = details {
                            open_log_entry_modal(details, window, cx);
                        }
                    })
                    .child(
                        h_flex()
                            .h(px(22.0))
                            .px_2()
                            .items_center()
                            .justify_center()
                            .rounded(px(999.0))
                            .bg(row.level.tint(&theme).opacity(0.95))
                            .border_1()
                            .border_color(level_color.opacity(0.55))
                            .text_color(level_color)
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(row.level.label()),
                    )
                    .into_any_element()
            }
            _ => {
                let level_color = row.level.color(&theme);
                let store = self.store.clone();
                div()
                    .id(format!("log-cell-{}-{}", row_ix, col_ix))
                    .w_full()
                    .px_2()
                    .py_1()
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        let details = {
                            let borrowed = store.borrow();
                            borrowed.entry_details_for_visible(row_ix)
                        };

                        if let Some(details) = details {
                            open_log_entry_modal(details, window, cx);
                        }
                    })
                    .rounded(px(4.0))
                    .bg(row.level.tint(&theme).opacity(0.45))
                    .text_color(level_color)
                    .child(row.text.clone())
                    .into_any_element()
            }
        }
    }

    fn load_more(&mut self, _window: &mut Window, _cx: &mut Context<Table<Self>>) {}

    fn is_eof(&self, _cx: &App) -> bool {
        true
    }

    fn visible_rows_changed(
        &mut self,
        _visible_range: Range<usize>,
        _window: &mut Window,
        _cx: &mut Context<Table<Self>>,
    ) {
    }
}

/// Where a drawer's lines come from.
enum LogSource {
    /// Everything the engine logs (Mission Control).
    Live,
    /// One editor task's own log: the lines emitted inside that task's span,
    /// so nothing from any other task or the rest of the engine appears.
    Task(Arc<TaskLog>),
}

pub struct LogDrawer {
    source: LogSource,
    store: Rc<RefCell<LogStore>>,
    table: Option<Entity<Table<LogTableDelegate>>>,
    search_input: Option<Entity<InputState>>,
    locked_to_bottom: bool,
    error_message: Option<String>,
    _background_task: Option<Task<()>>,
}

impl LogDrawer {
    pub fn new(_cx: &mut Context<Self>) -> Self {
        Self::with_source(LogSource::Live)
    }

    /// A drawer that shows only `log`, one editor task's log. It uses the same
    /// table, level filters and search as Mission Control's log view.
    pub fn for_task(log: Arc<TaskLog>, _cx: &mut Context<Self>) -> Self {
        Self::with_source(LogSource::Task(log))
    }

    fn with_source(source: LogSource) -> Self {
        Self {
            source,
            store: Rc::new(RefCell::new(LogStore::new())),
            table: None,
            search_input: None,
            locked_to_bottom: true,
            error_message: None,
            _background_task: None,
        }
    }

    fn ensure_table(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search_input.is_none() {
            let input = cx.new(|cx| {
                InputState::new(window, cx).placeholder(t!("LogDrawer.SearchLogs").to_string())
            });
            self.search_input = Some(input);
        }

        if self.table.is_some() {
            return;
        }

        let delegate = LogTableDelegate::new(self.store.clone());
        let table = cx.new(|cx| {
            Table::new(delegate, window, cx)
                .sortable(false)
                .col_movable(false)
                .col_resizable(true)
                .row_selectable(false)
                .col_selectable(false)
                .loop_selection(false)
                .stripe(true)
        });

        self.table = Some(table);
    }

    pub fn start_monitoring(&mut self, cx: &mut Context<Self>) {
        if self._background_task.is_some() {
            return;
        }

        if let LogSource::Task(log) = &self.source {
            self.monitor_task_log(Arc::clone(log), cx);
            return;
        }

        let rx = crate::subscribe_live_logs();

        let task = cx.spawn(async move |this, cx| {
            let mut pending: Vec<String> = Vec::with_capacity(LIVE_BATCH_MAX_LINES * 4);
            loop {
                let Ok(first_line) = rx.recv().await else {
                    break;
                };
                pending.push(first_line);

                let flush_deadline =
                    std::time::Instant::now() + Duration::from_millis(INGEST_FLUSH_INTERVAL_MS);

                loop {
                    if pending.len() >= LIVE_BATCH_MAX_LINES
                        || std::time::Instant::now() >= flush_deadline
                    {
                        break;
                    }

                    if let Ok(line) = rx.try_recv() {
                        pending.push(line);
                        continue;
                    }

                    smol::Timer::after(Duration::from_millis(1)).await;
                }

                if pending.is_empty() {
                    continue;
                }

                let batch = std::mem::take(&mut pending);
                cx.update(|cx| {
                    if let Some(this) = this.upgrade() {
                        this.update(cx, |drawer, cx| {
                            drawer.ingest_lines(batch, cx);
                        });
                    }
                });
            }
        });

        self._background_task = Some(task);
        self.error_message = None;
        cx.notify();
    }

    /// Follow one task's log by cursor. The task writes into a bounded buffer
    /// and this reads only what is new, so a task that logs faster than the
    /// UI repaints costs the task nothing.
    fn monitor_task_log(&mut self, log: Arc<TaskLog>, cx: &mut Context<Self>) {
        let task = cx.spawn(async move |this, cx| {
            let mut cursor = 0u64;
            loop {
                let read = log.read_from(cursor);
                cursor = read.next_cursor;
                let mut batch = Vec::with_capacity(read.lines.len() + 1);
                if read.dropped > 0 {
                    batch.push(format!(
                        "... {} earlier line(s) were dropped from this task's log buffer",
                        read.dropped
                    ));
                }
                batch.extend(read.lines);
                if !batch.is_empty() {
                    let alive = cx.update(|cx| {
                        let Some(this) = this.upgrade() else {
                            return false;
                        };
                        this.update(cx, |drawer, cx| drawer.ingest_lines(batch, cx));
                        true
                    });
                    if !alive {
                        break;
                    }
                }
                smol::Timer::after(Duration::from_millis(TASK_LOG_POLL_MS)).await;
            }
        });
        self._background_task = Some(task);
        self.error_message = None;
        cx.notify();
    }

    fn ingest_lines(&mut self, lines: Vec<String>, cx: &mut Context<Self>) {
        if lines.is_empty() {
            return;
        }

        self.store.borrow_mut().append_batch(lines);

        self.refresh_table(cx);
        if self.locked_to_bottom {
            self.scroll_to_bottom(cx);
        }

        cx.notify();
    }

    fn refresh_table(&mut self, cx: &mut Context<Self>) {
        if let Some(table) = self.table.clone() {
            table.update(cx, |_, cx| {
                cx.notify();
            });
        }
    }

    fn scroll_to_bottom(&mut self, cx: &mut Context<Self>) {
        let visible_count = self.store.borrow().visible_count();
        if visible_count == 0 {
            return;
        }

        if let Some(table) = self.table.clone() {
            table.update(cx, |table, cx| {
                table.scroll_to_row(visible_count - 1, cx);
            });
        }
    }

    fn clear_logs(&mut self, cx: &mut Context<Self>) {
        self.store.borrow_mut().clear();
        self.refresh_table(cx);
        cx.notify();
    }

    fn set_level_filter(&mut self, level: Option<LogLevel>, cx: &mut Context<Self>) {
        self.store.borrow_mut().set_level_filter(level);
        self.refresh_table(cx);

        if self.locked_to_bottom {
            self.scroll_to_bottom(cx);
        }

        cx.notify();
    }

    fn set_search_query(&mut self, query: String, cx: &mut Context<Self>) {
        self.store.borrow_mut().set_search_query(query);
        self.refresh_table(cx);

        if self.locked_to_bottom {
            self.scroll_to_bottom(cx);
        }

        cx.notify();
    }

    fn jump_to_latest(
        &mut self,
        _event: &gpui::ClickEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.locked_to_bottom = true;
        self.scroll_to_bottom(cx);
        cx.notify();
    }

    fn handle_scroll(
        &mut self,
        event: &gpui::ScrollWheelEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let scrolling_up = match event.delta {
            ScrollDelta::Pixels(delta) => delta.y > px(0.0),
            ScrollDelta::Lines(delta) => delta.y > 0.0,
        };

        if scrolling_up && self.locked_to_bottom {
            self.locked_to_bottom = false;
            cx.notify();
        }
    }
}

impl Render for LogDrawer {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_table(window, cx);
        let theme = cx.theme().clone();

        if let Some(search_input) = self.search_input.as_ref() {
            let search_query = search_input.read(cx).value().to_string();
            if self.store.borrow().search_query != search_query.trim().to_ascii_lowercase() {
                self.set_search_query(search_query, cx);
            }
        }

        let store = self.store.borrow();
        let visible_count = store.visible_count();
        let buffered_count = store.rows.len();
        let total_seen = store.total_seen;
        let dropped_total = store.dropped_total;
        let active_search = store.search_query.clone();
        drop(store);

        v_flex()
            .size_full()
            .bg(theme.background)
            .child(
                chrome::toolbar(cx)
                    .justify_between()
                    .child(
                        div().text_color(theme.muted_foreground).child(
                            t!(
                                "LogDrawer.Counts",
                                shown = visible_count,
                                buffered = buffered_count,
                                seen = total_seen,
                                dropped = dropped_total
                            )
                            .into_owned(),
                        ),
                    )
                    .child(
                        h_flex()
                            .gap_2()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(
                                Button::new("clear-logs")
                                    .label(t!("LogDrawer.Clear").to_string())
                                    .icon(IconName::Trash)
                                    .on_click(cx.listener(|this, _event, _window, cx| {
                                        this.clear_logs(cx);
                                    })),
                            )
                            .when(!self.locked_to_bottom, |this| {
                                this.child(
                                    Button::new("jump-to-latest")
                                        .label(t!("LogDrawer.JumpToLatest").to_string())
                                        .icon(IconName::ChevronDown)
                                        .on_click(cx.listener(Self::jump_to_latest)),
                                )
                            }),
                    ),
            )
            .child(
                chrome::toolbar(cx)
                    .child(match self.search_input.as_ref() {
                        Some(search_input) => div()
                            .flex_1()
                            .max_w(px(380.0))
                            .child(TextInput::new(search_input))
                            .into_any_element(),
                        None => div().flex_1().into_any_element(),
                    })
                    .when(!active_search.is_empty(), |this| {
                        this.child(
                            Button::new("clear-search")
                                .label(t!("LogDrawer.ClearSearch").to_string())
                                .on_click(cx.listener(|this, _event, window, cx| {
                                    if let Some(search_input) = this.search_input.as_ref() {
                                        search_input.update(cx, |input, cx| {
                                            input.set_value("", window, cx);
                                        });
                                    }
                                    this.set_search_query(String::new(), cx);
                                })),
                        )
                    })
                    .child(
                        Button::new("filter-all")
                            .label(t!("LogDrawer.All").to_string())
                            .when(self.store.borrow().level_filter.is_none(), |btn| {
                                btn.primary()
                            })
                            .on_click(cx.listener(|this, _event, _window, cx| {
                                this.set_level_filter(None, cx);
                            })),
                    )
                    .child(
                        Button::new("filter-error")
                            .label(t!("LogDrawer.Errors").to_string())
                            .when(
                                self.store.borrow().level_filter == Some(LogLevel::Error),
                                |btn| btn.primary(),
                            )
                            .on_click(cx.listener(|this, _event, _window, cx| {
                                this.set_level_filter(Some(LogLevel::Error), cx);
                            })),
                    )
                    .child(
                        Button::new("filter-warn")
                            .label(t!("LogDrawer.Warnings").to_string())
                            .when(
                                self.store.borrow().level_filter == Some(LogLevel::Warn),
                                |btn| btn.primary(),
                            )
                            .on_click(cx.listener(|this, _event, _window, cx| {
                                this.set_level_filter(Some(LogLevel::Warn), cx);
                            })),
                    )
                    .child(
                        Button::new("filter-info")
                            .label(t!("LogDrawer.Info").to_string())
                            .when(
                                self.store.borrow().level_filter == Some(LogLevel::Info),
                                |btn| btn.primary(),
                            )
                            .on_click(cx.listener(|this, _event, _window, cx| {
                                this.set_level_filter(Some(LogLevel::Info), cx);
                            })),
                    )
                    .child(
                        Button::new("filter-debug")
                            .label(t!("LogDrawer.Debug").to_string())
                            .when(
                                self.store.borrow().level_filter == Some(LogLevel::Debug),
                                |btn| btn.primary(),
                            )
                            .on_click(cx.listener(|this, _event, _window, cx| {
                                this.set_level_filter(Some(LogLevel::Debug), cx);
                            })),
                    )
                    .child(
                        Button::new("filter-trace")
                            .label(t!("LogDrawer.Trace").to_string())
                            .when(
                                self.store.borrow().level_filter == Some(LogLevel::Trace),
                                |btn| btn.primary(),
                            )
                            .on_click(cx.listener(|this, _event, _window, cx| {
                                this.set_level_filter(Some(LogLevel::Trace), cx);
                            })),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .w_full()
                    .on_scroll_wheel(cx.listener(Self::handle_scroll))
                    .map(|this| {
                        if let Some(ref error) = self.error_message {
                            this.child(
                                v_flex().size_full().items_center().justify_center().child(
                                    div()
                                        .text_color(theme.muted_foreground)
                                        .child(error.clone()),
                                ),
                            )
                        } else if let Some(table) = self.table.clone() {
                            this.child(table)
                        } else {
                            this.child(
                                v_flex().size_full().items_center().justify_center().child(
                                    div()
                                        .text_color(theme.muted_foreground)
                                        .child(t!("LogDrawer.LoadingTable").to_string()),
                                ),
                            )
                        }
                    }),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::LogLevel;

    #[test]
    fn the_level_is_read_from_its_place_not_the_message() {
        let line = |level: &str, message: &str| {
            format!("2026-11-13 21:52:22.117 {level} cargo: {message}")
        };
        assert_eq!(
            LogLevel::from_line(&line(
                "WARN",
                "warning: unused import: `pulsar_error::Error`"
            )),
            LogLevel::Warn
        );
        assert_eq!(
            LogLevel::from_line(&line("INFO", "Compiling error-chain v0.12.4")),
            LogLevel::Info
        );
        assert_eq!(
            LogLevel::from_line(&line("ERROR", "error[E0432]")),
            LogLevel::Error
        );
        assert_eq!(LogLevel::from_line(&line("DEBUG", "x")), LogLevel::Debug);
        assert_eq!(LogLevel::from_line(&line("TRACE", "x")), LogLevel::Trace);
        assert_eq!(
            LogLevel::from_line("... 3 earlier line(s) were dropped (an ERROR among them)"),
            LogLevel::Unknown
        );
    }
}
