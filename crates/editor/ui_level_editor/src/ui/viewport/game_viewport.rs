//! Game viewport — a dock tab that runs the embedded game for Play-In-Editor.
//!
//! Unlike the editor's `HelioViewport` (which renders the *scene* for editing),
//! this panel hosts the running game, which lives on a thread of its own
//! (`game_thread`): the panel sends it input and reads how it is doing each
//! window frame (`pump`, without rendering the panel again). A scripts-only
//! game runs in the editor and draws into this panel's `WgpuSurface` from the
//! engine's render thread; a project with native code is a library whose
//! offscreen picture the game's thread copies into the surface. The panel
//! captures keyboard/mouse when clicked and releases on `Esc`, so the game —
//! not the editor — receives input while you play in this tab.
//!
//! The tab is created once at workspace init and self-manages off the shared
//! `play.pie` state set by `begin_pie`/`end_pie`: build → load → run → stop.
//!
//! **Not painted.** Behind another tab or in a minimized window the panel gets
//! no paint. A timer then does its part instead (`drive_unpainted`), so that
//! Stop and a game's quit don't wait for the tab to come back, and the game is
//! told to stop drawing. Only a screenshot request makes it draw
//! (`screenshot`).
//!
//! **Events panel.** The "Events" chip opens an overlay listing the
//! game's recently flushed events (frame, flush point, name, channel,
//! payload summary, subscribers on that channel) and the events with
//! global subscribers, from the game's event hub debug tap
//! (`PieHost::events_snapshot`, polled a few times a second). With no game in
//! the tab, it lists those of Play's game in a window of its own
//! (`window_game`).

mod drive;
mod frame_times;
mod game_thread;
mod inspecting;
#[cfg(test)]
mod input_tests;
mod playback;
mod pump;
mod running;
mod screenshot;

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use gpui::prelude::FluentBuilder as _;
use gpui::*;
use pulsar_pie_abi::{input_kind, InputEvent};
use rust_i18n::t;
use ui::{notification::Notification, ActiveTheme as _, ContextModal as _};

use crate::state::LevelEditorState;
use crate::ui::panel::window_game;

pub struct GameViewport {
    shared_state: Arc<parking_lot::RwLock<LevelEditorState>>,
    focus_handle: FocusHandle,
    surface: Option<WgpuSurfaceHandle>,
    game: Option<game_thread::GameThread>,
    /// Held while a game runs: hidden editor viewports give their video
    /// memory back.
    play_hold: Option<engine_backend::services::render_runtimes::PlayHold>,
    /// Since when a game about to load has waited for that memory.
    waiting_for_memory: Option<Instant>,
    /// What loaded the running game, to load it again on a new GPU device.
    loaded: Option<crate::state::PieStartRequest>,
    /// What the game still starting is started from, and whether it replaces
    /// a running one.
    loading: Option<crate::state::PieStartRequest>,
    was_running_before: bool,
    /// Frames published into the surface, and the display's refresh in
    /// millihertz (0: unknown).
    frames_published: Arc<AtomicU64>,
    display_refresh_millihertz: Arc<AtomicU32>,
    /// Whether this tab currently owns input (click to capture, Esc to release).
    captured: bool,
    /// Shift, Ctrl and Alt, left and right, as last forwarded to the game:
    /// GPUI reports them only as modifier changes, never as keys.
    modifiers_down: [bool; 6],
    /// The keys and mouse buttons the game was told are down.
    held: Vec<InputEvent>,
    /// A tool's timed input on its way into the game (`playback`).
    playback: Option<playback::Playback>,
    /// Where the panel was last painted, in window coordinates: pointer
    /// positions are fractions of it.
    bounds: std::rc::Rc<std::cell::Cell<Bounds<Pixels>>>,
    /// Track transitions for one-shot notifications.
    was_active: bool,
    /// The events overlay is open.
    events_open: bool,
    /// The game's last event hub snapshot.
    events: Option<pulsar_events::EventsSnapshot>,
    /// While no game runs, watches the shared play state for a reason to
    /// draw again (see [`Self::watch_while_idle`]).
    idle_watch: Option<Task<()>>,
    /// When the tab was last on screen with its game driven.
    last_painted: Instant,
    /// Whether the dock shows this tab, and the level editor's tab it is in.
    dock_tab_active: bool,
    editor_tab_active: bool,
    /// The window the per-frame pump is scheduled in (`pump`), if it is.
    pumping: Option<WindowId>,
    /// Published frames the window was last asked to composite.
    seen_published: u64,
    /// When the view was last rendered, and the window's size then.
    rendered_at: Instant,
    rendered_window_size: Option<Size<Pixels>>,
    /// What this Play measured.
    frame_times: frame_times::FrameTimes,
    /// Stands in for the pump while nothing paints the tab.
    _unpainted_driver: Task<()>,
}

