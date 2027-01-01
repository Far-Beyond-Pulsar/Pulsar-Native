//! The toolbar, the load strip, the lanes, the status bar and the tooltip.

use super::*;

/// The way to the cluster, when one is configured.
fn cluster_button(_cx: &mut Context<SessionView>) -> Option<Button> {
    #[cfg(feature = "cluster")]
    if pulsar_nebula::cluster_available() {
        return Some(
            Button::new("nebula-cluster-open")
                .small()
                .outline()
                .icon(IconName::Server)
                .label("Cluster")
                .tooltip("Show the configured cluster")
                .on_click(_cx.listener(|_, _, _, cx| cx.emit(SessionEvent::Cluster))),
        );
    }
    None
}

impl SessionView {
    pub(super) fn build_title(&self, build: &queries::BuildInfo) -> String {
        match build.jobs {
            0 | 1 => build.title.clone(),
            jobs => format!("{} +{}", build.title, count(u64::from(jobs - 1))),
        }
    }

    pub(super) fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let this = cx.entity();
        let mut builds: Vec<_> = self.model.builds.iter().collect();
        builds.sort_by_key(|b| std::cmp::Reverse(b.first_ns));
        // A menu is for picking a recent build; the overview lists them all.
        let choices: Vec<(Option<BuildId>, String)> = std::iter::once((None, "All builds".into()))
            .chain(
                builds
                    .iter()
                    .take(30)
                    .map(|b| (Some(b.id), self.build_title(b))),
            )
            .collect();
        let shown = self.build;
        let shown_name = shown
            .and_then(|id| self.model.build(id))
            .map_or_else(|| "All builds".to_owned(), |b| self.build_title(b));
        let build_menu = Button::new("nebula-build")
            .small()
            .outline()
            .label(shown_name)
            .icon(IconName::ChevronDown)
            .dropdown_menu_with_anchor(Corner::TopLeft, move |menu, _, _| {
                choices.iter().fold(menu, |menu, (id, name)| {
                    let (this, id) = (this.clone(), *id);
                    menu.item(
                        PopupMenuItem::new(name.clone())
                            .checked(id == shown)
                            .on_click(move |_, _, cx| {
                                this.update(cx, |this, cx| this.show_build(id, cx));
                            }),
                    )
                })
            });
        let tabs = TABS.map(|(tab, title, icon)| {
            let failures = (tab == Tab::Alerts)
                .then(|| self.model.builds.iter().map(|b| b.failed + b.skipped).sum())
                .filter(|&n: &u32| n > 0);
            tab_button(
                (title, icon),
                self.tab == tab,
                failures.map(|n| n as usize),
                cx,
            )
            .on_click(cx.listener(move |v, _, _, cx| v.show_tab(tab, cx)))
        });
        chrome::toolbar(cx)
            .overflow_hidden()
            .child(
                Button::new("nebula-start")
                    .small()
                    .ghost()
                    .icon(IconName::ArrowLeft)
                    .tooltip("Recorded sessions")
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(SessionEvent::Start))),
            )
            .child(
                Button::new("nebula-open")
                    .small()
                    .outline()
                    .icon(IconName::FolderOpen)
                    .label(rust_i18n::t!("Nebula.OpenSession").to_string())
                    .on_click(cx.listener(|_, _, _, cx| cx.emit(SessionEvent::Open))),
            )
            .children(cluster_button(cx))
            .child(chrome::divider(cx))
            .children(tabs)
            .child(div().flex_1())
            .child(build_menu)
            .child(
                Button::new("nebula-fit")
                    .small()
                    .outline()
                    .label("Fit")
                    .tooltip("Show the whole build (F)")
                    .disabled(self.tab != Tab::Lanes || self.has_cluster_lanes())
                    .on_click(cx.listener(|v, _, _, cx| v.show_all(cx))),
            )
    }

    pub(super) fn strip_element(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let scene = strip::StripScene {
            load: self.load.value().cloned(),
            window: self.time,
            palette: Palette::new(cx.theme()),
        };
        let peak = scene.load.as_ref().map(|l| {
            let busiest = l.buckets.iter().copied().fold(0.0f32, f32::max);
            format!("at most {busiest:.0} of {} lanes", l.lanes)
        });
        let bounds = Rc::clone(&self.strip_bounds);
        let muted = cx.theme().muted_foreground;
        div()
            .id("nebula-strip")
            .w_full()
            .h(px(strip::HEIGHT))
            .flex_shrink_0()
            .relative()
            .cursor_pointer()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, e: &MouseDownEvent, window, cx| {
                    window.focus(&v.focus, cx);
                    v.drag = Some(Drag::Strip);
                    v.strip_seek(e.position.x, window, cx);
                }),
            )
            .on_mouse_move(cx.listener(|v, e: &MouseMoveEvent, window, cx| {
                if matches!(v.drag, Some(Drag::Strip)) {
                    v.strip_seek(e.position.x, window, cx);
                }
            }))
            .on_scroll_wheel(cx.listener(|v, e: &ScrollWheelEvent, window, cx| {
                let delta = e.delta.pixel_delta(window.line_height());
                v.zoom((f64::from(-delta.y.as_f32()) * 0.0025).exp(), 0.5);
                cx.notify();
            }))
            .child(
                canvas(
                    move |_, _, _| {},
                    move |b, _, window, _| {
                        bounds.set(b);
                        strip::paint(&scene, b, window);
                    },
                )
                .size_full(),
            )
            .child(
                v_flex()
                    .absolute()
                    .top_2()
                    .left_3()
                    .text_xs()
                    .child("Cluster load")
                    .when_some(peak, |column, peak| {
                        column.child(div().text_color(muted).child(peak))
                    }),
            )
    }

    pub(super) fn timeline_scene(&self, cx: &App) -> timeline::Scene {
        let range = self.build.map(|_| self.range());
        let (selected, selected_running) = match self.selected {
            Some(Selected::Recorded(job)) => (Some(job.scope_id), None),
            Some(Selected::Running(build, job)) => (None, Some((build, job))),
            None => (None, None),
        };
        timeline::Scene {
            recording: Arc::clone(&self.recording),
            layout: Rc::clone(&self.layout),
            model: Arc::clone(&self.model),
            load: self.load.value().cloned(),
            running: Rc::clone(&self.running),
            now_ns: now_ns(),
            window: self.time,
            scroll_y: self.scroll_y,
            palette: Palette::new(cx.theme()),
            selected,
            selected_running,
            hover: self.hover.as_ref().map(|h| h.target),
            range,
            origin: self.range().0,
        }
    }

    pub(super) fn timeline_element(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let surface = self.graph.borrow_mut().surface(window);
        let scene = self.timeline_scene(cx);
        let painted = Rc::clone(&self.painted);
        let graph = Rc::clone(&self.graph);
        let view = cx.entity();
        let pointer = if matches!(self.drag, Some(Drag::Pan { moved: true, .. })) {
            CursorStyle::ClosedHand
        } else {
            CursorStyle::Arrow
        };
        div()
            .id("nebula-lanes")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_hidden()
            .cursor(pointer)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, e: &MouseDownEvent, window, cx| {
                    window.focus(&v.focus, cx);
                    let (x, y, _) = v.canvas_point(e.position);
                    v.drag = Some(Drag::Pan {
                        x,
                        y,
                        window: v.time,
                        scroll: v.scroll_y,
                        moved: false,
                    });
                }),
            )
            .on_mouse_move(cx.listener(|v, e: &MouseMoveEvent, window, cx| {
                if !matches!(v.drag, Some(Drag::Strip)) {
                    v.timeline_move(e.position, window, cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|v, e: &MouseUpEvent, _, cx| v.timeline_up(e.position, cx)),
            )
            .on_hover(cx.listener(|v, over: &bool, _, cx| {
                if !over && v.hover.is_some() {
                    v.hover = None;
                    cx.notify();
                }
            }))
            .on_scroll_wheel(
                cx.listener(|v, e: &ScrollWheelEvent, window, cx| v.timeline_wheel(e, window, cx)),
            )
            .relative()
            .children(surface.map(|surface| gpui::wgpu_surface(surface).absolute().size_full()))
            .child(
                canvas(
                    move |_, _, _| {},
                    move |bounds, _, window, cx| {
                        let mut graph = graph.borrow_mut();
                        graph.prepare(bounds, window);
                        let (result, missing, complete) = graph.draw(&scene, window);
                        *painted.borrow_mut() = result;
                        if !complete {
                            // The surface is being resized: draw again when
                            // it has its size.
                            window.request_animation_frame();
                        }
                        if !missing.is_empty() {
                            let view = view.clone();
                            // Not while painting: the load notifies the view.
                            window.defer(cx, move |_, cx| {
                                view.update(cx, |v, cx| v.request(missing, cx));
                            });
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
    }

    pub(super) fn status_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let (muted, danger, warning) = (theme.muted_foreground, theme.danger, theme.warning);
        let jobs: u64 = self.model.builds.iter().map(|b| u64::from(b.ran)).sum();
        let reading = self
            .reading
            .as_ref()
            .map(|(progress, _)| progress.fraction())
            .filter(|&f| f > 0.0 && f < 1.0);
        let error = self.live.as_ref().and_then(|r| r.error());
        chrome::status_bar(cx)
            .gap_4()
            .text_xs()
            .text_color(muted)
            .overflow_hidden()
            .whitespace_nowrap()
            .child(format!(
                "Builds: {} · Jobs run: {}",
                count(self.model.builds.len() as u64),
                count(jobs)
            ))
            .when(!self.running.is_empty(), |bar| {
                bar.child(format!("{} running", self.running.len()))
            })
            .when(self.live.is_some(), |bar| {
                bar.child("Recording this editor")
            })
            .when_some(reading, |bar, f| {
                bar.child(format!("Reading… {}", time::percent(f64::from(f))))
            })
            .when(self.recording.totals.lost > 0, |bar| {
                bar.child(div().text_color(danger).child(format!(
                    "⚠ {} records lost while recording",
                    count(self.recording.totals.lost)
                )))
            })
            .when(self.recording.recovered && self.live.is_none(), |bar| {
                bar.child(
                    div().text_color(warning).child(
                        "⚠ Recording was not finished: only what had reached the disk is shown",
                    ),
                )
            })
            .when_some(error, |bar, error| {
                bar.child(
                    div()
                        .text_color(danger)
                        .child(format!("⚠ Not recording: {error}")),
                )
            })
            .child(div().flex_1())
            .when(self.tab == Tab::Lanes && !self.has_cluster_lanes(), |bar| {
                bar.child("Wheel zoom · Shift+wheel scroll · drag pan · click a machine to fold")
            })
    }

    pub(super) fn tooltip(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let hover = self.hover.clone()?;
        if matches!(self.drag, Some(Drag::Pan { moved: true, .. })) {
            return None;
        }
        let p = Palette::new(cx.theme());
        let radius = cx.theme().radius;
        Some(deferred(
            anchored()
                .position(hover.at + point(px(14.0), px(14.0)))
                .snap_to_window_with_margin(px(8.0))
                .child(
                    v_flex()
                        .max_w(px(340.0))
                        .px_2()
                        .py_1p5()
                        .rounded(radius)
                        .bg(p.tooltip)
                        .border_1()
                        .border_color(p.border)
                        .shadow_lg()
                        .text_xs()
                        .text_color(p.foreground)
                        .child(div().font_weight(FontWeight::SEMIBOLD).child(hover.title))
                        .children(hover.lines.into_iter().enumerate().map(|(i, l)| {
                            // The first line reads as the value; the rest are quiet.
                            div()
                                .text_color(if i == 0 { p.foreground } else { p.muted })
                                .child(l)
                        })),
                ),
        ))
    }
}

impl Render for SessionView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let background = cx.theme().background;
        let toolbar = self.toolbar(cx).into_any_element();
        // They also show builds that the recording has not taken in yet.
        #[cfg(feature = "cluster")]
        let mut lanes = (self.tab == Tab::Lanes)
            .then(|| self.cluster_lanes(cx))
            .flatten();
        let body = match self.tab {
            #[cfg(feature = "cluster")]
            Tab::Lanes if lanes.is_some() => lanes.take().unwrap_or_else(|| div().into_any()),
            _ if self.model.builds.is_empty() && self.running.is_empty() => {
                let (title, next) = if self.reading.is_some() {
                    ("Reading the recording…", "")
                } else {
                    ("No builds yet", "Builds appear here as they run.")
                };
                chrome::empty_state(IconName::Server, title, next, cx).into_any_element()
            }
            Tab::Overview => self.overview(cx),
            Tab::Lanes => {
                let strip = self.strip_element(cx).into_any_element();
                let lanes = self.timeline_element(window, cx).into_any_element();
                let side = self.side_panel(cx);
                h_flex()
                    .size_full()
                    .items_stretch()
                    .child(v_flex().flex_1().min_w_0().child(strip).child(lanes))
                    .child(side)
                    .into_any_element()
            }
            Tab::Statistics => self.statistics(cx),
            Tab::Alerts => self.alerts(cx),
            Tab::Log => self.log(cx),
        };
        // The cluster's lanes have a status bar of their own.
        let status = (self.tab != Tab::Lanes || !self.has_cluster_lanes())
            .then(|| self.status_bar(cx).into_any_element());
        let tooltip = self.tooltip(cx);
        v_flex()
            .id("nebula-session")
            .track_focus(&self.focus)
            .size_full()
            .bg(background)
            .on_key_down(cx.listener(|v, e: &KeyDownEvent, _, cx| v.key(e, cx)))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|v, _: &MouseUpEvent, _, _| v.drag = None),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|v, _: &MouseUpEvent, _, _| v.drag = None),
            )
            .child(toolbar)
            .child(div().flex_1().min_h_0().child(body))
            .children(status)
            .when_some(tooltip, |view, tooltip| view.child(tooltip))
    }
}
