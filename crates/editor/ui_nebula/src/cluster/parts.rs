//! The pieces that the cluster's tabs are put together from: panels, figures,
//! meters, tables and states. Their sizes are those of the cluster's web page
//! (`nebula-web`'s `style.css`), which takes them from the editor's theme at a
//! font size of 14.

use gpui::prelude::FluentBuilder;
use gpui::*;
use pulsar_nebula::proto::wire::AgentStatus;
use ui::theme::Theme;
use ui::{h_flex, v_flex, ActiveTheme as _, Icon, IconName, StyledExt as _};
use ui_common::chrome::{self, Severity};
use ui_common::tokens;

use super::model::{Fate, Job, Place};
use crate::view::style::{mix, SERIES};

/// Compiles that came from the cluster's cache.
pub const CACHE: u32 = 0x8b5cf6;
/// The time of a job in which its inputs were fetched.
pub const FETCHING: u32 = 0x848484;
/// What ran on this machine, where the cluster's use is [`SERIES`]' first.
pub const HERE: u32 = 0xc98500;
/// The line over an area of use.
pub const USE_LINE: u32 = 0x5aa2f2;

/// A length of the page, in its pixels at a font size of 14.
pub fn d(pixels: f32) -> Rems {
    rems(pixels / 14.0)
}

pub fn hex(color: u32) -> Hsla {
    rgb(color).into()
}

/// The colours of the page, from the theme.
#[derive(Clone, Copy)]
pub struct Tones {
    pub background: Hsla,
    pub foreground: Hsla,
    pub muted: Hsla,
    pub border: Hsla,
    /// Heads, tiles and the row of tabs.
    pub surface: Hsla,
    pub hover: Hsla,
    pub good: Hsla,
    pub info: Hsla,
    pub warn: Hsla,
    pub bad: Hsla,
    pub accent: Hsla,
}

impl Tones {
    pub fn new(theme: &Theme) -> Self {
        Self {
            background: theme.background,
            foreground: theme.foreground,
            muted: mix(theme.muted_foreground, theme.foreground, 0.34),
            border: theme.border,
            surface: theme.tab_bar,
            hover: theme.list_hover,
            good: theme.green,
            // The theme's own is a ground for text, and too dark to be one.
            info: if theme.is_dark() {
                hex(0x38bdf8)
            } else {
                theme.info
            },
            warn: theme.yellow,
            bad: theme.red,
            accent: theme.blue,
        }
    }

    pub fn of(&self, severity: Severity) -> Hsla {
        match severity {
            Severity::Success => self.good,
            Severity::Info => self.info,
            Severity::Warning => self.warn,
            Severity::Error => self.bad,
        }
    }

    /// The colour of `job`, whose build has the colour `of_build`.
    pub fn job(&self, job: &Job, of_build: Hsla) -> Hsla {
        match job.fate {
            Some(Fate::Failed) => self.bad,
            Some(Fate::Again | Fate::Redone) => self.warn,
            None if job.place == Place::Cache => hex(CACHE),
            None => of_build,
        }
    }
}

pub fn tones(cx: &App) -> Tones {
    Tones::new(cx.theme())
}

/// The colour that is the `at`-th in the series.
pub fn series(at: usize) -> Hsla {
    hex(SERIES[at % SERIES.len()])
}

/// A state, said by an icon, a colour and a word.
pub fn state(severity: Severity, word: impl Into<SharedString>, cx: &App) -> Div {
    state_of(severity.icon(), tones(cx).of(severity), word)
}

pub fn state_of(icon: IconName, color: Hsla, word: impl Into<SharedString>) -> Div {
    h_flex()
        .gap_1()
        .flex_none()
        .whitespace_nowrap()
        .text_color(color)
        .child(Icon::new(icon).size(tokens::ICON_BUTTON))
        .child(word.into())
}

/// The state of a machine, which is that of its worst agent.
pub fn machine_state(agents: &[&AgentStatus], cx: &App) -> Div {
    if agents.iter().any(|a| !a.alive) {
        state(Severity::Error, "Lost", cx)
    } else if agents.iter().any(|a| a.paused) {
        state(Severity::Warning, "Paused", cx)
    } else {
        state(Severity::Success, "Ready", cx)
    }
}

/// A square of a build's colour.
pub fn swatch(color: Hsla) -> Div {
    div().flex_none().size(d(9.0)).rounded_xs().bg(color)
}

/// A scrolling page of sections.
pub fn page(id: &'static str, content: impl IntoElement) -> AnyElement {
    div()
        .id(id)
        .size_full()
        .child(
            v_flex()
                .size_full()
                .child(content)
                .scrollable(ui::scroll::ScrollbarAxis::Vertical),
        )
        .into_any_element()
}