/// How long the tab goes without a paint before the timer stands in.
const UNPAINTED_AFTER: std::time::Duration = std::time::Duration::from_millis(50);
/// How often the timer looks.
const UNPAINTED_POLL: std::time::Duration = std::time::Duration::from_millis(16);
/// How often the events overlay re-reads the game's event tap.
const EVENTS_POLL: std::time::Duration = std::time::Duration::from_millis(250);
/// Rows the events overlay shows.
const EVENTS_ROWS: usize = 24;
/// How often an idle tab checks for a start or stop request.
const IDLE_POLL: std::time::Duration = std::time::Duration::from_millis(100);

/// What the game shows of itself beside its events: its streaming cells, its
/// coordinate spaces.
fn debug_table(table: &pulsar_events::DebugTable, cx: &App) -> impl IntoElement {
    let muted = cx.theme().muted_foreground;
    let line = |cells: &[String]| {
        // The first column says which it is, and has the room for it.
        let cells = cells.iter().cloned().enumerate().map(|(column, text)| {
            div()
                .when_else(column == 0, |cell| cell.w_1_4(), |cell| cell.flex_1())
                .min_w_0()
                .truncate()
                .child(text)
        });
        div().flex().gap_2().text_xs().children(cells)
    };
    div()
        .flex()
        .flex_col()
        .py_1()
        .child(
            div()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .child(format!("{}: {}", table.title, table.summary)),
        )
        .child(line(&table.columns).text_color(muted))
        .children(table.rows.iter().map(|row| line(row)))
}

impl GameViewport {
    pub fn new(
        shared_state: Arc<parking_lot::RwLock<LevelEditorState>>,
        cx: &mut Context<Self>,
    ) -> Self {
        // Quitting the editor during Play ends the game as Stop does (its
        // scripts get `end_play`), not by ending the process under its thread.
        cx.on_app_quit(|this, _| {
            this.game = None;
            async {}
        })
        .detach();
        Self {
            shared_state,
            focus_handle: cx.focus_handle(),
            surface: None,
            game: None,
            play_hold: None,
            waiting_for_memory: None,
            loaded: None,
            loading: None,
            was_running_before: false,
            frames_published: Default::default(),
            display_refresh_millihertz: Default::default(),
            captured: false,
            modifiers_down: [false; 6],
            held: Vec::new(),
            playback: None,
            bounds: Default::default(),
            was_active: false,
            events_open: false,
            events: None,
            idle_watch: None,
            last_painted: Instant::now(),
            dock_tab_active: true,
            editor_tab_active: true,
            pumping: None,
            seen_published: 0,
            rendered_at: Instant::now(),
            rendered_window_size: None,
            frame_times: Default::default(),
            _unpainted_driver: cx.spawn(async move |this, cx| loop {
                cx.background_executor().timer(UNPAINTED_POLL).await;
                if this.update(cx, |this, _| this.drive_unpainted()).is_err() {
                    return;
                }
            }),
        }
    }

