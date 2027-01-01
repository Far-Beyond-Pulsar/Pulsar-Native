//! The pointer, the wheel and the keyboard.

use super::*;

impl SessionView {
    pub(super) fn canvas_point(&self, at: Point<Pixels>) -> (f32, f32, f32) {
        let b = self.painted.borrow().bounds;
        (
            (at.x - b.origin.x).as_f32(),
            (at.y - b.origin.y).as_f32(),
            b.size.width.as_f32(),
        )
    }

    pub(super) fn max_scroll(&self) -> f32 {
        let h = self.painted.borrow().bounds.size.height.as_f32() - timeline::RULER;
        (self.layout.height - h).max(0.0)
    }

    pub(super) fn set_time(&mut self, time: TimeWindow) {
        let (a, b) = self.extent();
        self.time = time.clamp(a, b);
        self.following = false;
    }

    pub(super) fn zoom(&mut self, factor: f64, at: f64) {
        let (a, b) = self.extent();
        // The window the lanes open with must not be shortened by a zoom.
        let limit = ((b - a) as f64 * 1.2).max(RECENT_NS as f64);
        self.set_time(self.time.zoom(factor, at, limit));
    }

    pub(super) fn timeline_move(
        &mut self,
        at: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (x, y, width) = self.canvas_point(at);
        if let Some(Drag::Pan {
            x: x0,
            y: y0,
            window: from,
            scroll,
            moved,
        }) = &mut self.drag
        {
            let (dx, dy) = (x - *x0, y - *y0);
            let started = !*moved && dx.abs() + dy.abs() > 4.0;
            if started {
                *moved = true;
            }
            if *moved {
                let ns = -f64::from(dx / (width - timeline::GUTTER).max(1.0)) * from.len();
                let panned = from.pan_by(ns);
                let scroll = *scroll - dy;
                self.set_time(panned);
                self.scroll_y = scroll.clamp(0.0, self.max_scroll());
                // Once, as the drag starts: the cursor changes and any
                // tooltip goes.
                if self.hover.take().is_some() || started {
                    cx.notify();
                }
                self.redraw_graph(window, cx);
                return;
            }
        }
        let hit = self.painted.borrow().hit(x, y);
        let hover = hit.and_then(|hit| self.describe(hit.target, at));
        if hover != self.hover {
            self.hover = hover;
            cx.notify();
        }
    }

    /// The tooltip of something on the lanes.
    pub(super) fn describe(&self, target: timeline::Target, at: Point<Pixels>) -> Option<Hover> {
        let (title, lines) = match target {
            timeline::Target::Jobs { item, .. } if item.count > 1 => {
                let longest = self.recording.string(item.name);
                (
                    format!("{} jobs", count(u64::from(item.count))),
                    vec![
                        format!(
                            "{} busy of {}",
                            duration(item.busy_ns),
                            duration(item.end_ns - item.start_ns)
                        ),
                        format!("longest: {longest} ({})", duration(item.longest_ns)),
                        "Click to zoom in".to_owned(),
                    ],
                )
            }
            timeline::Target::Jobs { item, .. } => {
                let mut lines = vec![duration(item.end_ns - item.start_ns)];
                if self.model.failed.contains(&item.scope_id) {
                    lines.push("Failed".to_owned());
                } else if self.model.cached.contains(&item.scope_id) {
                    lines.push("Cache hit".to_owned());
                }
                (self.recording.string(item.name).to_owned(), lines)
            }
            timeline::Target::Running { build, job } => {
                let running = self
                    .running
                    .iter()
                    .find(|j| (j.build, j.job) == (build, job))?;
                let mut lines = vec![format!(
                    "Running for {}",
                    duration(now_ns().saturating_sub(running.start_ns))
                )];
                lines.extend(
                    running
                        .step
                        .map(|(step, _)| format!("Step: {}", step.name())),
                );
                (running.title.clone(), lines)
            }
            timeline::Target::Machine { .. } => return None,
        };
        Some(Hover {
            at,
            title,
            lines,
            target,
        })
    }

