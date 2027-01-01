//! What something staging the game (a cutscene director, a tutorial) asks of
//! the rest of it: no gameplay input, no HUD, a subtitle, a loading screen,
//! slower or faster game time.
//!
//! One [`Presentation`] per world, on an entity of its own; the director takes
//! it with [`of`], and whoever honours it (the tick, the input runtime through
//! the tick, the UI) reads it with [`get`]. Neither side knows the other.
//!
//! Every request is held by a guard and ends when the guard is dropped, so a
//! director that goes away (stopped, skipped, its level left) leaves nothing
//! locked. Requests of several holders add up:
//!
//! * input is locked while any [`InputLock`] is held; the actions any holder
//!   lets through still arrive;
//! * the HUD is hidden while any [`HudHide`] is held;
//! * the newest [`SubtitleLine`] is the one shown;
//! * the newest [`LoadingScreenShown`] is the one shown, over the world and
//!   over the screen widgets it does not name;
//! * game time runs at the product of every [`TimeDilation`] and the game's own
//!   [factor](Presentation::set_game_time_scale), and stands still while the
//!   game is [paused](Presentation::set_game_paused).
//!
//! Game time is what the tick hands to systems, components, scripts and the
//! renderer's animation clock. A director that must not slow with it reads
//! [`Presentation::unscaled_delta_seconds`].

use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use pulsar_scenedb::{Entity, World};

/// The slowest game time runs: not quite stopped, so nothing that divides by a
/// frame's delta meets zero (pausing is the tick's own, and runs no tick).
pub const MIN_TIME_SCALE: f32 = 1.0e-4;
/// The fastest game time runs.
pub const MAX_TIME_SCALE: f32 = 100.0;
/// The part of each edge of the picture a subtitle keeps clear, unless it says
/// otherwise (the title-safe area of broadcast practice).
pub const DEFAULT_SAFE_AREA: f32 = 0.05;

/// One line of subtitles.
#[derive(Clone, Debug, PartialEq)]
pub struct Subtitle {
    pub text: String,
    /// Who says it; empty for no name.
    pub speaker: String,
    /// The part of each edge of the picture it keeps clear, 0 to 0.4.
    pub safe_area: f32,
}

impl Subtitle {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            speaker: String::new(),
            safe_area: DEFAULT_SAFE_AREA,
        }
    }

    pub fn said_by(mut self, speaker: impl Into<String>) -> Self {
        self.speaker = speaker.into();
        self
    }

    fn cleaned(mut self) -> Self {
        self.safe_area = if self.safe_area.is_finite() {
            self.safe_area.clamp(0.0, 0.4)
        } else {
            DEFAULT_SAFE_AREA
        };
        self
    }
}

/// A screen that covers the world while a level is on its way.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LoadingScreen {
    /// How much is loaded, 0 to 1.
    pub progress: f32,
    /// The objects whose screen widgets draw over it: a game's own loading
    /// screen. Every other screen widget is hidden while it shows.
    pub over: Vec<Entity>,
}

impl LoadingScreen {
    fn cleaned(mut self) -> Self {
        self.progress = if self.progress.is_finite() {
            self.progress.clamp(0.0, 1.0)
        } else {
            0.0
        };
        self
    }
}

#[derive(Default)]
struct State {
    next: u64,
    input: Vec<(u64, Vec<String>)>,
    hud: Vec<u64>,
    /// Oldest first.
    subtitles: Vec<(u64, Subtitle)>,
    subtitle_revision: u64,
    /// Oldest first.
    loading: Vec<(u64, LoadingScreen)>,
    loading_revision: u64,
    dilations: Vec<(u64, f32)>,
    unscaled_delta: f32,
    unscaled_elapsed: f64,
    game_paused: bool,
    /// `None` is 1.
    game_time_scale: Option<f32>,
}