    /// While no game runs, nothing redraws this tab every frame. A start or
    /// stop request, and the build starting or ending, come from other
    /// threads through the shared play state, so check it a few times a
    /// second and redraw once it changed. Redrawing every frame instead
    /// re-rendered every view above the tab, 60 times a second.
    fn watch_while_idle(&self, cx: &mut Context<Self>) -> Task<()> {
        let shared = self.shared_state.clone();
        let events_open = self.events_open;
        let signature = move || {
            let state = shared.read();
            let pie = &state.play.pie;
            (
                pie.pending_start.is_some(),
                pie.stop_requested,
                pie.building,
                pie.active,
                // New events of a game in a window of its own.
                events_open.then(window_game::events_version).flatten(),
            )
        };
        let seen = signature();
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(IDLE_POLL).await;
            if signature() != seen {
                _ = this.update(cx, |_, cx| cx.notify());
                return;
            }
        })
    }

    /// Take the game's new events snapshot, if there is one.
    fn poll_events(&mut self) -> bool {
        let Some(game) = &mut self.game else {
            return false;
        };
        game.watch_events(self.events_open);
        let Some(events) = game.status().events.take() else {
            return false;
        };
        self.events = Some(events);
        true
    }

    fn events_overlay(&self, cx: &App) -> AnyElement {
        let theme = cx.theme();
        let row = |text: String| {
            div()
                .text_xs()
                .whitespace_nowrap()
                .overflow_hidden()
                .child(text)
        };
        let mut list = div().flex().flex_col().gap_0p5();
        match &self.events {
            None => {
                list = list.child(row(
                    "No event data (game not running, or built without the events tap).".into(),
                ));
            }
            Some(snapshot) => {
                list = list.child(row(format!(
                    "frame {} · {} queued · {} recent",
                    snapshot.frame,
                    snapshot.queued,
                    snapshot.recent.len()
                )));
                list = list.children(snapshot.tables.iter().map(|table| debug_table(table, cx)));
                for r in snapshot.recent.iter().rev().take(EVENTS_ROWS) {
                    list = list.child(row(format!(
                        "#{} f{} [{}] {} @ {} ({} subs) {}",
                        r.seq, r.frame, r.point, r.name, r.channel, r.subscribers, r.summary
                    )));
                }
                let listened: Vec<String> = snapshot
                    .events
                    .iter()
                    .filter(|e| e.global_subscribers > 0)
                    .map(|e| format!("{} ×{}", e.name, e.global_subscribers))
                    .collect();
                if !listened.is_empty() {
                    list = list.child(row(format!("global subscribers: {}", listened.join(", "))));
                }
            }
        }
        div()
            .id("game-events")
            .absolute()
            .top(px(36.0))
            .right(px(8.0))
            .w(px(640.0))
            .max_h(px(420.0))
            .overflow_y_scroll()
            .p_2()
            .rounded(px(4.0))
            .bg(gpui::rgba(0x000000c0))
            .text_color(theme.foreground)
            .child(list)
            .into_any_element()
    }

    fn forward(&mut self, ev: InputEvent) {
        if matches!(ev.kind, input_kind::KEY | input_kind::MOUSE_BUTTON) {
            self.held
                .retain(|held| (held.kind, held.button_or_key) != (ev.kind, ev.button_or_key));
            if ev.pressed != 0 {
                self.held.push(ev);
            }
        }
        if let Some(game) = &self.game {
            game.input(ev);
        }
    }

    /// Give the keyboard and the mouse back to the editor. What the player
    /// holds down is let go in the game, which hears nothing more of it.
    fn release(&mut self) {
        self.captured = false;
        self.let_go();
    }

    /// Let go, in the game, of every key and mouse button a person told it is
    /// down. What a tool's playback holds is let go by its end (`playback`),
    /// not by what the person does: an AI client works from another window.
    fn let_go(&mut self) {
        self.modifiers_down = [false; 6];
        let playback = self.playback.take();
        self.let_go_of(|held| !playback.as_ref().is_some_and(|p| p.holds(held)));
        self.playback = playback;
    }

    /// Let go, in the game, of the held keys and buttons `which` names.
    fn let_go_of(&mut self, which: impl Fn(&InputEvent) -> bool) {
        let released: Vec<InputEvent> = self.held.iter().filter(|h| which(h)).copied().collect();
        for held in released {
            self.forward(InputEvent { pressed: 0, ..held });
        }
    }

    /// `position` (window coordinates) as a fraction of the panel the game is
    /// shown in; the game scales it to its own render size.
    fn pointer_fraction(&self, position: Point<Pixels>) -> (f32, f32) {
        let bounds = self.bounds.get();
        let within = position - bounds.origin;
        (
            f32::from(within.x) / f32::from(bounds.size.width).max(1.0),
            f32::from(within.y) / f32::from(bounds.size.height).max(1.0),
        )
    }

    /// Tell the game where the pointer is.
    fn forward_pointer(&mut self, position: Point<Pixels>) {
        let (x, y) = self.pointer_fraction(position);
        self.forward(InputEvent {
            kind: input_kind::MOUSE_MOVE,
            x,
            y,
            button_or_key: 0,
            pressed: 0,
            delta: 0.0,
        });
    }

    /// Map a GPUI key name to the physical key code a standalone game window
    /// would report (`pulsar_events::keycodes`), so input mappings and
    /// scripts see the same key in Play-in-Editor. `u32::MAX` is a key the
    /// engine has no name for; the game ignores it.
    fn key_code(key: &str) -> u32 {
        pulsar_events::keycodes::code_for_gpui_name(key).map_or(u32::MAX, |code| code as u32)
    }

    /// The `button_or_key` of a mouse button, as `MouseButtonDown` numbers it.
    fn button_index(button: MouseButton) -> u32 {
        match button {
            MouseButton::Left => 0,
            MouseButton::Right => 1,
            MouseButton::Middle => 2,
            MouseButton::Navigate(NavigationDirection::Back) => 3,
            MouseButton::Navigate(NavigationDirection::Forward) => 4,
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key.as_str() == "escape" {
            if self.captured {
                self.release();
                cx.notify();
                cx.stop_propagation();
            }
            return;
        }
        if self.captured {
            // A held key repeats; the game hears one press, as in its own window.
            if !event.is_held {
                self.forward(InputEvent {
                    kind: input_kind::KEY,
                    x: 0.0,
                    y: 0.0,
                    button_or_key: Self::key_code(event.keystroke.key.as_str()),
                    pressed: 1,
                    delta: 0.0,
                });
            }
            // What it types, a held key's repeats included.
            for c in event
                .keystroke
                .key_char
                .iter()
                .flat_map(|typed| typed.chars())
            {
                self.forward(InputEvent {
                    kind: input_kind::TEXT,
                    x: 0.0,
                    y: 0.0,
                    button_or_key: u32::from(c),
                    pressed: 0,
                    delta: 0.0,
                });
            }
            cx.stop_propagation();
        }
    }

    /// Shift, Ctrl and Alt reach the game as the keys of the side they are on
    /// (`ShiftLeft` 60, `ShiftRight` 61, `ControlLeft` 55, `ControlRight` 56,
    /// `AltLeft` 50, `AltRight` 51), down and up, while the tab is captured.
    /// Where the window does not say the side, they are the left keys. AltGr
    /// is the right Alt, or Ctrl with it, as the system reports it.
    fn forward_modifiers(&mut self, modifiers: Modifiers, sides: Option<ModifierSides>) {
        let sides = sides.unwrap_or(ModifierSides {
            left: modifiers,
            right: Modifiers::default(),
        });
        let keys = [
            (sides.left.shift, 60u32),
            (sides.right.shift, 61u32),
            (sides.left.control, 55u32),
            (sides.right.control, 56u32),
            (sides.left.alt, 50u32),
            (sides.right.alt, 51u32),
        ];
        for (slot, (down, code)) in keys.into_iter().enumerate() {
            if self.modifiers_down[slot] != down {
                self.modifiers_down[slot] = down;
                self.forward(InputEvent {
                    kind: input_kind::KEY,
                    x: 0.0,
                    y: 0.0,
                    button_or_key: code,
                    pressed: u32::from(down),
                    delta: 0.0,
                });
            }
        }
    }

    fn on_modifiers_changed(
        &mut self,
        event: &ModifiersChangedEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.captured {
            self.forward_modifiers(event.modifiers, event.sides);
            cx.stop_propagation();
        }
    }

    fn on_key_up(&mut self, event: &KeyUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if self.captured {
            self.forward(InputEvent {
                kind: input_kind::KEY,
                x: 0.0,
                y: 0.0,
                button_or_key: Self::key_code(event.keystroke.key.as_str()),
                pressed: 0,
                delta: 0.0,
            });
            cx.stop_propagation();
        }
    }

    fn on_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Click captures input and focuses the panel for keyboard events. While
        // captured, all mouse/keyboard events are swallowed (stop_propagation)
        // and forwarded to the game so the editor does not also react.
        self.captured = true;
        self.focus_handle.focus(window, cx);
        // The press is where the pointer is, also when it has not moved
        // since the panel was captured.
        self.forward_pointer(event.position);
        let (x, y) = self.pointer_fraction(event.position);
        self.forward(InputEvent {
            kind: input_kind::MOUSE_BUTTON,
            x,
            y,
            button_or_key: Self::button_index(event.button),
            pressed: 1,
            delta: 0.0,
        });
        cx.stop_propagation();
        cx.notify();
    }

    fn on_mouse_up(&mut self, event: &MouseUpEvent, _window: &mut Window, cx: &mut Context<Self>) {
        if !self.captured {
            return;
        }
        self.button_up(event);
        cx.stop_propagation();
    }

    /// A button came up outside the panel. When it went down in the game, the
    /// game hears it; the rest of the editor does in any case.
    fn on_mouse_up_out(&mut self, event: &MouseUpEvent, _: &mut Window, _: &mut Context<Self>) {
        let button = Self::button_index(event.button);
        if self
            .held
            .iter()
            .any(|held| (held.kind, held.button_or_key) == (input_kind::MOUSE_BUTTON, button))
        {
            self.button_up(event);
        }
    }

    fn button_up(&mut self, event: &MouseUpEvent) {
        self.forward_pointer(event.position);
        let (x, y) = self.pointer_fraction(event.position);
        self.forward(InputEvent {
            kind: input_kind::MOUSE_BUTTON,
            x,
            y,
            button_or_key: Self::button_index(event.button),
            pressed: 0,
            delta: 0.0,
        });
    }

    fn on_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.captured {
            return;
        }
        self.forward_pointer(event.position);
        cx.stop_propagation();
    }

    fn on_scroll(
        &mut self,
        event: &ScrollWheelEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.captured {
            return;
        }
        let delta = match event.delta {
            ScrollDelta::Lines(v) => v.y,
            // About 40 pixels is a notch on a precision touchpad.
            ScrollDelta::Pixels(p) => f32::from(p.y) / 40.0,
        };
        self.forward(InputEvent {
            kind: input_kind::MOUSE_WHEEL,
            x: 0.0,
            y: 0.0,
            button_or_key: 0,
            pressed: 0,
            delta,
        });
        cx.stop_propagation();
    }

    /// The GPU device was lost (a driver reset, a removed GPU): everything on
    /// it is gone, the running game's renderer included. Stop the game and
    /// load it again once the window has a new device, the way a native hot
    /// reload swaps it: the world lives in the editor's store, and
    /// the guest re-binds its actors to the entities already there.
    fn restart_after_device_loss(&mut self) {
        tracing::warn!("PiE: GPU device lost; the game restarts on the new device");
        self.surface = None;
        self.end_playback("the GPU device was lost and the game restarts");
        let Some(mut game) = self.game.take() else {
            return;
        };
        game.stop();
        if let Some(loaded) = self.loading.take().or_else(|| self.loaded.take()) {
            crate::ui::panel::pie::restart_play(self.shared_state.clone(), loaded);
        }
    }

    /// Forward the game's script problems to the editor: the
    /// problems panel and the Blueprint editor hear them on the host bus.
    fn report_problems(&self, problems: Vec<pulsar_events::ScriptProblem>, paused: bool) {
        for problem in &problems {
            match problem.severity {
                pulsar_events::ProblemSeverity::Error => {
                    tracing::error!("Script error: {}", problem.summary())
                }
                pulsar_events::ProblemSeverity::Warning => {
                    tracing::warn!("Script warning: {}", problem.summary())
                }
            }
            pulsar_events::publish_script_problem(problem.clone());
        }
        if problems.is_empty() && self.shared_state.read().play.pie.paused == paused {
            return;
        }
        let mut st = self.shared_state.write();
        st.play.pie.paused = paused;
        st.play.pie.problems.extend(problems);
        let excess = st
            .play
            .pie
            .problems
            .len()
            .saturating_sub(crate::state::MAX_PIE_PROBLEMS);
        st.play.pie.problems.drain(..excess);
    }

    /// Notify once when the game runs. Build progress + failures are
    /// surfaced by the level-editor panel (which always exists); this panel only
    /// exists while a game is starting/running.
    fn poll_status(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let active = self
            .game
            .as_ref()
            .is_some_and(|game| matches!(game.status().stage, game_thread::Stage::Running { .. }));
        if active && !self.was_active {
            window.push_notification(
                Notification::success(t!("Notification.Title.PlayInEditor").to_string())
                    .message(t!("Notification.Message.GameRunning").to_string()),
                cx,
            );
        }
        self.was_active = active;
    }
}

