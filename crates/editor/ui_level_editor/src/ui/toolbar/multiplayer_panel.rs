//! Quick multiplayer configuration for Play-In-Editor.
//!
//! A popover on the global toolbar. It edits
//! `engine_state::playback::PlaybackState::multiplayer` directly; like the rest
//! of the global toolbar it knows nothing about which editor will run the
//! session.

use engine_state::playback::{
    playback, MultiplayerMode, MultiplayerSettings, PlaybackState, MAX_PLAYERS,
};
use gpui::*;
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex,
    scroll::{Scrollbar, ScrollbarState},
    slider::{Slider, SliderEvent, SliderState},
    switch::Switch,
    v_flex, ActiveTheme as _, Icon, IconName,
};
use ui_common::tokens;

const TICK_RATES: [u16; 4] = [20, 30, 60, 120];

/// The popover content view.
pub struct MultiplayerPanel {
    focus_handle: FocusHandle,
    /// Holds `players - 1`: the slider thumb maths assumes a 0 minimum.
    players: Entity<SliderState>,
    latency: Entity<SliderState>,
    packet_loss: Entity<SliderState>,
    scroll: ScrollHandle,
    scroll_state: ScrollbarState,
    _subscriptions: Vec<Subscription>,
    _watch: Task<()>,
}

impl EventEmitter<DismissEvent> for MultiplayerPanel {}

impl Focusable for MultiplayerPanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl MultiplayerPanel {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let initial = playback().get().multiplayer;
        let players = cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max((MAX_PLAYERS - 1) as f32)
                .step(1.)
                .default_value((initial.players.max(1) - 1) as f32)
        });
        let latency = cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max(500.)
                .step(10.)
                .default_value(initial.latency_ms as f32)
        });
        let packet_loss = cx.new(|_| {
            SliderState::new()
                .min(0.)
                .max(30.)
                .step(1.)
                .default_value(initial.packet_loss_pct as f32)
        });

        let subscriptions = vec![
            cx.subscribe(&players, |_, _, event: &SliderEvent, _| {
                let SliderEvent::Change(v) = event;
                let players = v.end().round() as u8 + 1;
                edit(|m| m.players = players.clamp(1, MAX_PLAYERS));
            }),
            cx.subscribe(&latency, |_, _, event: &SliderEvent, _| {
                let SliderEvent::Change(v) = event;
                edit(|m| m.latency_ms = v.end().round() as u16);
            }),
            cx.subscribe(&packet_loss, |_, _, event: &SliderEvent, _| {
                let SliderEvent::Change(v) = event;
                edit(|m| m.packet_loss_pct = v.end().round() as u8);
            }),
        ];

        let state = playback();
        let watch = cx.spawn(async move |this, cx| {
            let mut seen = state.version();
            loop {
                let changed = state.changed();
                if state.version() == seen {
                    changed.await;
                }
                seen = state.version();
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        });

        Self {
            focus_handle: cx.focus_handle(),
            players,
            latency,
            packet_loss,
            scroll: ScrollHandle::new(),
            scroll_state: ScrollbarState::default(),
            _subscriptions: subscriptions,
            _watch: watch,
        }
    }
}

fn edit(f: impl FnOnce(&mut MultiplayerSettings)) {
    engine_state::playback::update_multiplayer_settings(f);
}

fn mode_label(mode: MultiplayerMode) -> &'static str {
    match mode {
        MultiplayerMode::Standalone => "Standalone",
        MultiplayerMode::ListenServer => "Listen Server",
        MultiplayerMode::DedicatedServer => "Dedicated Server",
        MultiplayerMode::Client => "Client",
    }
}

fn mode_blurb(mode: MultiplayerMode) -> &'static str {
    match mode {
        MultiplayerMode::Standalone => "Single player, no networking",
        MultiplayerMode::ListenServer => "One player hosts; the rest join them",
        MultiplayerMode::DedicatedServer => "Headless server; every player is a client",
        MultiplayerMode::Client => "Join a running server",
    }
}

fn mode_icon(mode: MultiplayerMode) -> IconName {
    match mode {
        MultiplayerMode::Standalone => IconName::Gamepad,
        MultiplayerMode::ListenServer => IconName::Server,
        MultiplayerMode::DedicatedServer => IconName::Cpu,
        MultiplayerMode::Client => IconName::Network,
    }
}

