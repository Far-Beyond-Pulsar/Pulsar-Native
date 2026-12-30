//! The analysis tabs: tables that follow the selected frame or range, with
//! only the rows on screen built.

use std::ops::Range;
use std::rc::Rc;

use gpui::*;
use ui::{
    h_flex,
    input::TextInput,
    scroll::{Scrollbar, ScrollbarState},
    v_flex, ActiveTheme, Sizable as _,
};

use super::layout;
use super::queries::{self, SpanRef};
use super::style::{self, Palette};
use super::time::{delta_bytes, ms};
use super::SessionView;

const ROW_HEIGHT: f32 = 21.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BottomTab {
    Functions,
    CallTree,
    Waits,
    Scripts,
    MemoryChanges,
}

const TABS: [(BottomTab, &str); 5] = [
    (BottomTab::Functions, "Functions"),
    (BottomTab::CallTree, "Call tree"),
    (BottomTab::Waits, "Sync waits"),
    (BottomTab::Scripts, "Scripts"),
    (BottomTab::MemoryChanges, "Memory changes"),
];

/// A group count with thin separators.
pub fn count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[derive(Clone, Copy)]
struct Column {
    title: &'static str,
    /// Its share of the table's width, against the other columns'.
    width: f32,
    /// Right-aligned and sorted largest first.
    numeric: bool,
}

const fn text_column(title: &'static str, width: f32) -> Column {
    Column {
        title,
        width,
        numeric: false,
    }
}

const fn number(title: &'static str, width: f32) -> Column {
    Column {
        title,
        width,
        numeric: true,
    }
}

/// A cell box of `column`, its share of `total`.
fn cell_box(column: &Column, total: f32) -> Div {
    div()
        .w(relative(column.width / total.max(1.0)))
        .flex_shrink_0()
        .min_w_0()
        .px_3()
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
}

fn total_width(columns: &[Column]) -> f32 {
    columns.iter().map(|c| c.width).sum()
}

#[derive(Clone, Copy)]
enum Click {
    Span(SpanRef),
    /// Show a frame's memory.
    Frame(usize),
}

struct TableRow {
    cells: Vec<SharedString>,
    /// Sort keys of the numeric columns (text columns sort by their cell).
    keys: Vec<i64>,
    click: Option<Click>,
    indent: f32,
}

#[derive(Default)]
struct Built {
    columns: Vec<Column>,
    rows: Vec<TableRow>,
    /// Shown instead of rows.
    empty: String,
    /// Shown under the header when the list is not everything.
    note: String,
    sortable: bool,
}

pub struct TableState {
    built: Rc<Built>,
    /// What `built` was made from: the tab and the source result's address.
    stamp: Option<(BottomTab, usize)>,
    /// Column and whether ascending.
    sort: Option<(usize, bool)>,
    scroll: UniformListScrollHandle,
    scrollbar: ScrollbarState,
}

impl TableState {
    pub fn new() -> Self {
        Self {
            built: Rc::default(),
            stamp: None,
            sort: None,
            scroll: UniformListScrollHandle::new(),
            scrollbar: ScrollbarState::default(),
        }
    }

    pub fn invalidate(&mut self) {
        self.stamp = None;
    }
}

impl SessionView {
    /// The address of the result the current tab shows, so the table is built
    /// once per result.
    fn table_source(&self) -> usize {
        fn address<T>(value: Option<&std::sync::Arc<T>>) -> usize {
            value.map_or(0, |v| std::sync::Arc::as_ptr(v) as *const u8 as usize)
        }
        match self.bottom_tab {
            BottomTab::Functions | BottomTab::Scripts => address(self.stats.value()),
            BottomTab::CallTree => address(self.tree.value()),
            BottomTab::Waits => address(self.edges.value()),
            BottomTab::MemoryChanges => address(self.changes.value()),
        }
    }

    fn lane_name(&self, track: u32) -> String {
        layout::lane_title(&self.recording, self.recording.tracks[track as usize].lane)
    }