impl EventEmitter<ui::dock::PanelEvent> for GameViewport {}

ui_common::panel_boilerplate!(GameViewport);

impl ui::dock::Panel for GameViewport {
    fn panel_name(&self) -> &'static str {
        "game-viewport"
    }

    fn title(&self, _window: &Window, _cx: &App) -> AnyElement {
        "Game".into_any_element()
    }

    fn set_active(&mut self, active: bool, _window: &mut Window, _cx: &mut App) {
        self.set_tab_active(false, active);
    }
}

impl GameViewport {
    /// Rebuild the surface after a device loss, and create it when missing.
    fn ensure_surface(&mut self, window: &mut Window) {
        let format = wgpu::TextureFormat::Rgba8UnormSrgb;
        if self
            .surface
            .as_ref()
            .is_some_and(WgpuSurfaceHandle::is_device_lost)
        {
            self.restart_after_device_loss();
        }
        if self.surface.is_none() {
            // Until the window has rebuilt on a new device after a loss, a new
            // surface is on the lost one too; the rebuild renders this again.
            // The game draws linear colour into an sRGB surface, as the editor
            // viewport does: composite it as such, or it shows too dark.
            self.surface = window
                .create_wgpu_surface_with_color_conversion(
                    1280,
                    720,
                    format,
                    SurfaceColorConversion::LinearToSrgb,
                )
                .filter(|surface| !surface.is_device_lost());
        }
    }

