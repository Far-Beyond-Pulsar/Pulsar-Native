//! The details panel: the selected frame or range, the selected span, and
//! video memory.

use std::sync::Arc;

use gpui::prelude::FluentBuilder;
use gpui::*;
use ui::PixelsExt as _;
use ui::{h_flex, scroll::Scrollbar, v_flex, ActiveTheme};

use super::interpret;
use super::layout;
use super::queries::{LinkSource, SpanRef};
use super::style::{self, Palette};
use super::time::{self, bytes, delta_bytes, ms, severity, Severity};
use super::{SessionView, SideTab};

/// One "name: value" line of a section.
struct Line {
    name: String,
    value: String,
    value_color: Option<Hsla>,
    /// Said after the value, in its own colour: a change or a wait.
    extra: Option<(String, Hsla)>,
    /// A small bar under the line, 0 to 1.
    meter: Option<f32>,
    /// Clicking the line selects this span.
    span: Option<SpanRef>,
}

impl Line {
    fn new(name: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            value: value.into(),
            value_color: None,
            extra: None,
            meter: None,
            span: None,
        }
    }

    fn color(mut self, color: Hsla) -> Self {
        self.value_color = Some(color);
        self
    }

    fn extra(mut self, text: impl Into<String>, color: Hsla) -> Self {
        self.extra = Some((text.into(), color));
        self
    }

    fn change(self, delta: Option<i64>, p: &Palette) -> Self {
        match delta {
            Some(d) => self.extra(delta_bytes(d), p.change(d)),
            None => self,
        }
    }

    fn meter(mut self, fraction: f32) -> Self {
        self.meter = Some(fraction.clamp(0.0, 1.0));
        self
    }

    fn span(mut self, span: SpanRef) -> Self {
        self.span = Some(span);
        self
    }
}

enum Part {
    /// The big headline number and the line under it.
    /// The mark carries the colour; the words after it are quiet.
    Headline(String, Option<(&'static str, String, Hsla)>),
    Line(Line),
    Note(String),
    /// Code-like text that may wrap.
    Mono(String),
    /// The name a section is about.
    Name(String),
    Map(Arc<Vec<(Arc<str>, u64)>>),
}

struct Section {
    title: String,
    note: String,
    parts: Vec<Part>,
}

impl Section {
    fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            note: String::new(),
            parts: Vec::new(),
        }
    }

    fn note(mut self, note: impl Into<String>) -> Self {
        self.note = note.into();
        self
    }

    fn line(&mut self, line: Line) {
        self.parts.push(Part::Line(line));
    }

    fn text(&mut self, text: impl Into<String>) {
        self.parts.push(Part::Note(text.into()));
    }
}

impl SessionView {
    fn lane_of(&self, span: &SpanRef) -> String {
        let track = self.recording.tracks[span.track as usize];
        layout::lane_title(&self.recording, track.lane)
    }

    fn name_of(&self, span: &SpanRef) -> String {
        self.recording.string(span.name).to_owned()
    }

    fn pending(&self, running: bool, fraction: f32, error: Option<&String>) -> Option<Section> {
        if let Some(e) = error {
            let mut s = Section::new("Could not read this");
            s.text(e.clone());
            return Some(s);
        }
        running.then(|| {
            let mut s = Section::new("Working");
            s.text(if fraction > 0.0 {
                format!("Reading the recording… {:.0}%", fraction * 100.0)
            } else {
                "Reading the recording…".to_owned()
            });
            s
        })
    }