    fn build_table(&self) -> Built {
        let mut built = Built::default();
        match self.bottom_tab {
            BottomTab::Functions | BottomTab::Scripts => {
                let scripts = self.bottom_tab == BottomTab::Scripts;
                built.sortable = true;
                built.columns = vec![
                    text_column("Scope", 304.0),
                    text_column("Lane", 252.0),
                    number("Self", 109.0),
                    number("Total", 136.0),
                    number("Calls", 103.0),
                    number("Total per frame", 225.0),
                    number("Worst", 136.0),
                ];
                let Some(stats) = self.stats.value() else {
                    built.empty = "Reading the recording…".into();
                    return built;
                };
                for t in &stats.totals {
                    let name = self.recording.string(t.agg.name);
                    if scripts && !queries::is_script(&self.recording, t.agg.name) {
                        continue;
                    }
                    if queries::is_wait(&self.recording, t.agg.name) && !scripts {
                        // Waits have their own tab.
                        continue;
                    }
                    let a = t.agg;
                    let per_frame = a.total_ns / stats.frames.max(1) as u64;
                    let track = self.recording.track(t.lane, 0).unwrap_or(0);
                    built.rows.push(TableRow {
                        cells: vec![
                            name.to_owned().into(),
                            layout::lane_title(&self.recording, t.lane).into(),
                            ms(a.self_ns).into(),
                            ms(a.total_ns).into(),
                            count(a.calls).into(),
                            ms(per_frame).into(),
                            ms(a.max_ns).into(),
                        ],
                        keys: vec![
                            0,
                            0,
                            a.self_ns as i64,
                            a.total_ns as i64,
                            a.calls as i64,
                            per_frame as i64,
                            a.max_ns as i64,
                        ],
                        click: Some(Click::Span(SpanRef {
                            track,
                            start_ns: a.max_start_ns,
                            duration_ns: a.max_ns,
                            self_ns: 0,
                            scope_id: a.max_scope_id,
                            name: a.name,
                        })),
                        indent: 0.0,
                    });
                }
                built.empty = if scripts {
                    "No script scopes in this range.".into()
                } else {
                    "Nothing in this range.".into()
                };
            }
            BottomTab::CallTree => {
                built.columns = vec![
                    text_column("Call tree", 660.0),
                    text_column("Lane", 300.0),
                    number("Duration", 150.0),
                    number("Self", 155.0),
                ];
                let Some(tree) = self.tree.value() else {
                    built.empty = "Reading the recording…".into();
                    return built;
                };
                let (rows, cut) = (&tree.0, tree.1);
                for r in rows {
                    // The track of a span at its own depth, for the click.
                    built.rows.push(TableRow {
                        cells: vec![
                            self.recording.string(r.span.name).to_owned().into(),
                            layout::lane_title(&self.recording, r.lane).into(),
                            ms(r.span.duration_ns).into(),
                            ms(r.span.self_ns).into(),
                        ],
                        keys: vec![0, 0, r.span.duration_ns as i64, r.span.self_ns as i64],
                        click: Some(Click::Span(r.span)),
                        indent: r.depth as f32 * 14.0,
                    });
                }
                if cut {
                    if rows.is_empty() {
                        built.empty =
                            "This range is too long for a call tree: select fewer frames or a span.".into();
                    } else {
                        built.note = format!(
                            "The first {} spans; select a span to see only what it called.",
                            count(rows.len() as u64)
                        );
                    }
                } else {
                    built.empty = "Nothing in this range.".into();
                }
            }
            BottomTab::Waits => {
                built.sortable = true;
                built.columns = vec![
                    text_column("Signal", 200.0),
                    text_column("From", 400.0),
                    text_column("To", 400.0),
                    number("Gap", 100.0),
                    text_column("How we know", 165.0),
                ];
                let (t0, t1) = self.selection_range();
                if t1 - t0 > queries::SYNC_LIMIT_NS {
                    built.empty = "Select a shorter range (up to 2 s) to see sync links.".into();
                    return built;
                }
                let Some(edges) = self.edges.value() else {
                    built.empty = "Reading the recording…".into();
                    return built;
                };
                for e in edges.iter() {
                    let gap = e.gap_ns();
                    built.rows.push(TableRow {
                        cells: vec![
                            e.label.to_string().into(),
                            format!(
                                "{} · {}",
                                self.lane_name(e.from.track),
                                self.recording.string(e.from.name)
                            )
                            .into(),
                            format!(
                                "{} · {}",
                                self.lane_name(e.to.track),
                                self.recording.string(e.to.name)
                            )
                            .into(),
                            ms(gap).into(),
                            e.source.describe().into(),
                        ],
                        keys: vec![0, 0, 0, gap as i64, 0],
                        click: Some(Click::Span(e.to)),
                        indent: 0.0,
                    });
                }
                built.empty = "No sync links in this range.".into();
            }
            BottomTab::MemoryChanges => {
                built.sortable = true;
                built.columns = vec![
                    number("Frame", 204.0),
                    text_column("Owner", 455.0),
                    text_column("Allocation", 450.0),
                    number("Change", 156.0),
                ];
                if !self.recording.has_allocations() {
                    built.empty = "This recording has no video allocation records (tick “Capture video memory” when recording).".into();
                    return built;
                }
                let Some(changes) = self.changes.value() else {
                    built.empty = "Reading the recording…".into();
                    return built;
                };
                for c in &changes.0 {
                    built.rows.push(TableRow {
                        cells: vec![
                            c.frame.to_string().into(),
                            c.owner.to_string().into(),
                            c.label.to_string().into(),
                            delta_bytes(c.delta).into(),
                        ],
                        keys: vec![c.frame as i64, 0, 0, c.delta],
                        click: Some(Click::Frame(c.frame)),
                        indent: 0.0,
                    });
                }
                if changes.1 {
                    built.note = format!(
                        "The first {} changes of the range.",
                        count(changes.0.len() as u64)
                    );
                }
                built.empty = "No video allocations or frees in this range.".into();
            }
        }
        if !self.filter.is_empty() {
            let filter = &self.filter;
            let before = built.rows.len();
            built.rows.retain(|r| {
                r.cells
                    .iter()
                    .take(3)
                    .any(|c| c.to_lowercase().contains(filter.as_str()))
            });
            if built.rows.is_empty() && before > 0 {
                built.empty = "No row matches the filter.".into();
            }
        }
        if built.sortable {
            let default = match self.bottom_tab {
                BottomTab::Functions | BottomTab::Scripts => Some((2, false)),
                BottomTab::Waits => None,
                BottomTab::MemoryChanges => None,
                BottomTab::CallTree => None,
            };
            if let Some((column, ascending)) = self.table.sort.or(default) {
                if let Some(spec) = built.columns.get(column).copied() {
                    if spec.numeric {
                        built
                            .rows
                            .sort_by_key(|r| std::cmp::Reverse(r.keys[column]));
                    } else {
                        built
                            .rows
                            .sort_by(|a, b| a.cells[column].cmp(&b.cells[column]));
                    }
                    if ascending {
                        built.rows.reverse();
                    }
                }
            }
        }
        built
    }

