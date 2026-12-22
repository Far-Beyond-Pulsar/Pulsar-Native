//! How often a visible runtime draws: the one place the editor's viewport
//! frame policy lives.
//!
//! A viewport that draws at the display's rate whatever is happening spends
//! the GPU on frames nobody looks at (a level viewport at 146 Hz held about 70
//! percent of the GPU while the editor sat in the background). The policy
//! below is what another engine's "use less CPU when in background" and Unity's
//! on-demand editor repaint do, decided once for every runtime the service
//! draws instead of per viewport:
//!
//! | Window | Last frame | Draws |
//! |---|---|---|
//! | minimized, or the tab hidden | | nothing (the runtime sleeps: no frame, no timer) |
//! | not focused | any | at `viewport.unfocused_fps` (default 8; 0 pauses it) |
//! | focused | [`FrameKind::Interactive`] (the user, an edit, content streaming in, the temporal resolve settling) | at the output's pace |
//! | focused | [`FrameKind::Ambient`] (only content that moves on its own: wind, water, particles) | at `viewport.ambient_fps` (default 15; 0 keeps the output's pace: free-run) |
//! | focused | [`FrameKind::Idle`] (nothing changed: the renderer skipped the frame) | a cheap poll for the next change |
//!
//! The renderer says what a frame was ([`FrameKind`]): it already knows, from
//! the scene's revision, the camera, the editor's pending commands and the
//! temporal resolve, whether it has anything new to draw. Every transition
//! wakes the scheduler, so a viewport that gains focus draws on its next
//! pass with its renderer and pipelines as they were: nothing is rebuilt.
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// What the last frame a runtime drew was for (what the renderer's activity
/// detection decided).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameKind {
    /// The user or the scene changed something, content is streaming in, or
    /// the temporal resolve is still settling.
    Interactive,
    /// Nothing changed but content that moves on its own.
    Ambient,
    /// Nothing changed: the renderer drew nothing.
    Idle,
}

impl FrameKind {
    pub(super) fn to_bits(self) -> u8 {
        match self {
            Self::Interactive => 0,
            Self::Ambient => 1,
            Self::Idle => 2,
        }
    }

    pub(super) fn from_bits(bits: u8) -> Self {
        match bits {
            1 => Self::Ambient,
            2 => Self::Idle,
            _ => Self::Interactive,
        }
    }
}

/// Where the window showing a runtime's output stands: told by the owner
/// ([`RuntimeHandle::set_presence`](super::RuntimeHandle::set_presence)).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Presence {
    /// The window has the operating system's input focus.
    pub focused: bool,
    /// The window is minimized.
    pub minimized: bool,
}

impl Default for Presence {
    fn default() -> Self {
        Self {
            focused: true,
            minimized: false,
        }
    }
}

impl Presence {
    pub(super) fn to_bits(self) -> u8 {
        u8::from(self.focused) | (u8::from(self.minimized) << 1)
    }

    pub(super) fn from_bits(bits: u8) -> Self {
        Self {
            focused: bits & 1 != 0,
            minimized: bits & 2 != 0,
        }
    }
}

/// The settings the policy reads (`editor.viewport`), live.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PacingPolicy {
    /// Whether a window that is not focused draws slower (`unfocused_fps`).
    /// Off: it is paced like a focused one, which is what watching a second
    /// editor beside the one being used (shared editing) needs.
    pub reduce_unfocused: bool,
    /// Frames a second for a visible viewport of a window that is not
    /// focused. 0 pauses it until the window is focused again.
    pub unfocused_fps: f32,
    /// Frames a second when only content that moves on its own changes. 0
    /// keeps the output's pace (the viewport free-runs).
    pub ambient_fps: f32,
    /// Seconds a tab (a [`UpdateMode::WhenVisible`](super::UpdateMode)
    /// runtime) may stay hidden before its renderer's GPU resources are freed;
    /// they are built again when it is shown. 0 never frees them, and then a
    /// hidden tab still builds at once.
    pub hidden_release_secs: f32,
}

impl Default for PacingPolicy {
    fn default() -> Self {
        Self {
            reduce_unfocused: true,
            unfocused_fps: 8.0,
            ambient_fps: 15.0,
            hidden_release_secs: 0.0,
        }
    }
}

/// What the scheduler does with a [`UpdateMode::WhenVisible`](super::UpdateMode)
/// runtime before its build and frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum HiddenStep {
    /// Shown, or the policy keeps hidden tabs built: the normal path.
    Normal,
    /// Hidden and built: free its GPU resources now.
    Release,
    /// Hidden and built: free them at this instant if still hidden.
    ReleaseAt(Instant),
    /// Hidden and holding no GPU resources: build nothing until it is shown.
    Skip,
}