impl State {
    fn id(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    fn drop_request(&mut self, id: u64) {
        self.input.retain(|(held, _)| *held != id);
        self.hud.retain(|held| *held != id);
        self.dilations.retain(|(held, _)| *held != id);
        if self.subtitles.iter().any(|(held, _)| *held == id) {
            self.subtitles.retain(|(held, _)| *held != id);
            self.subtitle_revision += 1;
        }
        if self.loading.iter().any(|(held, _)| *held == id) {
            self.loading.retain(|(held, _)| *held != id);
            self.loading_revision += 1;
        }
    }
}

type Shared = Mutex<State>;

fn lock(state: &Shared) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One request; withdrawn when dropped.
struct Request {
    id: u64,
    state: Weak<Shared>,
}

impl Request {
    fn with<R>(&self, change: impl FnOnce(&mut State, u64) -> R) -> Option<R> {
        let state = self.state.upgrade()?;
        let mut state = lock(&state);
        Some(change(&mut state, self.id))
    }
}

impl Drop for Request {
    fn drop(&mut self) {
        self.with(State::drop_request);
    }
}

/// Gameplay input is not read while this is held.
#[must_use = "input is free again as soon as this is dropped"]
pub struct InputLock {
    _request: Request,
}

/// The screen widgets are hidden while this is held, except those that say they
/// stay.
#[must_use = "the HUD is back as soon as this is dropped"]
pub struct HudHide {
    _request: Request,
}

/// A subtitle on screen while this is held.
#[must_use = "the subtitle goes as soon as this is dropped"]
pub struct SubtitleLine {
    request: Request,
}

impl SubtitleLine {
    /// Say something else. Saying the same again costs nothing.
    pub fn set(&self, subtitle: Subtitle) {
        let subtitle = subtitle.cleaned();
        self.request.with(|state, id| {
            if let Some((_, shown)) = state.subtitles.iter_mut().find(|(held, _)| *held == id) {
                if *shown != subtitle {
                    *shown = subtitle;
                    state.subtitle_revision += 1;
                }
            }
        });
    }
}

/// A loading screen covers the world while this is held.
#[must_use = "the loading screen goes as soon as this is dropped"]
pub struct LoadingScreenShown {
    request: Request,
}

impl LoadingScreenShown {
    /// Show another state. The same again costs nothing.
    pub fn set(&self, screen: LoadingScreen) {
        let screen = screen.cleaned();
        self.request.with(|state, id| {
            if let Some((_, shown)) = state.loading.iter_mut().find(|(held, _)| *held == id) {
                if *shown != screen {
                    *shown = screen;
                    state.loading_revision += 1;
                }
            }
        });
    }
}

/// Game time runs at this factor while this is held.
#[must_use = "game time is as before as soon as this is dropped"]
pub struct TimeDilation {
    request: Request,
}

impl TimeDilation {
    /// Change the factor: a ramp sets it every tick.
    pub fn set(&self, factor: f32) {
        let factor = factor_of(factor);
        self.request.with(|state, id| {
            if let Some((_, held)) = state.dilations.iter_mut().find(|(held, _)| *held == id) {
                *held = factor;
            }
        });
    }
}

fn factor_of(factor: f32) -> f32 {
    if factor.is_finite() {
        factor.clamp(MIN_TIME_SCALE, MAX_TIME_SCALE)
    } else {
        1.0
    }
}

/// A world's presentation requests. Clones are the same requests.
#[derive(Clone, Default)]
pub struct Presentation(Arc<Shared>);

impl Presentation {
    fn request(&self, add: impl FnOnce(&mut State, u64)) -> Request {
        let mut state = lock(&self.0);
        let id = state.id();
        add(&mut state, id);
        Request {
            id,
            state: Arc::downgrade(&self.0),
        }
    }

    /// Stop reading gameplay input, but for the actions named (their event
    /// names, `Skip`): those still arrive.
    pub fn lock_input(&self, passthrough: &[&str]) -> InputLock {
        let actions = passthrough.iter().map(|a| a.to_string()).collect();
        InputLock {
            _request: self.request(|state, id| state.input.push((id, actions))),
        }
    }

    pub fn hide_hud(&self) -> HudHide {
        HudHide {
            _request: self.request(|state, id| state.hud.push(id)),
        }
    }

    pub fn show_subtitle(&self, subtitle: Subtitle) -> SubtitleLine {
        let subtitle = subtitle.cleaned();
        SubtitleLine {
            request: self.request(|state, id| {
                state.subtitles.push((id, subtitle));
                state.subtitle_revision += 1;
            }),
        }
    }

    pub fn show_loading(&self, screen: LoadingScreen) -> LoadingScreenShown {
        let screen = screen.cleaned();
        LoadingScreenShown {
            request: self.request(|state, id| {
                state.loading.push((id, screen));
                state.loading_revision += 1;
            }),
        }
    }