    fn table_rows(&mut self, range: Range<usize>, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let built = Rc::clone(&self.table.built);
        let p = Palette::new(cx.theme());
        let (foreground, line, active) = (p.foreground, p.row_line, p.active);
        let total = total_width(&built.columns);
        // Memory changes colour what grew and what was freed.
        let changes = self.bottom_tab == BottomTab::MemoryChanges;
        let selected = self.selected.map(|s| s.scope_id);
        range
            .filter_map(|i| built.rows.get(i).map(|r| (i, r)))
            .map(|(i, row)| {
                let on = matches!(row.click, Some(Click::Span(s)) if Some(s.scope_id) == selected);
                let cells = row.cells.iter().zip(&built.columns).enumerate().map(
                    |(column, (cell, spec))| {
                        let ink = match row.keys.get(column) {
                            Some(&delta) if changes && column == 3 => p.change(delta),
                            _ => foreground,
                        };
                        cell_box(spec, total)
                            .text_color(ink)
                            .when_numeric(spec.numeric)
                            .child(
                                div()
                                    .pl(px(if column == 0 { row.indent } else { 0.0 }))
                                    .child(cell.clone()),
                            )
                    },
                );
                let click = row.click;
                h_flex()
                    .id(("profiler-row", i))
                    .w_full()
                    .h(px(ROW_HEIGHT))
                    .items_center()
                    .text_xs()
                    .line_height(px(16.0))
                    .border_b_1()
                    .border_color(line)
                    .cursor_pointer()
                    .bg(if on { active } else { transparent_black() })
                    .hover(move |s| s.bg(active))
                    .on_click(cx.listener(move |v, _, _, cx| match click {
                        Some(Click::Span(span)) => v.select_span(span, cx),
                        Some(Click::Frame(frame)) => {
                            v.side_tab = super::SideTab::Memory;
                            v.select_frames(frame, frame, cx);
                            v.refresh_queries(cx);
                        }
                        None => {}
                    }))
                    .children(cells)
                    .into_any_element()
            })
            .collect()
    }