    fn frame_sections(&self, p: &Palette) -> Vec<Section> {
        let (a, b) = self.selected_frames;
        let key = (self.stream, a, b, self.budget);
        let mut out = Vec::new();
        out.extend(self.pending(
            self.stats.running() && !self.stats.is_current(&key),
            self.stats.fraction(),
            self.stats.error.as_ref(),
        ));
        let Some(((_, a, b, _), stats)) = self.stats.done.as_ref().map(|(k, v)| (*k, v)) else {
            return out;
        };
        let budget = self.budget_ms();
        let single = a == b;
        let mut head = Section::new(if single {
            format!("Frame {a}")
        } else {
            format!("Frames {a}–{b}")
        })
        .note(layout::stream_title(&self.recording, self.stream));
        let (mark, color) = match severity(stats.average_ns, budget) {
            Severity::Within => ("✓", p.good),
            Severity::Over => ("▲", p.warn),
            Severity::FarOver => ("×", p.bad),
        };
        let status = if single {
            match severity(stats.average_ns, budget) {
                Severity::Within => "within budget",
                Severity::Over => "over budget",
                Severity::FarOver => "over 2× budget",
            }
            .to_owned()
        } else {
            format!(
                "average · {} of {} over budget",
                stats.over_budget, stats.frames
            )
        };
        head.parts.push(Part::Headline(
            ms(stats.average_ns),
            Some((mark, status, color)),
        ));
        if single {
            let frame = self.recording.streams[self.stream].frames[a];
            if frame.gpu().is_some() {
                for (label, value) in time::frame_times(&frame) {
                    head.line(Line::new(label, value));
                }
            }
        }
        if !single {
            head.line(Line::new("Median", ms(stats.median_ns)));
            head.line(Line::new("95th percentile", ms(stats.p95_ns)));
            head.line(Line::new("Worst", ms(stats.worst_ns)));
        }
        let (t0, t1) = super::queries::frame_windows(&self.recording, self.stream, a, b)
            .map_or((0, 0), |w| w.bounds());
        let lost: u64 = self
            .recording
            .gaps
            .iter()
            .filter(|g| g.start_ns < t1 && g.end_ns > t0)
            .map(|g| g.lost)
            .sum();
        if lost > 0 {
            head.line(Line::new("Records lost here", lost.to_string()).color(p.bad));
        }
        out.push(head);

        let mut lanes = Section::new("Busy time by lane").note("half bar = budget");
        for l in stats
            .lanes
            .iter()
            .filter(|l| l.busy_ns + l.wait_ns > 0)
            .take(12)
        {
            let mut line = Line::new(layout::lane_title(&self.recording, l.lane), ms(l.busy_ns))
                .meter((l.busy_ns as f64 / (budget * 2.0e6)) as f32);
            if l.wait_ns > 300_000 {
                line = line.extra(format!("+ {} wait", ms(l.wait_ns)), p.muted);
            }
            lanes.line(line);
        }
        out.push(lanes);

        let mut memory = Section::new(format!("Memory at frame {b}")).note(if single {
            "vs previous"
        } else {
            "over range"
        });
        if stats.memory.is_empty() {
            memory.text("This recording holds no memory samples.");
        }
        let several = stats.memory.len() > 1;
        for m in &stats.memory {
            let who = if several {
                format!("{} · ", layout::process_name(&self.recording, m.process_id))
            } else {
                String::new()
            };
            if let Some(v) = m.video {
                memory.line(
                    Line::new(format!("{who}Video, allocated"), bytes(v)).change(m.video_delta, p),
                );
            }
            if let Some(v) = m.process {
                memory.line(
                    Line::new(format!("{who}Process, private"), bytes(v))
                        .change(m.process_delta, p),
                );
            }
        }
        out.push(memory);

        let mut longest = Section::new(if stats.longest_by_duration {
            "Longest calls"
        } else {
            "Longest self time"
        });
        if stats.longest_by_duration {
            longest.note = "long range: by duration".into();
        }
        for span in &stats.longest {
            longest.line(
                Line::new(
                    format!("{} · {}", self.name_of(span), self.lane_of(span)),
                    ms(if stats.longest_by_duration {
                        span.duration_ns
                    } else {
                        span.self_ns
                    }),
                )
                .span(*span),
            );
        }
        out.push(longest);
        out
    }