    pub fn dilate_time(&self, factor: f32) -> TimeDilation {
        let factor = factor_of(factor);
        TimeDilation {
            request: self.request(|state, id| state.dilations.push((id, factor))),
        }
    }

    pub fn input_locked(&self) -> bool {
        !lock(&self.0).input.is_empty()
    }

    /// The actions that still arrive while input is locked, sorted; `None` while
    /// it is not locked.
    pub fn input_passthrough(&self) -> Option<Vec<String>> {
        let state = lock(&self.0);
        if state.input.is_empty() {
            return None;
        }
        let mut actions: Vec<String> = state.input.iter().flat_map(|(_, a)| a.clone()).collect();
        actions.sort_unstable();
        actions.dedup();
        Some(actions)
    }

    pub fn hud_hidden(&self) -> bool {
        !lock(&self.0).hud.is_empty()
    }

    /// Changes whenever [`subtitle`](Self::subtitle) may answer differently.
    pub fn subtitle_revision(&self) -> u64 {
        lock(&self.0).subtitle_revision
    }

    pub fn subtitle(&self) -> Option<Subtitle> {
        lock(&self.0).subtitles.last().map(|(_, s)| s.clone())
    }

    /// Changes whenever [`loading`](Self::loading) may answer differently.
    pub fn loading_revision(&self) -> u64 {
        lock(&self.0).loading_revision
    }

    pub fn loading(&self) -> Option<LoadingScreen> {
        lock(&self.0).loading.last().map(|(_, s)| s.clone())
    }

    /// The factor game time runs at.
    pub fn time_scale(&self) -> f32 {
        let state = lock(&self.0);
        let dilated: f32 = state.dilations.iter().map(|(_, f)| f).product();
        factor_of(dilated * state.game_time_scale.unwrap_or(1.0))
    }

    /// The factor the game set itself (`game::set_time_scale`), without what
    /// any [`TimeDilation`] adds.
    pub fn game_time_scale(&self) -> f32 {
        lock(&self.0).game_time_scale.unwrap_or(1.0)
    }

    /// Run game time at `factor`, limited to [`MIN_TIME_SCALE`] to
    /// [`MAX_TIME_SCALE`]; one that is not finite is 1. Not a guard: it holds
    /// until it is called again, a level ends or the session does.
    pub fn set_game_time_scale(&self, factor: f32) {
        lock(&self.0).game_time_scale = Some(factor_of(factor));
    }

    /// Whether the game has paused itself (`game::set_paused`). Ticks go on,
    /// with game time standing still: menus and saving work, and nothing that
    /// goes by game time moves.
    pub fn game_paused(&self) -> bool {
        lock(&self.0).game_paused
    }

    /// Pause or resume the game. Not a guard: it holds until it is called
    /// again, a level ends or the session does.
    pub fn set_game_paused(&self, paused: bool) {
        lock(&self.0).game_paused = paused;
    }

    /// What the last tick took, before dilation.
    pub fn unscaled_delta_seconds(&self) -> f32 {
        lock(&self.0).unscaled_delta
    }

    /// The sum of every tick's time before dilation.
    pub fn unscaled_elapsed_seconds(&self) -> f64 {
        lock(&self.0).unscaled_elapsed
    }

    /// The tick's: a tick of `delta` undilated seconds begins.
    pub fn advance_unscaled(&self, delta: f32) {
        let mut state = lock(&self.0);
        state.unscaled_delta = delta;
        state.unscaled_elapsed += f64::from(delta);
    }