    pub(super) fn bottom_panel(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let stamp = (self.bottom_tab, self.table_source());
        if self.table.stamp != Some(stamp) {
            self.table.built = Rc::new(self.build_table());
            self.table.stamp = Some(stamp);
        }
        let built = Rc::clone(&self.table.built);
        let p = Palette::new(cx.theme());
        let (border, muted, secondary, background) = (p.border, p.muted, p.secondary, p.background);

        let tabs = h_flex()
            .w_full()
            .h(px(style::TABS_HEIGHT))
            .flex_shrink_0()
            .items_center()
            .bg(secondary)
            .children(TABS.into_iter().map(|(tab, title)| {
                style::tab(title, self.bottom_tab == tab, &p).on_click(cx.listener(
                    move |v, _, _, cx| {
                        v.bottom_tab = tab;
                        v.table.sort = None;
                        v.table.invalidate();
                        v.refresh_queries(cx);
                        cx.notify();
                    },
                ))
            }))
            .child(div().flex_1())
            .child(
                div()
                    .px_3()
                    .text_xs()
                    .text_color(muted)
                    .child(if built.note.is_empty() {
                        format!("{} rows", count(built.rows.len() as u64))
                    } else {
                        built.note.clone()
                    }),
            )
            .child(
                div()
                    .w(px(180.0))
                    .mr_2()
                    .child(TextInput::new(&self.search).xsmall()),
            );

        let total = total_width(&built.columns);
        let header = h_flex()
            .w_full()
            .h(px(22.0))
            .flex_shrink_0()
            .items_center()
            .bg(p.head)
            .border_b_1()
            .border_color(border)
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .text_color(muted)
            .children(built.columns.iter().enumerate().map(|(i, c)| {
                let sortable = built.sortable;
                let arrow = match self.table.sort {
                    Some((column, ascending)) if column == i => {
                        if ascending {
                            " ▲"
                        } else {
                            " ▼"
                        }
                    }
                    _ => "",
                };
                cell_box(c, total)
                    .id(("profiler-column", i))
                    .when_numeric(c.numeric)
                    .child(format!("{}{arrow}", c.title))
                    .on_click(cx.listener(move |v, _, _, cx| {
                        if sortable {
                            v.table.sort = Some(match v.table.sort {
                                Some((column, ascending)) if column == i => (i, !ascending),
                                _ => (i, false),
                            });
                            v.table.invalidate();
                            cx.notify();
                        }
                    }))
            }));

        let body: AnyElement = if built.rows.is_empty() {
            div()
                .flex_1()
                .p_3()
                .text_xs()
                .text_color(muted)
                .child(built.empty.clone())
                .into_any_element()
        } else {
            let list = uniform_list(
                "profiler-table",
                built.rows.len(),
                cx.processor(|view, range: Range<usize>, _window, cx| view.table_rows(range, cx)),
            )
            .track_scroll(&self.table.scroll)
            .size_full();
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .child(list)
                .child(div().absolute().inset_0().child(Scrollbar::vertical(
                    &self.table.scrollbar,
                    &self.table.scroll,
                )))
                .into_any_element()
        };

        v_flex()
            .size_full()
            .min_h_0()
            .bg(background)
            .child(tabs)
            .child(header)
            .child(body)
    }
}

trait NumericCell {
    fn when_numeric(self, numeric: bool) -> Self;
}

impl<E: Styled> NumericCell for E {
    fn when_numeric(self, numeric: bool) -> Self {
        if numeric {
            self.text_right()
        } else {
            self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::count;

    #[test]
    fn counts_are_grouped() {
        assert_eq!(count(0), "0");
        assert_eq!(count(999), "999");
        assert_eq!(count(1_000), "1,000");
        assert_eq!(count(299_942_939), "299,942,939");
    }
}
