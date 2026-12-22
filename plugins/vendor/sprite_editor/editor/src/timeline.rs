//! The timeline (cel grid, frame and tag controls), playback and the
//! animation preview. The grid and the preview are drawn by the editor's own
//! renderer (`crate::gpu`): a timeline of hundreds of cels is one draw, not
//! hundreds of elements. Their geometry and hit testing are
//! `sprite_format::timeline`, so what is drawn is what is clicked.

use crate::{
    gpu::{surface_element, DrawList, GpuView, Rect},
    panel::SpriteEditor,
    widgets::{chip, color, icon_button, Cx},
};
use gpui::{prelude::*, *};
use rust_i18n::t;
use sprite_format::{
    composite::flatten_with,
    document::Document,
    playback,
    timeline::{self as geometry, Hit, Layout},
};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;
use ui::{h_flex, input::TextInput, v_flex, ActiveTheme as _, IconName};

/// Playback state: which frame shows is computed from the time since it started.
#[derive(Default)]
pub struct Playback {
    pub playing: bool,
    started: Option<Instant>,
    /// Where in the animation (in ms) the current frame starts.
    base_ms: f64,
}

impl Playback {
    pub fn stop(&mut self) {
        self.playing = false;
        self.started = None;
    }

    /// Starts from `frame` (the tag, if one is selected, is read on each advance).
    pub fn start(&mut self, _frame: usize) {
        self.playing = true;
        self.started = Some(Instant::now());
        self.base_ms = -1.0;
    }

    /// Sets the document's frame for now; false when the animation finished.
    pub fn advance(&mut self, doc: &mut Document, tag: Option<usize>) -> bool {
        let tag = tag.and_then(|i| doc.sprite.tags.get(i)).cloned();
        if self.base_ms < 0.0 {
            // Begin where the current frame is in the sequence.
            let seq: Vec<usize> = match &tag {
                Some(t) => playback::sequence(t.from, t.to, t.direction),
                None => (0..doc.sprite.frames.len()).collect(),
            };
            let pos = seq.iter().position(|f| *f == doc.frame).unwrap_or(0);
            self.base_ms = seq[..pos]
                .iter()
                .map(|f| doc.sprite.frames[*f].duration_ms as f64)
                .sum();
        }
        let t = self.base_ms
            + self
                .started
                .map_or(0.0, |s| s.elapsed().as_secs_f64() * 1000.0);
        let at = playback::frame_at(&doc.sprite, tag.as_ref(), t);
        doc.frame = at.frame;
        if at.finished {
            self.stop();
            return false;
        }
        true
    }
}

/// A pointer gesture in the timeline.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Drag {
    /// Moving the playhead along the frames.
    Scrub,
    /// Dragging the content with the middle button, from this point and scroll.
    Pan { from: [f32; 2], scroll: [f32; 2] },
}

/// The timeline's own state: its scroll, zoom, hover and where its surface is.
pub struct TimelineUi {
    pub cell_w: f32,
    pub scroll: [f32; 2],
    pub hover: Hit,
    pub drag: Option<Drag>,
    /// Where the surface is in the window and how big, learned while painting.
    pub origin: Rc<Cell<[f32; 2]>>,
    pub size: Rc<Cell<[f32; 2]>>,
    /// Which cels hold pixels, by layer then frame, for a document revision
    /// (scanning the pixels is not done on every paint).
    has: Rc<RefCell<(u64, Vec<Vec<bool>>)>>,
}

impl Default for TimelineUi {
    fn default() -> Self {
        Self {
            cell_w: geometry::DEFAULT_CELL,
            scroll: [0.0, 0.0],
            hover: Hit::None,
            drag: None,
            origin: Rc::new(Cell::new([0.0, 0.0])),
            size: Rc::new(Cell::new([0.0, 0.0])),
            has: Rc::new(RefCell::new((u64::MAX, Vec::new()))),
        }
    }
}

/// The theme's colours the timeline draws with.
struct Colors {
    background: Hsla,
    header: Hsla,
    border: Hsla,
    text: Hsla,
    dim: Hsla,
    accent: Hsla,
}

/// Everything the timeline surface draws.
struct TimelineScene<'a> {
    doc: &'a Document,
    layout: Layout,
    hover: Hit,
    sel_tag: Option<usize>,
    has: Vec<Vec<bool>>,
    colors: Colors,
}

