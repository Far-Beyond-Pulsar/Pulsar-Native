//! What the running game asks of its host (the window, Play-in-Editor, the
//! headless runner), and what the host needs to know about the level.
//!
//! The tick loop runs on its own thread in the windowed game, so the host
//! reads this shared state instead of the loop: clone [`GameControl`] before
//! the loop moves to its thread (`TickLoop::control`). Scripts reach it
//! through the `game::` natives (`scripting::game_natives`), applied by the
//! tick loop after the script phase.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use engine_backend::scene::EditorCamera;
use glam::DVec3;

mod window_options;
pub use window_options::{Display, WindowMode, WindowRequest, WindowState};

/// Who the player's devices belong to.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InputMode {
    /// Gameplay: a click captures the cursor (unless the game keeps it free,
    /// [`GameControl::set_cursor_free`]), and gameplay input (look, move,
    /// actions, the free camera) is read.
    #[default]
    Game,
    /// A menu: the cursor is shown and free, a click does not capture it,
    /// gameplay input is not read, and widgets get the pointer. Scripts still
    /// hear raw key events (a menu's Escape).
    Ui,
}

impl InputMode {
    /// `Game` or `UI`, in any case; `None` for anything else.
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() {
            "game" => Some(Self::Game),
            "ui" => Some(Self::Ui),
            _ => None,
        }
    }
}

/// One request of a script to the host, applied after the script phase.
#[derive(Clone, derive_more::Debug, PartialEq, Eq)]
pub enum HostRequest {
    /// Switch to this level (project-relative).
    LoadLevel(String),
    SetInputMode(InputMode),
    /// Make the player a spectator, or end it ([`GameControl::set_spectating`]).
    SetSpectating(bool),
    /// Whether a click leaves the cursor free ([`GameControl::set_cursor_free`]).
    SetCursorFree(bool),
    /// Hold the cursor where it is, hidden, or let it go
    /// ([`GameControl::set_cursor_held`]).
    SetCursorHeld(bool),
    /// Draw at most this many frames a second; 0 for no cap.
    SetFrameRateCap(u32),
    /// Keep the player's graphics options ([`GameControl::save_graphics`]),
    /// after the requests made before it: a frame rate cap set just before is
    /// part of what is kept.
    SaveGraphicsOptions,
    /// Save the game to this slot.
    SaveGame(String),
    /// Save the game to this slot every so many seconds; 0 stops it.
    Autosave {
        slot: String,
        seconds: u32,
    },
    /// Load the game saved in this slot.
    LoadGame(String),
    /// Delete the save in this slot.
    DeleteSave(String),
    /// End the level's match as won (`true`) or lost, for a Rust class;
    /// scripts do this through their driver.
    EndMatch(bool),
    /// Forget how the player left this level.
    ForgetLevel(String),
    /// Forget how the player left every level.
    ForgetLevels,
    /// Load the level being played again, from its file.
    RestartLevel,
    /// Host a multiplayer session (`TickLoop::host_session`).
    HostSession {
        port: u16,
        #[debug(skip)]
        password: String,
        level: String,
    },
    /// Join the server at `address` (`TickLoop::join_session`).
    JoinSession {
        address: String,
        #[debug(skip)]
        password: String,
    },
    /// End the session and go on alone in this level.
    LeaveSession(String),
    /// Have a player leave (`TickLoop::remove_player`).
    RemovePlayer {
        player: i64,
        reason: String,
        for_good: bool,
    },
    /// Let the player with this identity in again.
    AllowPlayer(String),
    /// Look for games to join (`TickLoop::find_sessions`).
    FindSessions,
    /// Ask the server at an address what it is (`TickLoop::ask_server`).
    AskServer(String),
    /// Let the player choose whom to invite (`TickLoop::invite_friends`).
    InviteFriends,
    /// End the game.
    Quit,
}

/// What happened to a level, for the host to follow.
#[derive(Clone, Debug)]
pub enum LevelEvent {
    /// The old level (if any) ended and `level` is being hydrated. Its render
    /// pipeline is selected (`pipelines::level_pipeline`).
    Begun { level: String },
    /// `level` is in the world and gameplay ticks again.
    Loaded {
        level: String,
        /// The editor camera saved in the file: where a free camera starts.
        editor_camera: Option<EditorCamera>,
    },
    /// `level` could not be loaded.
    Failed { level: String, error: String },
}

/// Level events kept for a host that is not reading them (a headless run).
const MAX_KEPT_EVENTS: usize = 64;