    /// Withdraw every request (the session ended); their guards are then inert.
    pub fn reset(&self) {
        let mut state = lock(&self.0);
        state.input.clear();
        state.hud.clear();
        state.dilations.clear();
        state.game_paused = false;
        state.game_time_scale = None;
        state.subtitles.clear();
        state.subtitle_revision += 1;
        state.loading.clear();
        state.loading_revision += 1;
    }
}

/// `world`'s presentation, if anything made it yet.
pub fn get(world: &World) -> Option<Presentation> {
    world
        .query::<&Presentation>()
        .next()
        .map(|(_, presentation)| presentation.clone())
}

/// `world`'s presentation, made on first use.
pub fn of(world: &mut World) -> Presentation {
    if let Some(presentation) = get(world) {
        return presentation;
    }
    let presentation = Presentation::default();
    let entity = world.spawn();
    world.insert(entity, presentation.clone());
    presentation
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_world_has_one() {
        let mut world = World::new();
        assert!(get(&world).is_none());
        let lock = of(&mut world).lock_input(&[]);
        assert!(get(&world).unwrap().input_locked());
        assert_eq!(world.query::<&Presentation>().count(), 1);
        drop(lock);
        assert!(!of(&mut world).input_locked());
    }

    #[test]
    fn input_stays_locked_until_the_last_holder_and_lets_the_named_actions_by() {
        let p = Presentation::default();
        let scene = p.lock_input(&["Skip"]);
        let nested = p.lock_input(&["Pause", "Skip"]);
        assert_eq!(p.input_passthrough().unwrap(), ["Pause", "Skip"]);
        drop(nested);
        assert_eq!(p.input_passthrough().unwrap(), ["Skip"]);
        drop(scene);
        assert_eq!(p.input_passthrough(), None);
    }

    #[test]
    fn hud_is_counted() {
        let p = Presentation::default();
        let a = p.hide_hud();
        let b = p.hide_hud();
        drop(a);
        assert!(p.hud_hidden());
        drop(b);
        assert!(!p.hud_hidden());
    }

    #[test]
    fn dilations_multiply_and_are_bounded() {
        let p = Presentation::default();
        assert_eq!(p.time_scale(), 1.0);
        let slow = p.dilate_time(0.5);
        let slower = p.dilate_time(0.5);
        assert_eq!(p.time_scale(), 0.25);
        slower.set(0.0);
        assert_eq!(p.time_scale(), MIN_TIME_SCALE);
        slower.set(f32::NAN);
        assert_eq!(p.time_scale(), 0.5);
        drop(slow);
        drop(slower);
        assert_eq!(p.time_scale(), 1.0);
    }

    #[test]
    fn the_games_own_factor_multiplies_with_dilations_until_reset() {
        let p = Presentation::default();
        let _slow = p.dilate_time(0.5);
        p.set_game_time_scale(0.5);
        assert_eq!((p.time_scale(), p.game_time_scale()), (0.25, 0.5));
        for (asked, held) in [
            (-2.0, MIN_TIME_SCALE),
            (0.0, MIN_TIME_SCALE),
            (1.0e9, MAX_TIME_SCALE),
            (f32::NAN, 1.0),
            (f32::INFINITY, 1.0),
            (f32::NEG_INFINITY, 1.0),
        ] {
            p.set_game_time_scale(asked);
            assert_eq!(p.game_time_scale(), held, "{asked}");
        }
        p.set_game_time_scale(3.0);
        p.reset();
        assert_eq!((p.time_scale(), p.game_time_scale()), (1.0, 1.0));
    }

    #[test]
    fn the_newest_subtitle_shows_and_only_changes_move_the_revision() {
        let p = Presentation::default();
        let first = p.show_subtitle(Subtitle::new("one").said_by("Ada"));
        let second = p.show_subtitle(Subtitle::new("two"));
        assert_eq!(p.subtitle().unwrap().text, "two");
        let at = p.subtitle_revision();
        second.set(Subtitle::new("two"));
        assert_eq!(p.subtitle_revision(), at);
        drop(second);
        assert_eq!(p.subtitle().unwrap().speaker, "Ada");
        assert!(p.subtitle_revision() > at);
        p.reset();
        assert!(p.subtitle().is_none());
        first.set(Subtitle::new("late"));
        assert!(p.subtitle().is_none());
    }

    #[test]
    fn a_loading_screen_shows_while_it_is_held_and_only_changes_move_the_revision() {
        let p = Presentation::default();
        let at = |progress| LoadingScreen {
            progress,
            over: Vec::new(),
        };
        let screen = p.show_loading(at(-1.0));
        assert_eq!(p.loading(), Some(at(0.0)));
        screen.set(at(0.5));
        let seen = p.loading_revision();
        screen.set(at(0.5));
        assert_eq!(p.loading_revision(), seen);
        screen.set(at(f32::NAN));
        assert_eq!(p.loading(), Some(at(0.0)));
        drop(screen);
        assert_eq!(p.loading(), None);
        assert!(p.loading_revision() > seen);
    }
}