/// The sections of a page, one under the other.
pub fn sections() -> Div {
    v_flex()
        .w_full()
        .max_w(d(1800.0))
        .mx_auto()
        .p(d(12.0))
        .gap(d(12.0))
}

/// A section under a head that names it, with a note on the head's right.
pub fn card(title: impl Into<SharedString>, note: impl IntoElement, cx: &App) -> Div {
    let tone = tones(cx);
    v_flex()
        .w_full()
        .flex_none()
        .min_w_0()
        .border_1()
        .border_color(tone.border)
        .rounded(cx.theme().radius)
        .overflow_hidden()
        .child(
            chrome::header(cx)
                .bg(tone.surface)
                .px(d(12.0))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_sm()
                        .font_semibold()
                        .child(title.into()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_xs()
                        .text_color(tone.muted)
                        .child(note),
                ),
        )
}

/// What a section says when it has nothing to list.
pub fn quiet(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .p(d(12.0))
        .text_sm()
        .text_color(tones(cx).muted)
        .child(text.into())
}

/// What is not known, and why.
pub fn missing(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .italic()
        .text_color(tones(cx).muted)
        .child(text.into())
}

/// An empty section, with what to do next.
pub fn nothing(title: &'static str, next: &'static str, cx: &App) -> Div {
    div()
        .h(d(132.0))
        .child(chrome::empty_state(IconName::Info, title, next, cx))
}

/// A figure to read at a glance, between what it is and a note.
pub struct Tile {
    pub label: &'static str,
    pub value: String,
    /// After the value, smaller.
    pub of: String,
    pub note: SharedString,
    /// The note is a warning.
    pub warns: bool,
    pub bad: bool,
    pub live: bool,
}

impl Tile {
    pub fn new(
        label: &'static str,
        value: impl Into<String>,
        note: impl Into<SharedString>,
    ) -> Self {
        Self {
            label,
            value: value.into(),
            of: String::new(),
            note: note.into(),
            warns: false,
            bad: false,
            live: false,
        }
    }

    fn draw(self, cx: &App) -> Div {
        let tone = tones(cx);
        let line = hex(SERIES[0]);
        v_flex()
            .relative()
            .flex_1()
            .min_w(d(160.0))
            .px(d(12.0))
            .py(d(8.0))
            .border_1()
            .border_color(if self.bad {
                mix(tone.background, tone.bad, 0.45)
            } else {
                tone.border
            })
            .rounded(cx.theme().radius)
            .overflow_hidden()
            .bg(tone.surface)
            .child(div().text_xs().text_color(tone.muted).child(self.label))
            .child(
                h_flex()
                    .items_baseline()
                    .h(d(28.0))
                    .text_size(d(22.0))
                    .line_height(d(28.0))
                    .font_medium()
                    .font_family(tokens::MONO)
                    .whitespace_nowrap()
                    .when(self.bad, |el| el.text_color(tone.bad))
                    .child(self.value)
                    .when(!self.of.is_empty(), |el| {
                        el.child(
                            div()
                                .text_base()
                                .font_normal()
                                .text_color(tone.muted)
                                .child(self.of),
                        )
                    }),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(if self.warns { tone.warn } else { tone.muted })
                    .child(self.note),
            )
            .when(self.live, |el| {
                el.child(div().absolute().left_0().right_0().bottom_0().h(d(2.0)).bg(
                    linear_gradient(
                        90.0,
                        linear_color_stop(mix(tone.surface, line, 0.1), 0.0),
                        linear_color_stop(line, 1.0),
                    ),
                ))
            })
    }
}

pub fn tiles(tiles: impl IntoIterator<Item = Tile>, cx: &App) -> Div {
    h_flex()
        .w_full()
        .flex_none()
        .flex_wrap()
        .items_stretch()
        .gap(d(12.0))
        .children(tiles.into_iter().map(|tile| tile.draw(cx)))
}

/// A share as a bar `height` high.
pub fn track(share: f32, height: f32, color: Hsla, cx: &App) -> Div {
    div()
        .flex_1()
        .min_w_0()
        .h(d(height))
        .rounded(d(3.0))
        .overflow_hidden()
        .bg(tones(cx).hover)
        .child(
            div()
                .h_full()
                .w(relative(share.clamp(0.0, 1.0)))
                .rounded(d(3.0))
                .bg(color),
        )
}

/// A name, a share as a bar and what it is, on one line of a machine.
pub fn meter(name: impl Into<SharedString>, share: f32, hot: bool, said: Div, cx: &App) -> Div {
    let tone = tones(cx);
    h_flex()
        .w_full()
        .gap(d(8.0))
        .text_xs()
        .child(
            div()
                .flex_none()
                .w(d(34.0))
                .text_color(tone.muted)
                .child(name.into()),
        )
        .child(track(
            share,
            8.0,
            if hot { tone.warn } else { tone.accent },
            cx,
        ))
        .child(
            h_flex()
                .flex_none()
                .min_w(d(96.0))
                .justify_end()
                .whitespace_nowrap()
                .child(said),
        )
}