fn has_content(doc: &Document, cache: &RefCell<(u64, Vec<Vec<bool>>)>) -> Vec<Vec<bool>> {
    let mut c = cache.borrow_mut();
    if c.0 != doc.revision() {
        c.1 = doc
            .sprite
            .layers
            .iter()
            .map(|l| {
                (0..doc.sprite.frames.len())
                    .map(|f| {
                        l.cels
                            .get(f)
                            .is_some_and(|c| c.as_ref().is_some_and(|c| !c.is_empty()))
                    })
                    .collect()
            })
            .collect();
        c.0 = doc.revision();
    }
    c.1.clone()
}

impl TimelineScene<'_> {
    fn paint(&self, list: &mut DrawList, size: (f32, f32)) {
        let c = &self.colors;
        let l = &self.layout;
        let s = &self.doc.sprite;
        let all = Rect::new(0.0, 0.0, size.0, size.1);
        let header = l.header();
        let cells = Rect::new(
            geometry::GUTTER,
            header,
            (size.0 - geometry::GUTTER).max(0.0),
            (size.1 - header).max(0.0),
        );
        let frames = l.visible_frames();
        let rows = l.visible_rows();
        let (cur_layer, cur_frame) = (self.doc.layer, self.doc.frame);

        list.fill(all, c.background);

        // Cels and the playhead's column.
        list.clip(cells, |list| {
            for row in rows.clone() {
                let layer_i = l.layer_of(row);
                let layer = &s.layers[layer_i];
                let y = l.row_y(row);
                if row % 2 == 1 {
                    list.fill(
                        Rect::new(cells.x, y, cells.w, geometry::ROW_H),
                        c.text.opacity(0.03),
                    );
                }
                let dim = if layer.visible { 1.0 } else { 0.35 };
                for f in frames.clone() {
                    let x = l.frame_x(f);
                    let cel = Rect::new(x + 1.0, y + 1.0, l.cell_w - 2.0, geometry::ROW_H - 2.0);
                    let active = layer_i == cur_layer && f == cur_frame;
                    let has = self
                        .has
                        .get(layer_i)
                        .and_then(|r| r.get(f))
                        .copied()
                        .unwrap_or(false);
                    let hovered = self.hover
                        == Hit::Cel {
                            layer: layer_i,
                            frame: f,
                        };
                    if f == cur_frame {
                        list.fill(
                            Rect::new(x, y, l.cell_w, geometry::ROW_H),
                            c.accent.opacity(0.10),
                        );
                    }
                    if has {
                        list.quad(cel, 2.0, c.text.opacity(0.55 * dim), 0.0, c.text, false);
                    } else {
                        list.quad(
                            cel,
                            2.0,
                            gpui::transparent_black(),
                            1.0 / list.scale(),
                            c.border.opacity(0.7),
                            false,
                        );
                    }
                    if hovered {
                        list.fill(cel, c.text.opacity(0.16));
                    }
                    if active {
                        let fill = c.accent.opacity(if has { 0.9 } else { 0.35 });
                        list.quad(cel, 2.0, fill, 1.5, c.accent, false);
                    }
                }
            }
            // The playhead.
            let px = l.frame_x(cur_frame) + l.cell_w / 2.0;
            list.segment((px, header), (px, size.1), 1.0, c.accent.opacity(0.55));
        });

        // The gutter: visibility, lock and name of each layer.
        let gutter = Rect::new(0.0, header, geometry::GUTTER, (size.1 - header).max(0.0));
        list.clip(gutter, |list| {
            list.fill(gutter, c.header);
            for row in rows.clone() {
                let layer_i = l.layer_of(row);
                let layer = &s.layers[layer_i];
                let y = l.row_y(row);
                let current = layer_i == cur_layer;
                if current {
                    list.fill(
                        Rect::new(0.0, y, geometry::GUTTER, geometry::ROW_H),
                        c.accent.opacity(0.18),
                    );
                }
                if self.hover == (Hit::Name { layer: layer_i }) {
                    list.fill(
                        Rect::new(0.0, y, geometry::GUTTER, geometry::ROW_H),
                        c.text.opacity(0.07),
                    );
                }
                let mid = y + geometry::ROW_H / 2.0;
                // Eye.
                let ex = (Layout::eye_x().start + Layout::eye_x().end) / 2.0;
                let eye = if layer.visible { c.text } else { c.dim };
                if self.hover == (Hit::Eye { layer: layer_i }) {
                    list.fill(
                        Rect::new(ex - 8.0, mid - 8.0, 16.0, 16.0),
                        c.text.opacity(0.12),
                    );
                }
                list.quad(
                    Rect::new(ex - 6.0, mid - 3.5, 12.0, 7.0),
                    3.5,
                    gpui::transparent_black(),
                    1.2,
                    eye,
                    false,
                );
                if layer.visible {
                    list.quad(
                        Rect::new(ex - 2.0, mid - 2.0, 4.0, 4.0),
                        2.0,
                        eye,
                        0.0,
                        eye,
                        false,
                    );
                } else {
                    list.segment((ex - 6.0, mid + 5.0), (ex + 6.0, mid - 5.0), 1.3, eye);
                }
                // Lock.
                let lx = (Layout::lock_x().start + Layout::lock_x().end) / 2.0;
                let lock = if layer.locked { c.accent } else { c.dim };
                if self.hover == (Hit::Lock { layer: layer_i }) {
                    list.fill(
                        Rect::new(lx - 8.0, mid - 8.0, 16.0, 16.0),
                        c.text.opacity(0.12),
                    );
                }
                list.quad(
                    Rect::new(lx - 5.0, mid - 1.0, 10.0, 7.0),
                    1.5,
                    lock,
                    0.0,
                    lock,
                    false,
                );
                let lift = if layer.locked { 0.0 } else { 2.5 };
                list.quad(
                    Rect::new(lx - 3.5, mid - 6.0 - lift, 7.0, 7.0),
                    3.0,
                    gpui::transparent_black(),
                    1.3,
                    lock,
                    false,
                );
                // Name.
                let name = Layout::name_x();
                list.clip(
                    Rect::new(name.start, y, name.end - name.start - 4.0, geometry::ROW_H),
                    |list| {
                        let ink = if current { c.accent } else { c.text };
                        let shown = if layer.reference {
                            t!("Sprite.Timeline.Reference", name = layer.name).to_string()
                        } else {
                            layer.name.clone()
                        };
                        list.text(
                            &shown,
                            name.start,
                            mid - crate::gpu::LINE_HEIGHT / 2.0,
                            ink,
                            current,
                        );
                    },
                );
                list.fill(
                    Rect::new(
                        0.0,
                        y + geometry::ROW_H - 1.0 / list.scale(),
                        geometry::GUTTER,
                        1.0 / list.scale(),
                    ),
                    c.border.opacity(0.5),
                );
            }
        });

        // The header: tags above the frame numbers.
        let head = Rect::new(0.0, 0.0, size.0, header);
        list.fill(head, c.header);
        let strip = Rect::new(geometry::GUTTER, 0.0, cells.w, header);
        list.clip(strip, |list| {
            for (i, t) in s.tags.iter().enumerate() {
                let x0 = l.frame_x(t.from);
                let x1 = l.frame_x(t.to + 1);
                let bar = Rect::new(
                    x0 + 1.0,
                    1.0,
                    (x1 - x0 - 2.0).max(2.0),
                    geometry::TAG_H - 2.0,
                );
                let tint = color([t.color[0], t.color[1], t.color[2], 255]);
                let selected = self.sel_tag == Some(i);
                list.quad(
                    bar,
                    3.0,
                    tint.opacity(0.85),
                    if selected { 1.5 } else { 0.0 },
                    c.text,
                    false,
                );
                list.clip(bar, |list| {
                    list.text(&t.name, bar.x + 4.0, 0.0, hsla_black(), true);
                });
            }
            let wide = l.cell_w >= 34.0;
            let every = if l.cell_w >= 16.0 {
                1
            } else if l.cell_w >= 9.0 {
                2
            } else {
                5
            };
            for f in frames.clone() {
                let x = l.frame_x(f);
                let cell = Rect::new(x, geometry::TAG_H, l.cell_w, geometry::RULER_H);
                if f == cur_frame {
                    list.fill(cell, c.accent.opacity(0.28));
                } else if self.hover == (Hit::Ruler { frame: f }) {
                    list.fill(cell, c.text.opacity(0.08));
                }
                list.fill(
                    Rect::new(
                        x,
                        geometry::TAG_H + 2.0,
                        1.0 / list.scale(),
                        geometry::RULER_H - 4.0,
                    ),
                    c.border.opacity(0.6),
                );
                if f % every == 0 || f == cur_frame {
                    let label = (f + 1).to_string();
                    let ink = if f == cur_frame { c.accent } else { c.dim };
                    list.text_centered(
                        &label,
                        Rect::new(x, geometry::TAG_H, l.cell_w, 15.0),
                        ink,
                        f == cur_frame,
                    );
                    if wide {
                        let ms = s.frames[f].duration_ms.to_string();
                        list.text_centered(
                            &ms,
                            Rect::new(x, geometry::TAG_H + 14.0, l.cell_w, 15.0),
                            c.dim.opacity(0.7),
                            false,
                        );
                    }
                }
            }
            let px = l.frame_x(cur_frame) + l.cell_w / 2.0;
            list.triangle(
                (px - 4.0, header - 6.0),
                (px + 4.0, header - 6.0),
                (px, header - 1.0),
                c.accent,
            );
        });
        let px = 1.0 / list.scale();
        list.fill(Rect::new(0.0, header - px, size.0, px), c.border);
        list.fill(Rect::new(geometry::GUTTER - px, 0.0, px, size.1), c.border);
        list.text(
            &t!("Sprite.Panel.Layers").to_string(),
            8.0,
            geometry::TAG_H + 8.0,
            c.dim,
            true,
        );

        // Scroll bars, only where the content is bigger than the view.
        let (content, view) = (l.content(), l.viewport());
        if content[0] > view[0] && view[0] > 0.0 {
            let len = (view[0] * view[0] / content[0]).max(16.0);
            let at = l.scroll[0] / (content[0] - view[0]) * (view[0] - len);
            list.quad(
                Rect::new(geometry::GUTTER + at, size.1 - 5.0, len, 3.0),
                1.5,
                c.text.opacity(0.3),
                0.0,
                c.text,
                false,
            );
        }
        if content[1] > view[1] && view[1] > 0.0 {
            let len = (view[1] * view[1] / content[1]).max(16.0);
            let at = l.scroll[1] / (content[1] - view[1]) * (view[1] - len);
            list.quad(
                Rect::new(size.0 - 5.0, header + at, 3.0, len),
                1.5,
                c.text.opacity(0.3),
                0.0,
                c.text,
                false,
            );
        }
    }
}