    /// Start, stop and check on the game, with the tab on screen.
    fn drive_surface(&mut self) {
        let Some(surface) = self.surface.clone() else {
            return;
        };
        let (w, h) = surface.size();
        self.drive(&surface, true, w, h);
        self.last_painted = Instant::now();
    }

    fn status_text(&self, running: bool) -> SharedString {
        let building = self.shared_state.read().play.pie.building;
        if running && self.loading.is_some() {
            "Starting game…".into()
        } else if running {
            let help = if self.captured {
                "Playing · Esc releases the mouse · F8 flies, and puts you down again"
            } else {
                "Click to control · Esc releases"
            };
            match self.frame_times.recent() {
                Some(recent) => format!("{help} · {}", recent.label()).into(),
                None => help.into(),
            }
        } else if building {
            "Building game…".into()
        } else {
            "Press Play to start the game".into()
        }
    }

    fn surface_element(&self) -> AnyElement {
        if let Some(ref s) = self.surface {
            wgpu_surface(s.clone())
                .absolute()
                .inset_0()
                .into_any_element()
        } else {
            div().absolute().inset_0().into_any_element()
        }
    }

    fn status_badge(status: SharedString, cx: &App) -> impl IntoElement {
        div()
            .absolute()
            .top_0()
            .left_0()
            .right(px(12.0))
            .bottom(px(12.0))
            .child(
                div()
                    .absolute()
                    .top_2()
                    .left_2()
                    .px_2()
                    .py_1()
                    .rounded(px(4.0))
                    .bg(gpui::rgba(0x000000a0))
                    .text_color(cx.theme().foreground)
                    .text_sm()
                    .child(status),
            )
    }