/// How often a viewport polls for a change while it has nothing to draw.
const IDLE_POLL: Duration = Duration::from_micros(16_667);

/// A frame that took longer than this holds the one scheduler thread long
/// enough to miss a display refresh of every other runtime.
pub(super) const HEAVY_FRAME: Duration = Duration::from_millis(30);
/// The longest a heavy background runtime yields to an interactive one before
/// it draws a frame anyway (it keeps showing its last frame meanwhile).
pub(super) const BACKGROUND_STARVE_LIMIT: Duration = Duration::from_secs(1);

/// Whether a runtime that is not the one being used stands aside this pass.
///
/// One thread draws every runtime. A heavy runtime that is only ambient (wind,
/// water) or in a background window, drawn while another runtime is being
/// used (the camera moves, an edit is pending), delays that one by its whole
/// frame: a 70 ms forest frame under a 3 ms preview that is being dragged.
/// So a heavy runtime that is not itself interactive skips its turn while an
/// interactive peer exists, and draws at least once every
/// [`BACKGROUND_STARVE_LIMIT`] so it never freezes. `last_cost` is the
/// runtime's last frame as the scheduler measured it, `since_last` the time
/// since it drew.
pub(super) fn yields_to_interactive(
    last_cost: Duration,
    is_interactive: bool,
    interactive_peers: usize,
    since_last: Duration,
) -> bool {
    !is_interactive
        && interactive_peers > 0
        && last_cost > HEAVY_FRAME
        && since_last < BACKGROUND_STARVE_LIMIT
}

/// What a visible runtime does next.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pace {
    /// Draws nothing until something changes: no frame, no timer.
    Asleep,
    /// Is next due this long after the last frame.
    Every(Duration),
}

impl PacingPolicy {
    /// What a visible runtime does, given its output's own `base` interval,
    /// its window and what its last frame was.
    pub fn pace(&self, base: Duration, presence: Presence, last: FrameKind) -> Pace {
        if presence.minimized {
            return Pace::Asleep;
        }
        let at_most = |fps: f32| {
            if fps <= 0.0 {
                base
            } else {
                base.max(Duration::from_secs_f32(1.0 / fps))
            }
        };
        if !presence.focused && self.reduce_unfocused {
            return if self.unfocused_fps <= 0.0 {
                Pace::Asleep
            } else {
                Pace::Every(at_most(self.unfocused_fps))
            };
        }
        match last {
            FrameKind::Interactive => Pace::Every(base),
            FrameKind::Ambient => Pace::Every(at_most(self.ambient_fps)),
            FrameKind::Idle => Pace::Every(base.max(IDLE_POLL)),
        }
    }

    /// What to do with a runtime that is (not) shown, given when it was
    /// first seen hidden (`hidden_since` is kept by the caller; cleared once
    /// shown) and whether its renderer holds GPU resources. `playing`: a game
    /// claimed the video memory (`play`), so a hidden runtime frees its own
    /// at once and builds nothing.
    pub(super) fn hidden_step(
        &self,
        visible: bool,
        built: bool,
        playing: bool,
        hidden_since: &mut Option<Instant>,
        now: Instant,
    ) -> HiddenStep {
        if visible {
            *hidden_since = None;
            return HiddenStep::Normal;
        }
        if !playing && self.hidden_release_secs <= 0.0 {
            return HiddenStep::Normal;
        }
        if !built {
            return HiddenStep::Skip;
        }
        if playing {
            return HiddenStep::Release;
        }
        let since = *hidden_since.get_or_insert(now);
        let due = since + Duration::from_secs_f32(self.hidden_release_secs);
        if now >= due {
            HiddenStep::Release
        } else {
            HiddenStep::ReleaseAt(due)
        }
    }

    /// The policy from the editor's settings.
    pub fn from_settings() -> Self {
        let config = engine_state::settings::global_config();
        let read = |key: &str, default: f32| {
            config
                .get(engine_state::settings::NS_EDITOR, "viewport", key)
                .ok()
                .and_then(|value| value.as_float().ok())
                .map_or(default, |value| value.max(0.0) as f32)
        };
        let defaults = Self::default();
        let reduce_unfocused = config
            .get(
                engine_state::settings::NS_EDITOR,
                "viewport",
                "reduce_unfocused",
            )
            .ok()
            .and_then(|value| value.as_bool().ok())
            .unwrap_or(defaults.reduce_unfocused);
        Self {
            reduce_unfocused,
            unfocused_fps: read("unfocused_fps", defaults.unfocused_fps),
            ambient_fps: ambient_fps_override()
                .unwrap_or_else(|| read("ambient_fps", defaults.ambient_fps)),
            hidden_release_secs: read("hidden_release_seconds", defaults.hidden_release_secs),
        }
    }
}