/// Toolbar trigger label, e.g. `Listen · 3`.
pub fn summary(state: &PlaybackState) -> String {
    let m = &state.multiplayer;
    match m.mode {
        MultiplayerMode::Standalone => "Standalone".into(),
        MultiplayerMode::ListenServer => format!("Listen · {}", m.players),
        MultiplayerMode::DedicatedServer => format!("Dedicated · {}", m.players),
        MultiplayerMode::Client => "Client".into(),
    }
}

pub fn trigger_icon(state: &PlaybackState) -> IconName {
    mode_icon(state.multiplayer.mode)
}

/// Network-condition presets: label, one-way latency in ms, packet loss in %.
const NETWORK_PRESETS: [(&str, u16, u8); 4] = [
    ("None", 0, 0),
    ("Good", 30, 0),
    ("Typical", 80, 1),
    ("Poor", 200, 5),
];

/// Colours the sections share, copied out of the theme.
#[derive(Clone, Copy)]
struct Palette {
    card: Hsla,
    border: Hsla,
    fg: Hsla,
    muted: Hsla,
    primary: Hsla,
    hover: Hsla,
    /// Segmented-control track (`t.secondary`).
    track: Hsla,
    /// Selected segment and its hover (`t.secondary_hover`).
    track_selected: Hsla,
}

impl Palette {
    fn of(cx: &App) -> Self {
        let t = cx.theme();
        Self {
            card: t.sidebar.opacity(0.45),
            border: t.border,
            fg: t.foreground,
            muted: t.muted_foreground,
            primary: t.primary,
            hover: t.secondary,
            track: t.secondary,
            track_selected: t.secondary_hover,
        }
    }
}

/// A titled row of the body. Sections are separated by a top border instead of
/// boxed cards; `first` skips that border.
fn section(
    title: &'static str,
    note: impl Into<SharedString>,
    first: bool,
    p: Palette,
    content: impl IntoElement,
) -> Div {
    let mut s = v_flex()
        .gap_2()
        .py(px(12.))
        .child(
            h_flex()
                .justify_between()
                .items_baseline()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(title),
                )
                .child(div().text_xs().text_color(p.muted).child(note.into())),
        )
        .child(content);
    if !first {
        s = s.border_t_1().border_color(p.border);
    }
    s
}