/// What the game's window shows of the world, for who waits for it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Picture {
    /// The frames told of so far.
    pub(crate) frames: u64,
    /// The render pipeline is not there yet: nothing of the world, nor of the
    /// game's interface, is drawn.
    pub(crate) is_building: bool,
    /// The renderer still has to finish what the last frame shows.
    pub(crate) is_settling: bool,
}

/// The view a spectator starts from: where the player looked from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpectatorStart {
    pub position: DVec3,
    pub forward: glam::Vec3,
    pub coordinate_space: Option<u32>,
}

#[derive(Default)]
struct State {
    input_mode: AtomicU8,
    cursor_free: AtomicBool,
    cursor_held: AtomicBool,
    quit: AtomicBool,
    /// Set by a signal to the process, for a game that is a program of its own.
    told_to_stop: std::sync::OnceLock<Arc<AtomicBool>>,
    in_background: AtomicBool,
    ejected: AtomicBool,
    spectating: AtomicBool,
    /// Where the view was when spectating began, until the host takes it.
    spectator_start: Mutex<Option<SpectatorStart>>,
    input_locked: AtomicBool,
    /// Bits of the game time's factor, `^` 1.0's: zero is undilated.
    time_scale: AtomicU32,
    /// Bits of how much of the level on its way is loaded, `^` 1.0's: zero is
    /// all of it, with nothing on its way.
    load_progress: AtomicU32,
    is_loading: AtomicBool,
    picture: Mutex<Option<Picture>>,
    landing: Mutex<Option<DVec3>>,
    /// 0: the game has not set a cap; else the cap plus one.
    frame_rate_cap: AtomicU64,
    window: window_options::WindowOptions,
    graphics: Mutex<crate::player_graphics::PlayerGraphics>,
    levels: Mutex<VecDeque<LevelEvent>>,
    /// What a Rust class asked of the host; scripts ask through their driver.
    asked: Mutex<Vec<HostRequest>>,
}

fn lock<T>(state: &Mutex<T>) -> MutexGuard<'_, T> {
    state
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The shared state; see the module doc.
#[derive(Clone, Default)]
pub struct GameControl(Arc<State>);

impl GameControl {
    /// Have the tick loop do `request` after the script phase, as it does
    /// what scripts ask.
    pub(crate) fn ask(&self, request: HostRequest) {
        lock(&self.0.asked).push(request);
    }

    pub(crate) fn take_asked(&self) -> Vec<HostRequest> {
        std::mem::take(&mut *lock(&self.0.asked))
    }