pub fn mono(text: impl Into<SharedString>) -> Div {
    div().font_family(tokens::MONO).child(text.into())
}

/// The name of a machine or a plugin, in a frame.
pub fn chip(text: impl Into<SharedString>, cx: &App) -> Div {
    mono(text)
        .flex_none()
        .px(d(5.0))
        .border_1()
        .border_color(tones(cx).border)
        .rounded(d(4.0))
        .text_xs()
        .whitespace_nowrap()
}

/// How wide each column of a table is, as shares of the whole.
pub type Columns<const N: usize> = [f32; N];

fn cell(wide: f32) -> Div {
    div()
        .flex_basis(relative(0.0))
        .flex_grow()
        .map(|mut el| {
            el.style().flex_grow = Some(wide);
            el
        })
        .min_w_0()
        .px(d(12.0))
        .overflow_hidden()
}

/// The heads of a table's columns.
pub fn table_head<const N: usize>(wide: Columns<N>, titles: [&'static str; N], cx: &App) -> Div {
    let tone = tones(cx);
    h_flex()
        .w_full()
        .h(d(24.0))
        .border_b_1()
        .border_color(tone.border)
        .text_xs()
        .font_medium()
        .text_color(tone.muted)
        .children(
            wide.into_iter()
                .zip(titles)
                .map(|(wide, title)| cell(wide).truncate().child(title)),
        )
}

pub fn table_row<const N: usize>(
    id: impl Into<ElementId>,
    wide: Columns<N>,
    cells: [AnyElement; N],
    cx: &App,
) -> Stateful<Div> {
    let tone = tones(cx);
    h_flex()
        .id(id)
        .w_full()
        .py(d(6.0))
        .border_b_1()
        .border_color(mix(tone.background, tone.border, 0.7))
        .text_sm()
        .hover(move |s| s.bg(tone.surface))
        .children(
            wide.into_iter()
                .zip(cells)
                .map(|(wide, content)| cell(wide).child(content)),
        )
}

/// A name, a share and its amount, on one line of a list of such.
pub fn share_row(name: String, wide: f32, share: f32, color: Hsla, said: String, cx: &App) -> Div {
    h_flex()
        .w_full()
        .gap(d(8.0))
        .px(d(12.0))
        .py(d(5.0))
        .text_xs()
        .child(div().flex_none().w(d(wide)).truncate().child(name))
        .child(track(share, 10.0, color, cx))
        .child(
            h_flex()
                .flex_none()
                .w(d(48.0))
                .justify_end()
                .child(mono(said)),
        )
}

/// A graph of `values` (0 to 1) as a line over a ground.
///
/// Colours in what scrolls are opaque: the renderer keeps what scrolls in a
/// texture, and draws what is see-through in it too dark.
pub fn area(values: Vec<f32>, line: Hsla, ground: Hsla) -> Canvas<()> {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let at = points(bounds, &values);
            paint_ground(window, bounds, &at, ground);
            paint_line(window, &at, line);
        },
    )
}

/// Where each of `values` is on a graph that fills `bounds`.
pub fn points(bounds: Bounds<Pixels>, values: &[f32]) -> Vec<Point<Pixels>> {
    let step = bounds.size.width / values.len().saturating_sub(1).max(1) as f32;
    let place = |(i, value): (usize, &f32)| {
        let y = bounds.bottom() - bounds.size.height * value.clamp(0.0, 1.0);
        point(bounds.left() + step * i as f32, y)
    };
    values.iter().enumerate().map(place).collect()
}

/// Fill what is under a graph.
pub fn paint_ground(
    window: &mut Window,
    bounds: Bounds<Pixels>,
    points: &[Point<Pixels>],
    color: Hsla,
) {
    let (Some(first), Some(last)) = (points.first(), points.last()) else {
        return;
    };
    let mut ground = PathBuilder::fill();
    ground.move_to(point(first.x, bounds.bottom()));
    for at in points {
        ground.line_to(*at);
    }
    ground.line_to(point(last.x, bounds.bottom()));
    ground.close();
    if let Ok(ground) = ground.build() {
        window.paint_path(ground, color);
    }
}

/// Draw the line of a graph.
pub fn paint_line(window: &mut Window, points: &[Point<Pixels>], color: Hsla) {
    if points.len() < 2 {
        return;
    }
    let mut line = PathBuilder::stroke(px(1.5));
    line.add_polygon(points, false);
    if let Ok(line) = line.build() {
        window.paint_path(line, color);
    }
}