    fn span_sections(&self, p: &Palette) -> Vec<Section> {
        let Some(selected) = self.selected else {
            let mut s = Section::new("Span");
            s.text("Click a span in the timeline.");
            return vec![s];
        };
        let mut out = Vec::new();
        let current = self.span.is_current(&(selected.track, selected.scope_id));
        let Some(d) = self.span.value().filter(|_| current) else {
            out.extend(self.pending(true, self.span.fraction(), self.span.error.as_ref()));
            return out;
        };
        let span = d.span;
        let track = self.recording.tracks[span.track as usize];
        let lane = &self.recording.lanes[track.lane as usize];
        let lane_title = self.lane_of(&span);
        let name = self.name_of(&span);
        let on_gpu = layout::is_gpu_track(self.recording.string(lane.track_name));
        let frame = self
            .recording
            .streams
            .get(self.stream)
            .map(|s| {
                // Only the frame the span is part of has a start to count from.
                let inside = if on_gpu && s.has_gpu {
                    s.gpu_frame_at(span.start_ns)
                } else {
                    s.frame_at(span.start_ns)
                        .filter(|&i| span.start_ns <= s.frames[i].end_ns())
                };
                (
                    time::frame_position(s, span.start_ns, on_gpu),
                    inside.map(|i| s.frames[i].start_ns),
                )
            });
        let domain = if layout::is_gpu_track(self.recording.string(lane.track_name))
            || lane.thread_id == 0
        {
            layout::Domain::Gpu
        } else {
            layout::Domain::Cpu
        };
        let metadata = d.metadata.as_deref().unwrap_or("");
        let source = if domain == layout::Domain::Gpu {
            if metadata.contains("placement=calibrated") {
                "GPU timestamps, calibrated"
            } else if metadata.contains("placement=") {
                "GPU duration only: position unknown"
            } else {
                "GPU scope"
            }
        } else {
            "CPU scope"
        };
        let mut head = Section::new("Span");
        head.parts.push(Part::Name(name.clone()));
        head.line(Line::new("Lane", lane_title));
        let meaning = interpret::meaning(&self.recording, span.name, domain);
        head.line(Line::new(
            "Kind",
            match meaning.inferred {
                true => format!("{} (from the name)", meaning.kind.label()),
                false => meaning.kind.label().to_owned(),
            },
        ));
        head.line(Line::new(
            "Frame",
            frame
                .as_ref()
                .map_or("—".to_owned(), |f| f.0.clone()),
        ));
        if let Some(start) = frame.and_then(|f| f.1) {
            head.line(Line::new(
                "Starts",
                format!("+{}", ms(span.start_ns.saturating_sub(start))),
            ));
        }
        head.line(Line::new("Duration", ms(span.duration_ns)));
        head.line(Line::new("Self", ms(span.self_ns)));
        head.line(Line::new("Source", source));
        out.push(head);
        // Everything else the recording keeps about this one call.
        let mut more = Section::new("Recorded with it");
        more.line(Line::new(
            "Process",
            layout::process_name(&self.recording, lane.process_id),
        ));
        more.line(Line::new("Scope id", span.scope_id.to_string()));
        if d.parent_scope_id != 0 {
            more.line(Line::new("Parent id", d.parent_scope_id.to_string()));
        }
        if lane.thread_id != 0 {
            more.line(Line::new("Thread id", lane.thread_id.to_string()));
        }
        if let Some(location) = &d.location {
            more.parts.push(Part::Mono(location.clone()));
        }
        for part in metadata.split(';').filter(|s| !s.is_empty()) {
            more.parts.push(Part::Mono(part.to_owned()));
        }
        let more = more;
        if !d.stack.is_empty() {
            let mut stack = Section::new("Called from");
            for s in &d.stack {
                stack.line(Line::new(self.name_of(s), ms(s.duration_ns)).span(*s));
            }
            out.push(stack);
        }
        if !d.children.is_empty() {
            let mut calls = Section::new("Calls").note("direct");
            for s in d.children.iter().take(20) {
                calls.line(Line::new(self.name_of(s), ms(s.duration_ns)).span(*s));
            }
            if d.children.len() > 20 {
                calls.text(format!(
                    "and {} more (see Call tree)",
                    d.children.len() - 20
                ));
            }
            out.push(calls);
        }
        if !d.edges.is_empty() {
            let mut sync = Section::new("Sync");
            for e in d.edges.iter().take(12) {
                let inferred = if e.source == LinkSource::Inferred {
                    " (inferred)"
                } else {
                    ""
                };
                let (text, other) = if e.to.scope_id == span.scope_id {
                    (format!("waited on {}", self.name_of(&e.from)), e.from)
                } else {
                    (format!("unblocks {}", self.name_of(&e.to)), e.to)
                };
                sync.line(Line::new(text, format!("{}{inferred}", e.label)).span(other));
            }
            out.push(sync);
        }
        let mut history =
            Section::new("This scope, whole recording").note("medians are approximate");
        history.line(Line::new("Calls", super::tables::count(d.history.calls)));
        history.line(Line::new(
            "Median",
            format!("≈ {}", ms(d.history.median_ns)),
        ));
        history.line(Line::new(
            "95th percentile",
            format!("≈ {}", ms(d.history.p95_ns)),
        ));
        history.line(Line::new("Worst", format!("≈ {}", ms(d.history.worst_ns))));
        if d.history.median_ns > 0 && span.duration_ns > d.history.p95_ns {
            history.line(
                Line::new(
                    "This call",
                    format!(
                        "{:.1}× the median",
                        span.duration_ns as f64 / d.history.median_ns as f64
                    ),
                )
                .color(p.warn),
            );
        }
        out.push(history);
        out.push(more);
        out
    }