    pub(crate) fn player_graphics(&self) -> MutexGuard<'_, crate::player_graphics::PlayerGraphics> {
        lock(&self.0.graphics)
    }

    pub fn input_mode(&self) -> InputMode {
        match self.0.input_mode.load(Ordering::SeqCst) {
            0 => InputMode::Game,
            _ => InputMode::Ui,
        }
    }

    pub fn set_input_mode(&self, mode: InputMode) {
        self.0
            .input_mode
            .store(u8::from(mode == InputMode::Ui), Ordering::SeqCst);
    }

    /// Whether something staging the game holds its input
    /// (`presentation::Presentation::lock_input`): the hosts' free cameras and
    /// late look stand still.
    pub fn input_locked(&self) -> bool {
        self.0.input_locked.load(Ordering::SeqCst)
    }

    pub(crate) fn set_input_locked(&self, locked: bool) {
        self.0.input_locked.store(locked, Ordering::SeqCst);
    }

    /// The factor game time ran at in the last tick, for a host that advances
    /// the renderer's clock by wall time.
    pub fn time_scale(&self) -> f32 {
        f32::from_bits(self.0.time_scale.load(Ordering::SeqCst) ^ 1.0f32.to_bits())
    }

    pub(crate) fn set_time_scale(&self, scale: f32) {
        self.0
            .time_scale
            .store(scale.to_bits() ^ 1.0f32.to_bits(), Ordering::SeqCst);
    }

    /// How much of the level that was asked for is loaded, 0 to 1; 1 while
    /// none is on its way.
    pub fn load_progress(&self) -> f32 {
        f32::from_bits(self.0.load_progress.load(Ordering::SeqCst) ^ 1.0f32.to_bits())
    }

    /// Whether a level that was asked for is on its way, also while the one
    /// before it is still played.
    pub fn is_loading(&self) -> bool {
        self.0.is_loading.load(Ordering::SeqCst)
    }

    /// `None`: no level is on its way.
    pub(crate) fn set_load_progress(&self, progress: Option<f32>) {
        let bits = progress.unwrap_or(1.0).to_bits() ^ 1.0f32.to_bits();
        self.0.load_progress.store(bits, Ordering::SeqCst);
        self.0
            .is_loading
            .store(progress.is_some(), Ordering::SeqCst);
    }

    /// What the window shows; `None` in a host that does not tell.
    pub(crate) fn picture(&self) -> Option<Picture> {
        *self.lock_picture()
    }

    /// The host draws the game in a window and tells of its frames
    /// ([`Self::tell_picture`]) while a level is on its way. There is none yet.
    #[cfg(any(feature = "client", test))]
    pub(crate) fn will_tell_picture(&self) {
        *self.lock_picture() = Some(Picture {
            is_building: true,
            ..Default::default()
        });
    }

    /// The window drew a frame.
    #[cfg(any(feature = "client", test))]
    pub(crate) fn tell_picture(&self, is_building: bool, is_settling: bool) {
        let mut picture = self.lock_picture();
        let frames = picture.map_or(0, |picture| picture.frames) + 1;
        *picture = Some(Picture {
            frames,
            is_building,
            is_settling,
        });
    }

    fn lock_picture(&self) -> std::sync::MutexGuard<'_, Option<Picture>> {
        self.0
            .picture
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Whether a click in [`InputMode::Game`] leaves the cursor alone.
    pub fn cursor_free(&self) -> bool {
        self.0.cursor_free.load(Ordering::SeqCst)
    }

    /// For a game whose player points with the mouse: gameplay input stays on,
    /// and a click neither hides nor captures the cursor. A captured cursor is
    /// let go.
    pub fn set_cursor_free(&self, free: bool) {
        self.0.cursor_free.store(free, Ordering::SeqCst);
    }

    /// Whether the game asked to hold the cursor. The window drops the request
    /// when its focus changes or the cursor is let go another way (Escape, a
    /// menu, a level load).
    pub fn cursor_held(&self) -> bool {
        self.0.cursor_held.load(Ordering::SeqCst)
    }

    /// For the length of a drag: hide the cursor and hold it where it is, so
    /// it is in the same place afterwards. `MouseMoved` goes on with `dx` and
    /// `dy`.
    pub fn set_cursor_held(&self, held: bool) {
        self.0.cursor_held.store(held, Ordering::SeqCst);
    }

    /// The frame rate cap the game set at run time (0: no cap), or `None`
    /// while the project's setting (`graphics.frame_rate_cap`) applies.
    pub fn frame_rate_cap(&self) -> Option<u32> {
        let stored = self.0.frame_rate_cap.load(Ordering::SeqCst);
        stored.checked_sub(1).map(|fps| fps as u32)
    }

    /// Cap a standalone game's frame rate (0: no cap), over the project's
    /// setting.
    pub fn set_frame_rate_cap(&self, fps: u32) {
        self.0
            .frame_rate_cap
            .store(u64::from(fps) + 1, Ordering::SeqCst);
    }

    /// Whether the game asked to end.
    pub fn quit_requested(&self) -> bool {
        self.0.quit.load(Ordering::SeqCst)
            || (self.0.told_to_stop.get()).is_some_and(|stop| stop.load(Ordering::SeqCst))
    }

    /// End the game, as [`request_quit`](Self::request_quit) does, when the
    /// process is told to stop (Ctrl+C, a terminate signal). Only for a game
    /// that is the whole program, not one inside an editor.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn quit_on_stop_signals(&self) {
        self.0.told_to_stop.get_or_init(crate::stop_signal::watch);
    }

    pub fn request_quit(&self) {
        self.0.quit.store(true, Ordering::SeqCst);
    }

    /// Whether the system put the game in the background: its loop simulates
    /// nothing until it is back.
    pub fn in_background(&self) -> bool {
        self.0.in_background.load(Ordering::SeqCst)
    }

    #[cfg(feature = "client")]
    pub(crate) fn set_in_background(&self, in_background: bool) {
        self.0.in_background.store(in_background, Ordering::SeqCst);
    }

    /// Whether the player at this machine left their character to fly the free
    /// camera (Play-in-Editor's F8). The character stays where it is and hears
    /// no device.
    pub fn is_ejected(&self) -> bool {
        self.0.ejected.load(Ordering::SeqCst) || self.is_spectating()
    }

    /// Whether the game made the player here a spectator
    /// (`game::set_spectating`): the free camera is the view and the character
    /// hears no device, as when ejected, and nothing moves the character.
    pub fn is_spectating(&self) -> bool {
        self.0.spectating.load(Ordering::SeqCst)
    }

    /// Start spectating from `start` (`None`: where the free camera is), or,
    /// with `on` false, look through the character again.
    pub fn set_spectating(&self, on: bool, start: Option<SpectatorStart>) {
        if self.0.spectating.swap(on, Ordering::SeqCst) != on {
            *lock(&self.0.spectator_start) = start.filter(|_| on);
        }
    }

    /// Where the free camera goes to start spectating, once.
    pub fn take_spectator_start(&self) -> Option<SpectatorStart> {
        lock(&self.0.spectator_start).take()
    }

    pub fn set_ejected(&self, ejected: bool) {
        self.0.ejected.store(ejected, Ordering::SeqCst);
    }

    /// Back into the character, which the next tick puts at `position`.
    pub fn land(&self, position: DVec3) {
        *lock(&self.0.landing) = Some(position);
        self.set_ejected(false);
    }

    pub(crate) fn take_landing(&self) -> Option<DVec3> {
        lock(&self.0.landing).take()
    }

    fn levels(&self) -> MutexGuard<'_, VecDeque<LevelEvent>> {
        lock(&self.0.levels)
    }

    pub(crate) fn publish_level(&self, event: LevelEvent) {
        let mut levels = self.levels();
        if levels.len() >= MAX_KEPT_EVENTS {
            levels.pop_front();
        }
        levels.push_back(event);
    }

    /// The level events since the last call, in order (one reader: the host).
    pub fn take_level_events(&self) -> Vec<LevelEvent> {
        self.levels().drain(..).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_modes_parse_in_any_case() {
        assert_eq!(InputMode::parse("UI"), Some(InputMode::Ui));
        assert_eq!(InputMode::parse(" game "), Some(InputMode::Game));
        assert_eq!(InputMode::parse("menu"), None);
    }

    #[test]
    fn the_cursor_is_captured_and_not_held_until_the_game_says_otherwise() {
        let control = GameControl::default();
        assert!(!control.cursor_free() && !control.cursor_held());
        control.set_cursor_free(true);
        control.set_cursor_held(true);
        assert!(control.cursor_free() && control.cursor_held());
        control.set_cursor_held(false);
        assert!(control.cursor_free() && !control.cursor_held());
    }

    #[test]
    fn spectating_flies_from_the_view_and_ends_without_moving_the_character() {
        let control = GameControl::default();
        let start = SpectatorStart {
            position: DVec3::Y,
            forward: glam::Vec3::X,
            coordinate_space: None,
        };
        control.set_spectating(true, Some(start));
        assert!(control.is_spectating() && control.is_ejected());
        assert_eq!(control.take_spectator_start(), Some(start));
        // Asked again, the camera stays where the player flew it.
        control.set_spectating(true, Some(start));
        assert_eq!(control.take_spectator_start(), None);
        control.set_spectating(false, None);
        assert!(!control.is_spectating() && !control.is_ejected());
        assert_eq!(control.take_landing(), None);
    }

    #[test]
    fn a_cap_of_zero_set_at_run_time_is_not_the_projects_setting() {
        let control = GameControl::default();
        assert_eq!(control.frame_rate_cap(), None);
        control.set_frame_rate_cap(0);
        assert_eq!(control.frame_rate_cap(), Some(0));
        control.set_frame_rate_cap(60);
        assert_eq!(control.frame_rate_cap(), Some(60));
    }

    #[test]
    fn landing_ends_the_flight_and_is_taken_once() {
        let control = GameControl::default();
        control.set_ejected(true);
        assert!(control.is_ejected() && control.take_landing().is_none());
        control.land(DVec3::X);
        assert!(!control.is_ejected());
        assert_eq!(control.take_landing(), Some(DVec3::X));
        assert_eq!(control.take_landing(), None);
    }
}

#[cfg(test)]
mod secret_tests {
    use super::HostRequest;

    #[test]
    fn a_logged_request_has_no_password() {
        let requests = [
            HostRequest::HostSession {
                port: 7000,
                password: "let-me-in".into(),
                level: "arena".into(),
            },
            HostRequest::JoinSession {
                address: "localhost:7000".into(),
                password: "let-me-in".into(),
            },
        ];
        let printed = format!("{requests:?}");
        assert!(!printed.contains("let-me-in"), "{printed}");
        assert!(printed.contains("arena"), "{printed}");
    }
}