fn hsla_black() -> Hsla {
    gpui::black().opacity(0.85)
}

impl SpriteEditor {
    /// The timeline's geometry for the surface's current size.
    pub(crate) fn tl_layout(&self) -> Layout {
        let size = self.tl.size.get();
        Layout::new(
            self.doc.sprite.frames.len(),
            self.doc.sprite.layers.len(),
            self.tl.cell_w,
            self.tl.scroll,
            size,
        )
    }

    fn tl_point(&self, p: Point<Pixels>) -> (f32, f32) {
        let o = self.tl.origin.get();
        (f32::from(p.x) - o[0], f32::from(p.y) - o[1])
    }

    fn tl_tags(&self) -> Vec<(usize, usize)> {
        self.doc
            .sprite
            .tags
            .iter()
            .map(|t| (t.from, t.to))
            .collect()
    }

    /// Keeps the playhead in view while it moves.
    pub(crate) fn tl_reveal(&mut self) {
        let mut l = self.tl_layout();
        l.reveal_frame(self.doc.frame);
        self.tl.scroll = l.scroll;
    }

    fn select_frame(&mut self, f: usize, window: &mut Window, cx: &mut Cx) {
        self.playback.stop();
        if self.doc.frame != f {
            self.act_w(window, cx, |d| {
                d.frame = f;
                d.touch();
            });
        }
    }