    fn memory_sections(&self, p: &Palette) -> Vec<Section> {
        let (a, b) = self.selected_frames;
        let key = (self.stream, a, b);
        let mut out = Vec::new();
        if self.recording.memory.is_empty() && !self.recording.has_allocations() {
            let mut s = Section::new("Memory");
            s.text("This recording holds no memory data. New recordings sample process memory each frame; tick “Capture video memory” on the start screen for video memory.");
            out.push(s);
            return out;
        }
        out.extend(self.pending(
            self.memory.running() && !self.memory.is_current(&key),
            0.0,
            self.memory.error.as_ref(),
        ));
        let totals = super::queries::memory_at(&self.recording, self.stream, a, b);
        let several = totals.len() > 1;
        let base = if a == b { b.saturating_sub(1) } else { a };
        for m in &totals {
            let title = match several {
                true => format!(
                    "{} · video memory, frame {b}",
                    layout::process_name(&self.recording, m.process_id)
                ),
                false => format!("Video memory, frame {b}"),
            };
            let mut s = Section::new(if m.video.is_some() {
                title
            } else {
                format!("Memory, frame {b}")
            });
            if let Some(v) = m.video {
                s.parts.push(Part::Headline(bytes(v), None));
            }
            if let Some(r) = m.reserved {
                s.line(Line::new("Reserved by the driver", bytes(r)));
            }
            if let Some(d) = m.video_delta {
                s.line(
                    Line::new(format!("Allocated, vs frame {base}"), delta_bytes(d))
                        .color(p.change(d)),
                );
            }
            if let Some(v) = m.process {
                s.line(Line::new("Process memory (private)", bytes(v)).change(m.process_delta, p));
            }
            out.push(s);
        }
        let Some(d) = self.memory.value() else {
            return out;
        };
        if d.owners.is_empty() {
            let mut s = Section::new("By owner");
            s.text("No per-owner video memory in this recording.");
            out.push(s);
            return out;
        }
        let max = d.owners.first().map_or(1, |o| o.bytes.max(1));
        let mut owners = Section::new("By owner").note(format!("change vs frame {}", d.base_frame));
        for o in d.owners.iter().take(30) {
            owners.line(
                Line::new(o.owner.to_string(), bytes(o.bytes))
                    .change(Some(o.delta), p)
                    .meter(o.bytes as f32 / max as f32),
            );
        }
        if !d.from_allocations {
            owners.text("From sampled owner totals; this recording has no single allocations.");
        }
        out.push(owners);
        let mut map = Section::new("Map").note("area = size");
        map.parts.push(Part::Map(Arc::new(
            d.owners
                .iter()
                .filter(|o| o.bytes > 0)
                .map(|o| (o.owner.clone(), o.bytes))
                .collect(),
        )));
        out.push(map);
        if !d.largest.is_empty() {
            let mut largest =
                Section::new("Largest allocations").note(format!("at frame {}", d.frame));
            for (owner, label, size) in d.largest.iter().take(15) {
                largest.line(Line::new(format!("{label} · {owner}"), bytes(*size)));
            }
            out.push(largest);
        }
        out
    }

