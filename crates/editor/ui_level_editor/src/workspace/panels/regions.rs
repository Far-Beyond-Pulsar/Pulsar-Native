//! Regions dock panel: a map of a split level that opens and closes its parts.

use std::collections::BTreeSet;
use std::sync::Arc;

use engine_backend::scene::sublevel_display::{self, DisplayRegions};
use gpui::{prelude::*, *};
use level_files::Region;
use rust_i18n::t;
use ui::{
    button::Button,
    dock::{Panel, PanelEvent},
    h_flex, v_flex, ActiveTheme, IconName, Sizable as _, StyledExt as _,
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
    /// The maps of the sublevels that are split.
    sublevels: Vec<DisplayRegions>,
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
            sublevels: Vec::new(),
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
            let revision = (
                split,
                split_files::regions_revision(&state.scene.world()),
                sublevel_display::applied_generation(),
            );
            if last == Some(revision) {
                return;
            }
            last = Some(revision);
            let now = state.scene.regions();
            let sublevels = state.scene.sublevel_regions();
            drop(state);
            if now != this.shown || sublevels != this.sublevels || split != this.split {
                this.split = split;
                this.shown = now;
                this.sublevels = sublevels;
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

    /// Open or close `regions` of the sublevel number `sublevel`.
    fn set_sublevel(
        &self,
        sublevel: usize,
        regions: &BTreeSet<Region>,
        open: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(display) = self.sublevels.get(sublevel) else {
            return;
        };
        let closed = display.regions.iter().filter(|it| !it.is_open);
        let mut closed: BTreeSet<Region> = closed.map(|it| it.region).collect();
        if open {
            closed.retain(|region| !regions.contains(region));
        } else {
            closed.extend(regions);
        }
        crate::ui::regions::choose_sublevel(&self.state, display, closed, window, cx);
    }

    /// The squares of `regions`, of the level itself or of one of its sublevels.
    fn map(
        &self,
        sublevel: Option<usize>,
        regions: &[RegionInfo],
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let numbers = |of: fn(&RegionInfo) -> i64| {
            let all = regions.iter().map(of);
            (all.clone().min().unwrap_or(0), all.max().unwrap_or(0))
        };
        let ((left, right), (top, bottom)) = (numbers(|it| it.region.x), numbers(|it| it.region.z));
        let widest = (right - left).max(bottom - top) + 1;
        let side = (320.0 / widest as f32).clamp(6.0, 48.0);
        let place = |number: i64| px(number as f32 * side);
        let theme = cx.theme();
        // The lines are the panel's colour: they show between closed squares too.
        let (open, closed, line) = (theme.primary, theme.muted, theme.sidebar);
        let map = sublevel.map_or(0, |number| number + 1);
        let squares: Vec<_> = regions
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
                    .id(("region", map * MOST_SQUARES + number))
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
                        let regions = BTreeSet::from([region]);
                        match sublevel {
                            Some(sublevel) => {
                                this.set_sublevel(sublevel, &regions, !is_open, window, cx);
                            }
                            None => this.set_open(regions, !is_open, window, cx),
                        }
                    }))
            })
            .collect();
        div()
            .relative()
            .flex_none()
            .w(place(right - left + 1))
            .h(place(bottom - top + 1))
            .children(squares)
    }

    /// How many of `regions` are open, the buttons for all of them, and the map.
    fn section(
        &self,
        sublevel: Option<usize>,
        regions: &[RegionInfo],
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let open = regions.iter().filter(|it| it.is_open).count();
        let line = t!("LevelEditor.RegionsPanel.Open", open => open, all => regions.len());
        let button = |id: &'static str, label: String, open: bool| {
            let id = (id, sublevel.map_or(0, |number| number + 1));
            Button::new(id).label(label).xsmall().on_click(cx.listener(
                move |this, _, window, cx| match sublevel {
                    Some(sublevel) => {
                        let all = this.sublevels.get(sublevel).into_iter();
                        let all = all.flat_map(|it| &it.regions).map(|it| it.region);
                        let all = all.collect();
                        this.set_sublevel(sublevel, &all, open, window, cx);
                    }
                    None => this.set_open(this.all(open), open, window, cx),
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
            .flex_none()
            .gap_2()
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(line.into_owned()),
            )
            .child(buttons)
            .child(self.map(sublevel, regions, cx))
    }

    /// The map of one sublevel under the name of the object that shows it. It is
    /// of the sublevel's own ground, so it goes where the object goes.
    fn sublevel(
        &self,
        number: usize,
        display: &DisplayRegions,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let regions: Vec<RegionInfo> = display
            .regions
            .iter()
            .map(|it| RegionInfo {
                region: it.region,
                corner: it.corner,
                objects: it.objects,
                is_open: it.is_open,
            })
            .collect();
        let file = SharedString::from(display.level.clone());
        v_flex()
            .flex_none()
            .gap_2()
            .child(
                ui_common::chrome::header(cx)
                    .id(("sublevel", number))
                    .text_sm()
                    .font_semibold()
                    .tooltip(move |window, cx| {
                        ui::tooltip::Tooltip::new(file.clone()).build(window, cx)
                    })
                    .child(display.name.clone()),
            )
            .child(self.section(Some(number), &regions, cx))
    }
}

impl EventEmitter<PanelEvent> for RegionsPanel {}

ui_common::panel_boilerplate!(RegionsPanel);

impl Render for RegionsPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.start_pump(window, cx);
        if self.shown.is_empty() && self.sublevels.is_empty() {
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
        let level = (!self.shown.is_empty()).then(|| self.section(None, &self.shown, cx));
        let sublevels: Vec<_> = self
            .sublevels
            .iter()
            .enumerate()
            .map(|(number, display)| self.sublevel(number, display, cx))
            .collect();
        v_flex()
            .id("regions")
            .size_full()
            .min_h_0()
            .overflow_scroll()
            .gap_2()
            .p_2()
            .bg(cx.theme().sidebar)
            .children(level)
            .children(sublevels)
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