/// `PULSAR_VIEWPORT_AMBIENT_FPS`, read once at startup: this process's
/// `viewport.ambient_fps` (0 free-runs), for measuring GPU time at the
/// display's pace without changing the editor setting, which every editor on
/// the machine shares. Never persisted; unset or invalid: the setting.
fn ambient_fps_override() -> Option<f32> {
    static OVERRIDE: std::sync::OnceLock<Option<f32>> = std::sync::OnceLock::new();
    *OVERRIDE.get_or_init(|| parse_fps(std::env::var("PULSAR_VIEWPORT_AMBIENT_FPS").ok()?.as_str()))
}

fn parse_fps(text: &str) -> Option<f32> {
    text.trim()
        .parse::<f32>()
        .ok()
        .filter(|fps| fps.is_finite())
        .map(|fps| fps.max(0.0))
}

/// The policy now, from the settings, read at most four times a second.
pub(super) fn current() -> PacingPolicy {
    static CACHE: Mutex<Option<(Instant, PacingPolicy)>> = Mutex::new(None);
    let mut cache = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    match *cache {
        Some((at, policy)) if at.elapsed() < Duration::from_millis(250) => policy,
        _ => {
            let policy = PacingPolicy::from_settings();
            *cache = Some((Instant::now(), policy));
            policy
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DISPLAY: Duration = Duration::from_micros(6_944); // 144 Hz
    const FOCUSED: Presence = Presence {
        focused: true,
        minimized: false,
    };
    const BACKGROUND: Presence = Presence {
        focused: false,
        minimized: false,
    };
    const MINIMIZED: Presence = Presence {
        focused: false,
        minimized: true,
    };

    fn fps(pace: Pace) -> f32 {
        match pace {
            Pace::Every(interval) => 1.0 / interval.as_secs_f32(),
            Pace::Asleep => 0.0,
        }
    }

    #[test]
    fn a_heavy_background_runtime_yields_to_an_interactive_peer_but_never_starves() {
        let heavy = Duration::from_millis(70);
        let light = Duration::from_millis(4);
        let fresh = Duration::from_millis(100);
        // Heavy, not interactive, a peer is being used: stands aside.
        assert!(yields_to_interactive(heavy, false, 1, fresh));
        // The interactive runtime itself, a light one, or no peer: draws.
        assert!(!yields_to_interactive(heavy, true, 1, fresh));
        assert!(!yields_to_interactive(light, false, 1, fresh));
        assert!(!yields_to_interactive(heavy, false, 0, fresh));
        // It still draws once a second.
        assert!(!yields_to_interactive(
            heavy,
            false,
            3,
            BACKGROUND_STARVE_LIMIT
        ));
    }

    #[test]
    fn a_minimized_window_draws_nothing_whatever_it_shows() {
        let policy = PacingPolicy::default();
        for kind in [FrameKind::Interactive, FrameKind::Ambient, FrameKind::Idle] {
            assert_eq!(policy.pace(DISPLAY, MINIMIZED, kind), Pace::Asleep);
        }
    }

    #[test]
    fn a_visible_viewport_of_an_unfocused_window_draws_at_the_low_rate() {
        let policy = PacingPolicy::default();
        for kind in [FrameKind::Interactive, FrameKind::Ambient, FrameKind::Idle] {
            let rate = fps(policy.pace(DISPLAY, BACKGROUND, kind));
            assert!((rate - 8.0).abs() < 0.1, "{kind:?}: {rate}");
        }
    }

    #[test]
    fn the_ambient_override_parses_a_rate_and_ignores_anything_else() {
        assert_eq!(super::parse_fps("0"), Some(0.0));
        assert_eq!(super::parse_fps(" 60 "), Some(60.0));
        assert_eq!(super::parse_fps("-5"), Some(0.0));
        assert_eq!(super::parse_fps("fast"), None);
        assert_eq!(super::parse_fps("NaN"), None);
    }

    #[test]
    fn zero_unfocused_fps_pauses_an_unfocused_viewport() {
        let policy = PacingPolicy {
            unfocused_fps: 0.0,
            ..PacingPolicy::default()
        };
        assert_eq!(
            policy.pace(DISPLAY, BACKGROUND, FrameKind::Interactive),
            Pace::Asleep
        );
        // Focused again, it draws at once at the output's pace.
        assert_eq!(
            policy.pace(DISPLAY, FOCUSED, FrameKind::Interactive),
            Pace::Every(DISPLAY)
        );
    }

    #[test]
    fn a_focused_viewport_that_is_being_used_draws_at_the_outputs_pace() {
        assert_eq!(
            PacingPolicy::default().pace(DISPLAY, FOCUSED, FrameKind::Interactive),
            Pace::Every(DISPLAY)
        );
    }

    #[test]
    fn content_that_only_moves_on_its_own_is_capped_unless_free_run_is_asked_for() {
        let policy = PacingPolicy::default();
        let rate = fps(policy.pace(DISPLAY, FOCUSED, FrameKind::Ambient));
        assert!((rate - 15.0).abs() < 0.1, "{rate}");
        let free = PacingPolicy {
            ambient_fps: 0.0,
            ..policy
        };
        assert_eq!(
            free.pace(DISPLAY, FOCUSED, FrameKind::Ambient),
            Pace::Every(DISPLAY)
        );
    }

    #[test]
    fn an_idle_viewport_only_polls_for_a_change() {
        let rate = fps(PacingPolicy::default().pace(DISPLAY, FOCUSED, FrameKind::Idle));
        assert!((rate - 60.0).abs() < 0.5, "{rate}");
    }

    #[test]
    fn a_rate_is_never_faster_than_the_outputs_own() {
        // A 30 Hz display is not driven at the unfocused 8 Hz's complement.
        let slow = Duration::from_millis(100);
        let policy = PacingPolicy {
            unfocused_fps: 60.0,
            ambient_fps: 60.0,
            ..PacingPolicy::default()
        };
        assert_eq!(
            policy.pace(slow, BACKGROUND, FrameKind::Interactive),
            Pace::Every(slow)
        );
        assert_eq!(
            policy.pace(slow, FOCUSED, FrameKind::Ambient),
            Pace::Every(slow)
        );
    }

    #[test]
    fn hidden_tabs_keep_their_renderer_unless_the_policy_frees_it() {
        let now = Instant::now();
        let mut since = None;
        // Default: 0 seconds = never; a hidden tab builds and stays built.
        let off = PacingPolicy::default();
        assert_eq!(
            off.hidden_step(false, true, false, &mut since, now),
            HiddenStep::Normal
        );
        assert_eq!(
            off.hidden_step(false, false, false, &mut since, now),
            HiddenStep::Normal
        );
        assert_eq!(since, None);
    }

    #[test]
    fn a_tab_hidden_past_the_limit_frees_and_stays_unbuilt_until_shown() {
        let policy = PacingPolicy {
            hidden_release_secs: 30.0,
            ..PacingPolicy::default()
        };
        let t0 = Instant::now();
        let mut since = None;
        let due = t0 + Duration::from_secs(30);
        assert_eq!(
            policy.hidden_step(false, true, false, &mut since, t0),
            HiddenStep::ReleaseAt(due)
        );
        let later = t0 + Duration::from_secs(10);
        assert_eq!(
            policy.hidden_step(false, true, false, &mut since, later),
            HiddenStep::ReleaseAt(due)
        );
        assert_eq!(
            policy.hidden_step(false, true, false, &mut since, due),
            HiddenStep::Release
        );
        // Freed (or never built): nothing builds while it stays hidden.
        assert_eq!(
            policy.hidden_step(false, false, false, &mut since, due),
            HiddenStep::Skip
        );
        // Shown: the timer resets and the normal path builds it again.
        assert_eq!(
            policy.hidden_step(true, false, false, &mut since, due),
            HiddenStep::Normal
        );
        assert_eq!(since, None);
        // Hidden again: a fresh limit, not the old one.
        let again = due + Duration::from_secs(1);
        assert_eq!(
            policy.hidden_step(false, true, false, &mut since, again),
            HiddenStep::ReleaseAt(again + Duration::from_secs(30))
        );
    }

    #[test]
    fn while_a_game_claims_the_memory_hidden_runtimes_free_at_once_and_shown_ones_draw() {
        // With the hidden-tab release off (the default).
        let policy = PacingPolicy::default();
        let now = Instant::now();
        let mut since = None;
        assert_eq!(
            policy.hidden_step(false, true, true, &mut since, now),
            HiddenStep::Release
        );
        // Freed: nothing builds while the game runs and it stays hidden.
        assert_eq!(
            policy.hidden_step(false, false, true, &mut since, now),
            HiddenStep::Skip
        );
        // A viewport visible beside Play keeps drawing.
        assert_eq!(
            policy.hidden_step(true, true, true, &mut since, now),
            HiddenStep::Normal
        );
        // Play over: the normal path builds it again, shown or not.
        assert_eq!(
            policy.hidden_step(false, false, false, &mut since, now),
            HiddenStep::Normal
        );
    }

    #[test]
    fn presence_and_kind_round_trip_through_their_bits() {
        for presence in [FOCUSED, BACKGROUND, MINIMIZED] {
            assert_eq!(Presence::from_bits(presence.to_bits()), presence);
        }
        for kind in [FrameKind::Interactive, FrameKind::Ambient, FrameKind::Idle] {
            assert_eq!(FrameKind::from_bits(kind.to_bits()), kind);
        }
    }
}