/// A segmented control: one bordered track holding equal-width options.
fn segmented(
    id_prefix: &str,
    p: Palette,
    items: Vec<(SharedString, bool)>,
    on_pick: impl Fn(usize, &mut Window, &mut App) + 'static,
) -> Div {
    // Shared so each segment's click handler can hold its own reference.
    let on_pick = std::rc::Rc::new(on_pick);
    h_flex()
        .gap_0p5()
        .p(px(2.))
        .rounded_md()
        .border_1()
        .border_color(p.border)
        .bg(p.track)
        .children(items.into_iter().enumerate().map(|(i, (label, selected))| {
            let on_pick = on_pick.clone();
            let mut item = div()
                .id(SharedString::from(format!("{id_prefix}-{i}")))
                .flex_1()
                .py(px(4.))
                .rounded(px(5.))
                .cursor_pointer();
            item = if selected {
                item.bg(p.track_selected)
            } else {
                item.hover(|s| s.bg(p.track_selected))
            };
            item.child(
                div()
                    .text_center()
                    .text_sm()
                    .font_weight(if selected {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(if selected { p.fg } else { p.muted })
                    .child(label),
            )
            .on_click(move |_, window, cx| on_pick(i, window, cx))
        }))
}

/// The header subtitle: what the session will be, without repeating the mode name.
fn header_summary(m: &MultiplayerSettings) -> String {
    let conditions = match (m.latency_ms, m.packet_loss_pct) {
        (0, 0) => "ideal network".to_string(),
        (ms, 0) => format!("{ms} ms"),
        (ms, loss) => format!("{ms} ms, {loss}% loss"),
    };
    match m.mode {
        MultiplayerMode::Standalone => "Single player, no networking".into(),
        MultiplayerMode::Client => format!("{} Hz · {}", m.tick_rate_hz, conditions),
        _ => format!(
            "{} player{} · {} Hz · {}",
            m.players,
            if m.players == 1 { "" } else { "s" },
            m.tick_rate_hz,
            conditions,
        ),
    }
}

/// Label on the left, current value on the right.
fn value_row(label: &'static str, value: String, p: Palette) -> impl IntoElement {
    h_flex()
        .w_full()
        .justify_between()
        .text_xs()
        .child(div().text_color(p.muted).child(label))
        .child(
            div()
                .text_color(p.fg)
                .font_weight(FontWeight::SEMIBOLD)
                .child(value),
        )
}

/// A selectable card: the control the configurator uses for the Rust build mode.
fn choice(id: SharedString, selected: bool, p: Palette) -> Stateful<Div> {
    div()
        .id(id)
        .flex_1()
        .min_w_0()
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(if selected { p.primary } else { p.border })
        .bg(if selected {
            p.primary.opacity(0.09)
        } else {
            p.card.opacity(0.0)
        })
        .cursor_pointer()
        .hover(|s| s.bg(p.hover))
}

impl MultiplayerPanel {
    /// Move each slider to its setting when something else changed the setting
    /// (a preset, Reset). Dragging already agrees, so it is left alone.
    fn sync_sliders(&self, m: &MultiplayerSettings, window: &mut Window, cx: &mut Context<Self>) {
        let targets = [
            (&self.players, (m.players.max(1) - 1) as f32),
            (&self.latency, m.latency_ms as f32),
            (&self.packet_loss, m.packet_loss_pct as f32),
        ];
        for (slider, want) in targets {
            if (slider.read(cx).value().end() - want).abs() > 0.5 {
                slider.update(cx, |s, cx| s.set_value(want, window, cx));
            }
        }
    }
}

impl Render for MultiplayerPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let m = playback().get().multiplayer;
        self.sync_sliders(&m, window, cx);
        let p = Palette::of(cx);
        let networked = m.mode != MultiplayerMode::Standalone;

        // Header: the mode icon, what the session is, and Reset.
        let header = h_flex()
            .w_full()
            .items_center()
            .gap_2()
            .px(px(12.))
            .py(px(10.))
            .border_b_1()
            .border_color(p.border)
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(26.))
                    .h(px(26.))
                    .rounded(px(7.))
                    .border_1()
                    .border_color(p.border)
                    .bg(p.hover)
                    .child(
                        Icon::new(mode_icon(m.mode))
                            .size(tokens::ICON_BUTTON)
                            .text_color(p.fg),
                    ),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(mode_label(m.mode)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(p.muted)
                            .truncate()
                            .child(header_summary(&m)),
                    ),
            )
            .child(
                Button::new("net-reset")
                    .ghost()
                    .icon(IconName::Restart)
                    .tooltip("Back to Standalone with the default settings")
                    .on_click(|_, _, _| {
                        playback().update(|s| s.multiplayer = MultiplayerSettings::default())
                    }),
            );

        // Session type: a 2 x 2 grid of tiles; the blurb shows once, for the selected mode.
        let mode_tile = |mode: MultiplayerMode| {
            choice(
                SharedString::from(format!("net-mode-{mode:?}")),
                m.mode == mode,
                p,
            )
            .on_click(move |_, _, _| edit(|m| m.mode = mode))
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(
                        Icon::new(mode_icon(mode))
                            .size(tokens::ICON_BUTTON)
                            .text_color(p.muted),
                    )
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(mode_label(mode)),
                    ),
            )
        };
        let [standalone, listen, dedicated, client] = MultiplayerMode::ALL;
        let modes = v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .items_stretch()
                    .child(mode_tile(standalone))
                    .child(mode_tile(listen)),
            )
            .child(
                h_flex()
                    .gap_2()
                    .items_stretch()
                    .child(mode_tile(dedicated))
                    .child(mode_tile(client)),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(p.muted)
                    .child(mode_blurb(m.mode)),
            );

        // Players and windows. Hidden in Standalone; the count only applies to servers.
        let mut session = v_flex();
        if m.mode.has_player_count() {
            session = session.child(
                v_flex()
                    .gap_1()
                    .child(value_row("Player count", m.players.to_string(), p))
                    .child(Slider::new(&self.players)),
            );
        }
        session = session.child(
            h_flex()
                .justify_between()
                .items_center()
                .gap_3()
                .child(
                    v_flex()
                        .child(div().text_sm().child("Separate windows"))
                        .child(
                            div()
                                .text_xs()
                                .text_color(p.muted)
                                .child("Give each player its own window"),
                        ),
                )
                .child(
                    Switch::new("net-separate-windows")
                        .checked(m.separate_windows)
                        .on_click(|checked, _, _| edit(|m| m.separate_windows = *checked)),
                ),
        );

        // Simulated network: presets as a segmented control, then the two sliders they set.
        let preset_items: Vec<(SharedString, bool)> = NETWORK_PRESETS
            .iter()
            .map(|(label, ms, loss)| {
                (
                    SharedString::from(*label),
                    (m.latency_ms, m.packet_loss_pct) == (*ms, *loss),
                )
            })
            .collect();
        let conditions = v_flex()
            .gap_3()
            .child(segmented("net-preset", p, preset_items, move |i, _, _| {
                let (_, ms, loss) = NETWORK_PRESETS[i];
                edit(|m| {
                    m.latency_ms = ms;
                    m.packet_loss_pct = loss;
                });
            }))
            .child(
                v_flex()
                    .gap_1()
                    .child(value_row("Latency", format!("{} ms", m.latency_ms), p))
                    .child(Slider::new(&self.latency)),
            )
            .child(
                v_flex()
                    .gap_1()
                    .child(value_row(
                        "Packet loss",
                        format!("{}%", m.packet_loss_pct),
                        p,
                    ))
                    .child(Slider::new(&self.packet_loss)),
            );

        // Server tick rate.
        let tick_items: Vec<(SharedString, bool)> = TICK_RATES
            .iter()
            .map(|hz| {
                (
                    SharedString::from(format!("{hz} Hz")),
                    m.tick_rate_hz == *hz,
                )
            })
            .collect();
        let tick = segmented("net-tick", p, tick_items, move |i, _, _| {
            edit(|m| m.tick_rate_hz = TICK_RATES[i]);
        });

        // Sections: divider-separated rows. Standalone hides everything but the mode.
        let mut body = v_flex()
            .px(px(12.))
            .child(section("Session type", "", true, p, modes));
        if networked {
            body = body
                .child(section(
                    "Players",
                    format!("Max {MAX_PLAYERS}"),
                    false,
                    p,
                    session,
                ))
                .child(section(
                    "Network conditions",
                    "Simulated on every connection",
                    false,
                    p,
                    conditions,
                ))
                .child(section(
                    "Server tick rate",
                    "Simulation steps per second",
                    false,
                    p,
                    tick,
                ));
        }

        v_flex()
            .track_focus(&self.focus_handle)
            .w(px(380.))
            // Scrolls when the window is short; the header does not.
            .child(header)
            .child(
                div()
                    .id("net-panel")
                    .relative()
                    .overflow_hidden()
                    .child(
                        div()
                            .id("net-panel-scroll")
                            .max_h(px(560.))
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .child(body),
                    )
                    .child(Scrollbar::vertical(&self.scroll_state, &self.scroll)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(mode: MultiplayerMode, players: u8, ms: u16, loss: u8) -> MultiplayerSettings {
        MultiplayerSettings {
            mode,
            players,
            tick_rate_hz: 60,
            separate_windows: false,
            latency_ms: ms,
            packet_loss_pct: loss,
        }
    }

    #[::core::prelude::v1::test]
    fn the_header_summary_reads_naturally_for_each_mode() {
        use MultiplayerMode::*;
        assert_eq!(
            header_summary(&settings(Standalone, 4, 80, 2)),
            "Single player, no networking"
        );
        assert_eq!(
            header_summary(&settings(ListenServer, 3, 0, 0)),
            "3 players · 60 Hz · ideal network"
        );
        assert_eq!(
            header_summary(&settings(DedicatedServer, 1, 80, 0)),
            "1 player · 60 Hz · 80 ms"
        );
        assert_eq!(
            header_summary(&settings(Client, 2, 200, 5)),
            "60 Hz · 200 ms, 5% loss"
        );
    }

    #[::core::prelude::v1::test]
    fn every_preset_is_within_the_slider_ranges() {
        for (_, ms, loss) in NETWORK_PRESETS {
            assert!(ms <= 500 && loss <= 30);
        }
    }
}
