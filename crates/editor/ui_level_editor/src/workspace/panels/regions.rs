//! Regions dock panel: a map of a split level that opens and closes its parts.

use std::collections::BTreeSet;
use std::sync::Arc;

use gpui::{prelude::*, *};
use level_files::Region;
use rust_i18n::t;
use ui::{
    button::Button,
    dock::{Panel, PanelEvent},
    h_flex, v_flex, ActiveTheme, IconName, Sizable as _,
};

use crate::scene_edit::split_files::{self, RegionInfo};
use crate::state::LevelEditorState;

/// The most squares that are drawn, each an element of its own; a level with more
/// has the buttons. A guess.
const MOST_SQUARES: usize = 4096;

/// The Regions tab of one level editor.
pub struct RegionsPanel {
    focus_handle: FocusHandle,
    state: Arc<parking_lot::RwLock<LevelEditorState>>,
    /// What the map shows.
    shown: Vec<RegionInfo>,
    /// The level is split, so that nothing to show means no region yet.
    split: bool,
    pump_started: bool,
}

impl RegionsPanel {
    /// A tab for the level that is open in `state`.
    pub fn new(state: Arc<parking_lot::RwLock<LevelEditorState>>, cx: &mut Context<Self>) -> Self {
        Self {
            focus_handle: cx.focus_handle(),
            state,
            shown: Vec::new(),
            split: false,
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
            let split = state.scene.world_settings.is_split();
            let revision = split_files::regions_revision(&state.scene.world());
            if last == Some((split, revision)) {
                return;
            }
            last = Some((split, revision));
            let now = state.scene.regions();
            drop(state);
            if now != this.shown || split != this.split {
                this.shown = now;
                this.split = split;
                cx.notify();
            }
        });
    }

    fn set_open(
        &self,
        regions: BTreeSet<Region>,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if open {
            crate::ui::regions::open(self.state.clone(), regions, window, cx);
        } else {
            crate::ui::regions::close(&self.state, &regions, window, cx);
        }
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
        // The lines are the panel's colour: they show between closed squares too.
        let (open, closed, line) = (theme.primary, theme.muted, theme.sidebar);
        let squares: Vec<_> = self
            .shown
            .iter()
            .take(MOST_SQUARES)
            .enumerate()
            .map(|(number, info)| {
                let RegionInfo {
                    region,
                    corner: [x, z],
                    objects,
                    is_open,
                } = *info;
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
                    .border_color(line)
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
        if self.shown.is_empty() {
            let (title, hint) = if self.split {
                (
                    t!("LevelEditor.RegionsPanel.NoneYet"),
                    t!("LevelEditor.RegionsPanel.FirstSave"),
                )
            } else {
                (
                    t!("LevelEditor.RegionsPanel.None"),
                    t!("LevelEditor.RegionsPanel.Split"),
                )
            };
            return ui_common::chrome::empty_state(IconName::Map, title, hint, cx)
                .into_any_element();
        }
        let open = self.shown.iter().filter(|it| it.is_open).count();
        let line = t!("LevelEditor.RegionsPanel.Open", open => open, all => self.shown.len());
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
            .child(buttons)
            .child(self.map(cx))
            .into_any_element()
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