    pub(super) fn side_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::new(cx.theme());
        let sections = match self.side_tab {
            SideTab::Frame => self.frame_sections(&palette),
            SideTab::Span => self.span_sections(&palette),
            SideTab::Memory => self.memory_sections(&palette),
        };
        let (muted, border, foreground, secondary, hover) = (
            palette.muted,
            palette.border,
            palette.foreground,
            palette.secondary,
            palette.active,
        );
        let meter_color = palette.meter;

        let tabs = h_flex()
            .w_full()
            .h(px(style::TABS_HEIGHT))
            .flex_shrink_0()
            .bg(secondary)
            .children(
                [
                    (SideTab::Frame, "Frame"),
                    (SideTab::Span, "Span"),
                    (SideTab::Memory, "Memory"),
                ]
                .into_iter()
                .map(|(tab, title)| {
                    style::tab(title, self.side_tab == tab, &palette).on_click(cx.listener(
                        move |v, _, _, cx| {
                            v.side_tab = tab;
                            v.refresh_queries(cx);
                            cx.notify();
                        },
                    ))
                }),
            );

        let mut line_id = 0usize;
        let body = sections.into_iter().map(|section| {
            let mut rows: Vec<AnyElement> = Vec::new();
            for part in section.parts {
                match part {
                    Part::Headline(big, sub) => {
                        rows.push(
                            div()
                                .text_size(px(19.0))
                                .line_height(px(26.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(foreground)
                                .child(big)
                                .into_any_element(),
                        );
                        if let Some((mark, text, color)) = sub {
                            rows.push(
                                h_flex()
                                    .gap_1()
                                    .text_size(px(style::TEXT))
                                    .line_height(px(16.0))
                                    .child(div().text_color(color).child(mark))
                                    .child(div().text_color(muted).child(text))
                                    .into_any_element(),
                            );
                        }
                    }
                    Part::Name(text) => rows.push(
                        div()
                            .mb_1()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(foreground)
                            .child(text)
                            .into_any_element(),
                    ),
                    Part::Note(text) => rows.push(
                        div()
                            .text_size(px(style::TEXT))
                            .text_color(muted)
                            .child(text)
                            .into_any_element(),
                    ),
                    Part::Mono(text) => rows.push(
                        div()
                            .text_size(px(style::TEXT))
                            .font_family("monospace")
                            .text_color(foreground)
                            .child(text)
                            .into_any_element(),
                    ),
                    Part::Map(items) => rows.push(
                        div()
                            .w_full()
                            .h(px(140.0))
                            .child(treemap(items, palette))
                            .into_any_element(),
                    ),
                    Part::Line(line) => {
                        line_id += 1;
                        let value_color = line.value_color.unwrap_or(foreground);
                        let row = h_flex()
                            .w_full()
                            .min_h(px(21.0))
                            .justify_between()
                            .items_center()
                            .gap_2()
                            .text_size(px(style::TEXT))
                            .line_height(px(16.0))
                            .child(
                                div()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_color(muted)
                                    .child(line.name),
                            )
                            .child(
                                h_flex()
                                    .flex_shrink_0()
                                    .gap_1p5()
                                    .whitespace_nowrap()
                                    .child(div().text_color(value_color).child(line.value))
                                    .when_some(line.extra, |h, (text, color)| {
                                        h.child(div().text_color(color).child(text))
                                    }),
                            );
                        rows.push(match line.span {
                            Some(span) => row
                                .id(("profiler-line", line_id))
                                .rounded(px(4.0))
                                .cursor_pointer()
                                .hover(move |s| s.bg(hover))
                                .on_click(cx.listener(move |v, _, _, cx| v.select_span(span, cx)))
                                .into_any_element(),
                            None => row.into_any_element(),
                        });
                        if let Some(fraction) = line.meter {
                            rows.push(
                                div()
                                    .w_full()
                                    .h(px(4.0))
                                    .mb(px(5.0))
                                    .rounded(px(3.0))
                                    .bg(secondary)
                                    .child(
                                        div()
                                            .h_full()
                                            .w(relative(fraction))
                                            .rounded(px(3.0))
                                            .bg(meter_color),
                                    )
                                    .into_any_element(),
                            );
                        }
                    }
                }
            }
            v_flex()
                .w_full()
                .px_3()
                .pt_2()
                .pb_2p5()
                .border_b_1()
                .border_color(border)
                .child(
                    h_flex()
                        .w_full()
                        .justify_between()
                        .gap_2()
                        .mb_1p5()
                        .line_height(px(15.0))
                        .child(
                            div()
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(muted)
                                .child(section.title.to_uppercase()),
                        )
                        .when(!section.note.is_empty(), |h| {
                            h.child(
                                div()
                                    .text_size(px(11.0))
                                    .text_color(muted)
                                    .child(section.note),
                            )
                        }),
                )
                .children(rows)
        });
        let body: Vec<_> = body.collect();

        v_flex().size_full().min_h_0().child(tabs).child(
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .child(
                    v_flex()
                        .id("profiler-side-body")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&self.side_scroll)
                        .children(body),
                )
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .child(Scrollbar::vertical(&self.side_scrollbar, &self.side_scroll)),
                ),
        )
    }
}