    fn events_toggle(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("pie-events-toggle")
            .absolute()
            .top_2()
            .right_2()
            .px_2()
            .py_1()
            .rounded(px(4.0))
            .bg(gpui::rgba(0x000000a0))
            .text_color(cx.theme().foreground)
            .text_sm()
            .cursor_pointer()
            .child(if self.events_open {
                "Events ▾"
            } else {
                "Events ▸"
            })
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.events_open = !this.events_open;
                    cx.stop_propagation();
                    cx.notify();
                }),
            )
    }
}

impl Render for GameViewport {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Someone clicked elsewhere: the keys go there now.
        if self.captured && !self.focus_handle.is_focused(window) {
            self.release();
        }
        // Another window is in front, and hears what is held come up. The
        // window renders again when it stops being the active one.
        if !self.held.is_empty() && !window.is_window_active() {
            self.let_go();
        }
        self.poll_status(window, cx);
        self.ensure_surface(window);
        if self.display_refresh_millihertz.load(Ordering::Relaxed) == 0 {
            if let Some(millihertz) =
                super::helio_viewport::HelioViewport::sample_display_refresh_millihertz(window, cx)
            {
                self.display_refresh_millihertz
                    .store(millihertz, Ordering::Relaxed);
            }
        }
        self.rendered(window);

