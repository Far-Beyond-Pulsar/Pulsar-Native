//! Regions dock panel: a map of a split level that opens and closes its parts.

use std::collections::BTreeSet;
use std::sync::Arc;

use gpui::{prelude::*, *};
use level_files::Region;
use rust_i18n::t;
use ui::{
    button::Button,
    dock::{Panel, PanelEvent},
    h_flex,
    notification::Notification,
    v_flex, ActiveTheme, ContextModal as _, Sizable as _,
};

use crate::scene_edit::split_files::{self, RegionInfo};
use crate::scene_edit::{classes, level_io};
use crate::state::{regions, LevelEditorState};

/// The most squares that are drawn; a level with more has the buttons.
const MOST_SQUARES: usize = 4096;

pub struct RegionsPanel {
    focus_handle: FocusHandle,
    state: Arc<parking_lot::RwLock<LevelEditorState>>,
    /// What the map shows.
    shown: Vec<RegionInfo>,
    /// Regions are being read.
    reading: bool,
    pump_started: bool,
}

impl RegionsPanel {
    pub fn new(state: Arc<parking_lot::RwLock<LevelEditorState>>, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            state,
            shown: Vec::new(),
            reading: false,
            pump_started: false,
        }
    }

    fn start_pump(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pump_started {
            return;
        }
        self.pump_started = true;
        let mut last = None;
        crate::ui::frame_pump::spawn_frame_pump(&cx.entity(), window, move |this, _window, cx| {
            let state = this.state.read();
            if state.editor_loading.snapshot().is_some() || state.scene.is_play_mode() {
                return;
            }
            let revision = state.scene.world_revision();
            if last == Some(revision) {
                return;
            }
            last = Some(revision);
            let now = state.scene.regions();
            drop(state);
            if now != this.shown {
                this.shown = now;
                cx.notify();
            }
        });
    }

    fn set_open(
        &mut self,
        regions: BTreeSet<Region>,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.reading || regions.is_empty() {
            return;
        }
        if !open {
            let closed = self.state.write().scene.close_regions(&regions);
            match closed {
                Ok(()) => self.remember(cx),
                Err(busy) => window.push_notification(Notification::warning(busy.text()), cx),
            }
            cx.notify();
            return;
        }
        let Some(files) = split_files::files_of(&self.state.read().scene.world()) else {
            return;
        };
        self.reading = true;
        let read = cx.background_executor().spawn(async move {
            level_io::prepare_regions(&files, &regions, &classes::project_registry())
        });
        cx.spawn_in(window, async move |this, cx| {
            let read = read.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.reading = false;
                let opened = read.and_then(|prepared| {
                    let opened = this.state.write().scene.open_regions(prepared);
                    opened.map_err(regions::RegionsBusy::text)
                });
                match opened {
                    Ok(()) => this.remember(cx),
                    Err(error) => window.push_notification(Notification::error(error), cx),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The level opens like this the next time.
    fn remember(&self, cx: &mut Context<Self>) {
        let state = self.state.read();
        let project = engine_state::get_project_path();
        let (Some(level), Some(project)) = (state.scene.current_scene.clone(), project) else {
            return;
        };
        let closed = split_files::closed_regions(&state.scene.world());
        let write = async move {
            if let Err(error) = regions::remember(project.as_ref(), &level, closed) {
                tracing::warn!("Which regions are closed is not remembered: {error:#}");
            }
        };
        cx.background_executor().spawn(write).detach();
    }

    fn all(&self, open: bool) -> BTreeSet<Region> {
        let of = self.shown.iter().filter(|it| it.is_open != open);
        of.map(|it| it.region).collect()
    }

    fn map(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let numbers = |of: fn(&RegionInfo) -> i64| {
            let all = self.shown.iter().map(of);
            (all.clone().min().unwrap_or(0), all.max().unwrap_or(0))
        };
        let ((left, right), (top, bottom)) = (numbers(|it| it.region.x), numbers(|it| it.region.z));
        let widest = (right - left).max(bottom - top) + 1;
        let side = (320.0 / widest as f32).clamp(6.0, 48.0);
        let place = |number: i64| px(number as f32 * side);
        let theme = cx.theme();
        let (open, closed, border) = (theme.primary, theme.muted, theme.border);
        let squares: Vec<_> = self
            .shown
            .iter()
            .take(MOST_SQUARES)
            .enumerate()
            .map(|(number, info)| {
                let RegionInfo {
                    region,
                    objects,
                    is_open,
                } = *info;
                let [x, z] = region.corner();
                let what =
                    t!("LevelEditor.RegionsPanel.Square", x => x, z => z, objects => objects);
                let what = SharedString::from(what.into_owned());
                div()
                    .id(("region", number))
                    .absolute()
                    .left(place(region.x - left))
                    .top(place(region.z - top))
                    .size(px(side))
                    .border_1()
                    .border_color(border)
                    .bg(if is_open { open } else { closed })
                    .cursor_pointer()
                    .tooltip(move |window, cx| {
                        ui::tooltip::Tooltip::new(what.clone()).build(window, cx)
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_open(BTreeSet::from([region]), !is_open, window, cx);
                    }))
            })
            .collect();
        div()
            .relative()
            .w(place(right - left + 1))
            .h(place(bottom - top + 1))
            .children(squares)
    }
}

impl EventEmitter<PanelEvent> for RegionsPanel {}

ui_common::panel_boilerplate!(RegionsPanel);

impl Render for RegionsPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.start_pump(window, cx);
        let open = self.shown.iter().filter(|it| it.is_open).count();
        let line = if self.shown.is_empty() {
            t!("LevelEditor.RegionsPanel.None")
        } else {
            t!("LevelEditor.RegionsPanel.Open", open => open, all => self.shown.len())
        };
        let button = |id: &'static str, label: String, open: bool| {
            Button::new(id).label(label).xsmall().on_click(cx.listener(
                move |this, _, window, cx| {
                    this.set_open(this.all(open), open, window, cx);
                },
            ))
        };
        let buttons = h_flex()
            .gap_2()
            .child(button(
                "open-all",
                t!("LevelEditor.RegionsPanel.OpenAll").into_owned(),
                true,
            ))
            .child(button(
                "close-all",
                t!("LevelEditor.RegionsPanel.CloseAll").into_owned(),
                false,
            ));
        v_flex()
            .id("regions")
            .size_full()
            .min_h_0()
            .overflow_scroll()
            .gap_2()
            .p_2()
            .bg(cx.theme().sidebar)
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(line.into_owned()),
            )
            .when(!self.shown.is_empty(), |panel| {
                panel.child(buttons).child(self.map(cx))
            })
    }
}

impl Panel for RegionsPanel {
    fn panel_name(&self) -> &'static str {
        "regions"
    }

    fn title(&self, _window: &Window, _cx: &App) -> AnyElement {
        t!("LevelEditor.RegionsPanel.Title")
            .into_owned()
            .into_any_element()
    }
}