/// Split `items` (largest first) into rectangles whose areas follow their
/// sizes.
fn split_map(
    items: &[(Arc<str>, u64)],
    area: (f32, f32, f32, f32),
    out: &mut Vec<(usize, (f32, f32, f32, f32))>,
    base: usize,
) {
    let (x, y, w, h) = area;
    if items.len() <= 1 {
        if !items.is_empty() {
            out.push((base, area));
        }
        return;
    }
    let total: u64 = items.iter().map(|i| i.1).sum();
    let mut sum = 0;
    let mut k = 0;
    while k < items.len() - 1 && sum + items[k].1 / 2 < total / 2 {
        sum += items[k].1;
        k += 1;
    }
    if k == 0 {
        k = 1;
        sum = items[0].1;
    }
    let ratio = (sum as f64 / total.max(1) as f64) as f32;
    if w > h {
        split_map(&items[..k], (x, y, w * ratio, h), out, base);
        split_map(
            &items[k..],
            (x + w * ratio, y, w * (1.0 - ratio), h),
            out,
            base + k,
        );
    } else {
        split_map(&items[..k], (x, y, w, h * ratio), out, base);
        split_map(
            &items[k..],
            (x, y + h * ratio, w, h * (1.0 - ratio)),
            out,
            base + k,
        );
    }
}

fn treemap(items: Arc<Vec<(Arc<str>, u64)>>, palette: Palette) -> impl IntoElement {
    canvas(
        move |_, _, _| {},
        move |bounds, _, window, cx| {
            let mut boxes = Vec::new();
            split_map(
                &items,
                (
                    bounds.origin.x.as_f32(),
                    bounds.origin.y.as_f32(),
                    bounds.size.width.as_f32(),
                    bounds.size.height.as_f32(),
                ),
                &mut boxes,
                0,
            );
            for (i, (x, y, w, h)) in boxes {
                style::fill_rect(window, x + 1.0, y + 1.0, w - 2.0, h - 2.0, palette.map_tile);
                if w > 50.0 && h > 27.0 {
                    let clip = style::rect(x + 2.0, y, w - 4.0, h);
                    window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
                        style::text(
                            window,
                            cx,
                            &items[i].0,
                            x + 5.0,
                            y + 2.0,
                            palette.foreground,
                            false,
                        );
                        style::text(
                            window,
                            cx,
                            &time::bytes(items[i].1),
                            x + 5.0,
                            y + 14.0,
                            palette.subtle,
                            false,
                        );
                    });
                }
            }
        },
    )
    .size_full()
}