        let running = self.game.is_some();
        // With none here, the events are a windowed game's.
        if !running && self.events_open {
            if let Some(events) = window_game::events() {
                self.events = Some(events);
            }
        }
        if running || self.has_play_request() {
            // The pump looks after the game every frame; this view is rendered
            // again only when what it shows changes.
            self.idle_watch = None;
            self.start_pump(window, cx);
        } else {
            self.idle_watch = Some(self.watch_while_idle(cx));
        }
        let status = self.status_text(running);
        let surface_el = self.surface_element();

        div()
            .track_focus(&self.focus_handle)
            // Captured, the game has the keys: the editor's shortcuts stay out.
            .key_context(
                if self.captured {
                    format!("GameViewport {}", crate::extend::GAME_CAPTURE)
                } else {
                    "GameViewport".to_string()
                }
                .as_str(),
            )
            .size_full()
            .relative()
            .bg(gpui::rgb(0x000000))
            .on_key_down(cx.listener(Self::on_key_down))
            .on_key_up(cx.listener(Self::on_key_up))
            .on_modifiers_changed(cx.listener(Self::on_modifiers_changed))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Right, cx.listener(Self::on_mouse_down))
            .on_mouse_down(MouseButton::Middle, cx.listener(Self::on_mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::on_mouse_up))
            .on_mouse_up(MouseButton::Right, cx.listener(Self::on_mouse_up))
            .on_mouse_up(MouseButton::Middle, cx.listener(Self::on_mouse_up))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::on_mouse_up_out))
            .on_mouse_up_out(MouseButton::Right, cx.listener(Self::on_mouse_up_out))
            .on_mouse_up_out(MouseButton::Middle, cx.listener(Self::on_mouse_up_out))
            .on_mouse_move(cx.listener(Self::on_mouse_move))
            .on_scroll_wheel(cx.listener(Self::on_scroll))
            .child(surface_el)
            .child({
                // Records the panel's bounds as it is laid out.
                let bounds = self.bounds.clone();
                canvas(move |painted, _, _| bounds.set(painted), |_, _, _, _| {})
                    .absolute()
                    .inset_0()
            })
            .child(Self::status_badge(status, cx))
            .child(self.events_toggle(cx))
            .when(self.events_open, |el| el.child(self.events_overlay(cx)))
    }
}

/// The editor setting `editor.debugger.pie_on_script_error`: `"pause"`
/// pauses Play-in-Editor on a script error, `"continue"` (the default) keeps
/// it running and only reports the error.
pub(crate) fn pause_on_script_error() -> bool {
    matches!(
        engine_state::settings::global_config().get(
            engine_state::settings::NS_EDITOR,
            "debugger",
            "pie_on_script_error",
        ),
        Ok(engine_state::settings::ConfigValue::String(ref value)) if value == "pause"
    )
}