    pub(super) fn timeline_up(&mut self, at: Point<Pixels>, cx: &mut Context<Self>) {
        let moved = match self.drag.take() {
            Some(Drag::Pan { moved, .. }) => moved,
            other => {
                self.drag = other;
                return;
            }
        };
        if moved {
            // What the rest of the window says about the view.
            cx.notify();
            return;
        }
        let (x, y, _) = self.canvas_point(at);
        let hit = self.painted.borrow().hit(x, y);
        match hit.map(|h| h.target) {
            Some(timeline::Target::Machine { process }) => {
                if !self.folded.remove(&process) {
                    self.folded.insert(process);
                }
                self.arrange();
            }
            // A merged run: zoom into it, there is no one job to pick.
            Some(timeline::Target::Jobs { item, .. }) if item.count > 1 => {
                let pad = (item.end_ns - item.start_ns) / 4 + 1_000;
                self.set_time(TimeWindow::new(
                    item.start_ns.saturating_sub(pad),
                    item.end_ns + pad,
                ));
            }
            Some(timeline::Target::Jobs { track, item }) => {
                let lane =
                    &self.recording.lanes[self.recording.tracks[track as usize].lane as usize];
                self.selected = Some(Selected::Recorded(JobRef {
                    track,
                    scope_id: item.scope_id,
                    start_ns: item.start_ns,
                    duration_ns: item.end_ns - item.start_ns,
                    name: item.name,
                    process: lane.process_id,
                    lane: record::lane_of_thread(lane.thread_id),
                }));
                self.refresh_queries(cx);
            }
            Some(timeline::Target::Running { build, job }) => {
                self.selected = Some(Selected::Running(build, job));
                self.refresh_queries(cx);
            }
            None => {
                self.selected = None;
                self.refresh_queries(cx);
            }
        }
        cx.notify();
    }

    pub(super) fn timeline_wheel(
        &mut self,
        event: &ScrollWheelEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let (x, _, width) = self.canvas_point(event.position);
        let delta = event.delta.pixel_delta(window.line_height());
        let (dx, dy) = (delta.x.as_f32(), delta.y.as_f32());
        if event.modifiers.shift || x < timeline::GUTTER {
            let by = if dy != 0.0 { dy } else { dx };
            self.scroll_y = (self.scroll_y - by).clamp(0.0, self.max_scroll());
        } else if dx.abs() > dy.abs() {
            let ns = -f64::from(dx / (width - timeline::GUTTER).max(1.0)) * self.time.len();
            self.set_time(self.time.pan_by(ns));
        } else {
            let at = f64::from((x - timeline::GUTTER) / (width - timeline::GUTTER).max(1.0));
            self.zoom((f64::from(-dy) * 0.0025).exp(), at.clamp(0.0, 1.0));
        }
        if self.hover.take().is_some() {
            cx.notify();
        }
        self.redraw_graph(window, cx);
        self.settle_later(cx);
    }

    /// Put the middle of the window at the moment under the pointer on the
    /// strip.
    pub(super) fn strip_seek(&mut self, x: Pixels, window: &mut Window, cx: &mut Context<Self>) {
        let bounds = self.strip_bounds.get();
        if local_x(point(x, px(0.0)), bounds) < timeline::GUTTER {
            return;
        }
        let Some(load) = self.load.value().cloned() else {
            return;
        };
        let t = strip::time_at(&load, bounds, x);
        let middle = self.time.start + self.time.len() / 2.0;
        self.set_time(self.time.pan_by(t - middle));
        cx.notify();
        self.redraw_graph(window, cx);
    }

    pub(super) fn key(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if event.keystroke.modifiers.control || event.keystroke.modifiers.alt {
            return;
        }
        match event.keystroke.key.as_str() {
            "f" => self.show_all(cx),
            "escape" => {
                self.selected = None;
                self.refresh_queries(cx);
            }
            _ => return,
        }
        cx.notify();
        cx.stop_propagation();
    }
}