    pub(crate) fn tl_down(&mut self, ev: &MouseDownEvent, window: &mut Window, cx: &mut Cx) {
        window.focus(&self.focus, cx);
        let (x, y) = self.tl_point(ev.position);
        if ev.button == MouseButton::Middle {
            self.tl.drag = Some(Drag::Pan {
                from: [x, y],
                scroll: self.tl.scroll,
            });
            return;
        }
        if ev.button != MouseButton::Left {
            return;
        }
        let layout = self.tl_layout();
        match layout.hit(x, y, &self.tl_tags()) {
            Hit::Ruler { frame } => {
                self.select_frame(frame, window, cx);
                self.tl.drag = Some(Drag::Scrub);
            }
            Hit::Cel { layer, frame } => {
                self.playback.stop();
                self.act_w(window, cx, |d| {
                    d.layer = layer;
                    d.frame = frame;
                    d.touch();
                });
                self.tl.drag = Some(Drag::Scrub);
            }
            Hit::Eye { layer } => self.act_w(window, cx, |d| {
                d.structural("Toggle visibility", |s| {
                    s.layers[layer].visible = !s.layers[layer].visible;
                    Ok(())
                });
            }),
            Hit::Lock { layer } => self.act_w(window, cx, |d| {
                d.structural("Toggle lock", |s| {
                    s.layers[layer].locked = !s.layers[layer].locked;
                    Ok(())
                });
            }),
            Hit::Name { layer } => self.act_w(window, cx, |d| {
                d.layer = layer;
                d.touch();
            }),
            Hit::Tag { index, frame } => {
                self.sel_tag = if self.sel_tag == Some(index) {
                    None
                } else {
                    Some(index)
                };
                self.select_frame(frame, window, cx);
            }
            Hit::None => {}
        }
        cx.notify();
    }

    pub(crate) fn tl_move(&mut self, ev: &MouseMoveEvent, window: &mut Window, cx: &mut Cx) {
        let (x, y) = self.tl_point(ev.position);
        match self.tl.drag {
            Some(Drag::Pan { from, scroll }) => {
                self.tl.scroll = [scroll[0] - (x - from[0]), scroll[1] - (y - from[1])];
                let l = self.tl_layout();
                self.tl.scroll = l.scroll;
                cx.notify();
                return;
            }
            Some(Drag::Scrub) if ev.pressed_button == Some(MouseButton::Left) => {
                let f = self.tl_layout().frame_at_x(x);
                self.select_frame(f, window, cx);
                return;
            }
            _ => {}
        }
        let hit = self.tl_layout().hit(x, y, &self.tl_tags());
        if hit != self.tl.hover {
            self.tl.hover = hit;
            cx.notify();
        }
    }

    pub(crate) fn tl_up(&mut self, cx: &mut Cx) {
        if self.tl.drag.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn tl_leave(&mut self, cx: &mut Cx) {
        if self.tl.hover != Hit::None {
            self.tl.hover = Hit::None;
            cx.notify();
        }
    }

    pub(crate) fn tl_wheel(&mut self, ev: &ScrollWheelEvent, cx: &mut Cx) {
        let (x, _) = self.tl_point(ev.position);
        let (dx, dy): (f32, f32) = match ev.delta {
            ScrollDelta::Pixels(p) => (p.x.into(), p.y.into()),
            ScrollDelta::Lines(l) => (l.x * 32.0, l.y * 32.0),
        };
        let mut layout = self.tl_layout();
        if ev.modifiers.control || ev.modifiers.platform {
            layout.zoom(if dy > 0.0 { 1.15 } else { 1.0 / 1.15 }, x);
            self.tl.cell_w = layout.cell_w;
        } else if ev.modifiers.shift || dx.abs() > dy.abs() {
            layout.scroll[0] -= if dx != 0.0 { dx } else { dy };
        } else {
            layout.scroll[1] -= dy;
        }
        layout.clamp_scroll();
        self.tl.scroll = layout.scroll;
        cx.notify();
    }

    pub fn render_timeline(&mut self, window: &mut Window, cx: &mut Cx) -> impl IntoElement {
        let theme = cx.theme().clone();
        let s = &self.doc.sprite;
        let (n_frames, n_layers) = (s.frames.len(), s.layers.len());
        let cur_frame = self.doc.frame;
        let playing = self.playback.playing;
        let onion = self.opts.onion;

        let controls = h_flex()
            .w_full()
            .flex_wrap()
            .px_2()
            .py_1()
            .gap_1()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .child(icon_button(
                "tl-first",
                IconName::SkipPrev,
                &t!("Sprite.Timeline.First").to_string(),
                false,
                cx,
                |this, w, cx| {
                    let d = -(this.doc.frame as isize);
                    this.step_frame(d, w, cx);
                },
            ))
            .child(icon_button(
                "tl-prev",
                IconName::FastArrowLeft,
                &t!("Sprite.Timeline.Previous").to_string(),
                false,
                cx,
                |this, w, cx| this.step_frame(-1, w, cx),
            ))
            .child(icon_button(
                "tl-play",
                if playing {
                    IconName::Pause
                } else {
                    IconName::Play
                },
                &t!("Sprite.Timeline.PlayPause").to_string(),
                playing,
                cx,
                |this, _, cx| this.toggle_play(cx),
            ))
            .child(icon_button(
                "tl-next",
                IconName::FastArrowRight,
                &t!("Sprite.Timeline.Next").to_string(),
                false,
                cx,
                |this, w, cx| this.step_frame(1, w, cx),
            ))
            .child(icon_button(
                "tl-last",
                IconName::SkipNext,
                &t!("Sprite.Timeline.Last").to_string(),
                false,
                cx,
                |this, w, cx| {
                    let d = this.doc.sprite.frames.len() as isize - 1 - this.doc.frame as isize;
                    this.step_frame(d, w, cx);
                },
            ))
            .child(
                div()
                    .px_2()
                    .text_xs()
                    .text_color(theme.foreground.opacity(0.8))
                    .child(
                        t!(
                            "Sprite.Timeline.Position",
                            current = cur_frame + 1,
                            total = n_frames
                        )
                        .to_string(),
                    ),
            )
            .child(chip(
                "tl-newf",
                t!("Sprite.Timeline.AddFrame").to_string(),
                false,
                cx,
                |this, w, cx| this.new_frame(w, cx),
            ))
            .child(chip(
                "tl-dupf",
                t!("Sprite.Button.Duplicate").to_string(),
                false,
                cx,
                |this, w, cx| this.duplicate_frame(w, cx),
            ))
            .child(chip(
                "tl-delf",
                t!("Sprite.History.Delete").to_string(),
                false,
                cx,
                |this, w, cx| this.delete_frame(w, cx),
            ))
            .child(
                div()
                    .w(px(70.0))
                    .child(TextInput::new(&self.inputs.frame_ms)),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(theme.foreground.opacity(0.6))
                    .child("ms"),
            )
            .child(div().w(px(1.0)).h(px(18.0)).bg(theme.border))
            .child(chip(
                "tl-onion",
                t!("Sprite.View.OnionSkin").to_string(),
                onion.enabled,
                cx,
                |this, _, cx| {
                    this.opts.onion.enabled = !this.opts.onion.enabled;
                    cx.notify();
                },
            ))
            .child(chip(
                "tl-onion-b",
                t!("Sprite.Timeline.OnionBefore", count = onion.before).to_string(),
                false,
                cx,
                |this, _, cx| {
                    this.opts.onion.before = (this.opts.onion.before + 1) % 4;
                    cx.notify();
                },
            ))
            .child(chip(
                "tl-onion-a",
                t!("Sprite.Timeline.OnionAfter", count = onion.after).to_string(),
                false,
                cx,
                |this, _, cx| {
                    this.opts.onion.after = (this.opts.onion.after + 1) % 4;
                    cx.notify();
                },
            ))
            .child(div().w(px(1.0)).h(px(18.0)).bg(theme.border))
            .child(
                div()
                    .text_xs()
                    .text_color(theme.foreground.opacity(0.7))
                    .child(match self.sel_tag.and_then(|i| s.tags.get(i)) {
                        Some(t) => t!("Sprite.Timeline.PlaysTag", name = t.name).to_string(),
                        None => t!("Sprite.Timeline.PlaysAll").to_string(),
                    }),
            );

        // The grid: one surface, drawn by the editor's renderer.
        let entity = cx.entity();
        let (origin, size_cell) = (self.tl.origin.clone(), self.tl.size.clone());
        let id = cx.entity_id();
        let has = self.tl.has.clone();
        let grid = surface_element(
            "sprite-timeline",
            &self.gpu.timeline.clone(),
            window,
            move |g: &mut GpuView, bounds: Bounds<Pixels>, window, cx| {
                let o = [f32::from(bounds.origin.x), f32::from(bounds.origin.y)];
                let sz = [f32::from(bounds.size.width), f32::from(bounds.size.height)];
                origin.set(o);
                if size_cell.get() != sz {
                    size_cell.set(sz);
                    cx.notify(id);
                }
                let ed = entity.read(cx);
                let theme = ui::ActiveTheme::theme(cx);
                let colors = Colors {
                    background: theme.sidebar,
                    header: theme.sidebar.blend(theme.foreground.opacity(0.05)),
                    border: theme.border,
                    text: theme.foreground,
                    dim: theme.foreground.opacity(0.6),
                    accent: theme.accent,
                };
                let background = colors.background;
                let scene = TimelineScene {
                    doc: &ed.doc,
                    layout: ed.tl_layout(),
                    hover: ed.tl.hover,
                    sel_tag: ed.sel_tag,
                    has: has_content(&ed.doc, &has),
                    colors,
                };
                g.draw(window, background, |list, _, _| {
                    scene.paint(list, (sz[0], sz[1]))
                })
            },
        )
        .flex_1()
        .min_h_0()
        .w_full()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|t, e, w, cx| t.tl_down(e, w, cx)),
        )
        .on_mouse_down(
            MouseButton::Middle,
            cx.listener(|t, e, w, cx| t.tl_down(e, w, cx)),
        )
        .on_mouse_move(cx.listener(|t, e, w, cx| t.tl_move(e, w, cx)))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|t, _: &MouseUpEvent, _, cx| t.tl_up(cx)),
        )
        .on_mouse_up(
            MouseButton::Middle,
            cx.listener(|t, _: &MouseUpEvent, _, cx| t.tl_up(cx)),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|t, _: &MouseUpEvent, _, cx| t.tl_up(cx)),
        )
        .on_hover(cx.listener(|t, over: &bool, _, cx| {
            if !over {
                t.tl_leave(cx)
            }
        }))
        .on_scroll_wheel(cx.listener(|t, e, _, cx| t.tl_wheel(e, cx)));

        // The dock sizes the panel; the grid takes what the transport bar leaves.
        let _ = (n_layers, geometry::ROW_H);
        v_flex()
            .size_full()
            .bg(theme.sidebar)
            .child(controls)
            .child(grid)
    }

    /// The animation preview: the current frame at a whole-number scale, and
    /// its size and timing, drawn by the editor's renderer.
    pub fn render_preview(&mut self, window: &mut Window, cx: &mut Cx) -> impl IntoElement {
        let theme = cx.theme().clone();
        let s = &self.doc.sprite;
        let zoom = self.preview_zoom.max(1);
        let ms = s
            .frames
            .get(self.doc.frame)
            .map(|f| f.duration_ms)
            .unwrap_or(0);
        let entity = cx.entity();
        let surface = surface_element(
            "sprite-preview",
            &self.gpu.preview.clone(),
            window,
            move |g: &mut GpuView, bounds: Bounds<Pixels>, window, cx| {
                let ed = entity.read(cx);
                let theme = ui::ActiveTheme::theme(cx);
                let doc = &ed.doc;
                let (w, h) = (doc.sprite.width, doc.sprite.height);
                let key = doc
                    .revision()
                    .wrapping_mul(31)
                    .wrapping_add(doc.frame as u64);
                g.pictures.set(0, key, w, h, || {
                    flatten_with(&doc.sprite, doc.frame, Default::default())
                });
                let size = (f32::from(bounds.size.width), f32::from(bounds.size.height));
                let zoom = ed.preview_zoom.max(1) as f32;
                let (dw, dh) = (w as f32 * zoom, h as f32 * zoom);
                let into = Rect::new((size.0 - dw) / 2.0, (size.1 - dh) / 2.0, dw, dh);
                let (a, b) = (color([60, 60, 66, 255]), color([48, 48, 54, 255]));
                let bg = theme.background;
                g.draw(window, bg, |list, pictures, _| {
                    list.checker(into, 8.0, a, b);
                    if let Some(src) = pictures.source(0) {
                        list.image(src, into, [1.0; 4]);
                    }
                })
            },
        )
        .w_full()
        .flex_1()
        .min_h_0();
        v_flex()
            .size_full()
            .gap_1()
            .p_2()
            .bg(theme.background)
            .child(
                h_flex()
                    .gap_1()
                    .items_center()
                    .child(chip("pz-", "-", false, cx, |this, _, cx| {
                        this.preview_zoom = this.preview_zoom.saturating_sub(1).max(1);
                        cx.notify();
                    }))
                    .child(div().text_xs().child(format!("{}x", zoom)))
                    .child(chip("pz+", "+", false, cx, |this, _, cx| {
                        this.preview_zoom = (this.preview_zoom + 1).min(8);
                        cx.notify();
                    }))
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_xs()
                            .text_color(theme.foreground.opacity(0.6))
                            .child(
                                t!(
                                    "Sprite.Timeline.Duration",
                                    ms = ms,
                                    total = s.total_duration_ms()
                                )
                                .to_string(),
                            ),
                    ),
            )
            .child(surface)
    }
}
