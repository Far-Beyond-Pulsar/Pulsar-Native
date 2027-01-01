//! Play Domain — Play-In-Editor control channel for the level editor.
//!
//! Speed, multiplayer mode and play/pause state shown in the toolbar are
//! engine-global (`engine_state::playback`); this domain only carries the
//! editor-internal PiE plumbing.
//!
//! These values are consumed by the toolbar's playback controls and affect
//! the game loop timing when the scene is played.

use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::mpsc::Sender;
use std::sync::{Arc, Weak};
use std::time::Duration;

use pulsar_pie_abi::InputEvent;

use super::build::{McpScreenshotOutcome, ScreenshotFormat};

/// Playback domain — runtime parameters for scene simulation.
#[derive(Clone, Default)]
pub struct PlayDomain {
    /// Play-In-Editor control channel between the toolbar handlers (which start
    /// the build) and the viewport (which owns the non-`Send` `PieHost`).
    pub pie: PieControl,
}

/// Cross-thread control for Play-In-Editor.
///
/// The `PieHost` itself lives on the viewport (main-thread, `!Send`); this
/// struct carries only `Send + Sync` signals through the shared state:
/// * toolbar `Play` → background `cargo build --lib` → sets [`Self::pending_start`]
/// * viewport sees `pending_start`, loads the dylib, sets [`Self::active`]
/// * toolbar `Stop` → sets [`Self::stop_requested`]; viewport drops the host
#[derive(Clone, Default)]
pub struct PieControl {
    /// A finished build waiting for the viewport to load. Consumed (taken) by the
    /// viewport on the next frame.
    pub pending_start: Option<PieStartRequest>,
    /// True once the viewport has a live embedded game.
    pub active: bool,
    /// A game was given the editor's world since Play began, whether or not it
    /// started or still runs. Until Stop the world is then what that game left
    /// of the level, which for one that streams is not all of it.
    pub game_had_world: bool,
    /// True while the background build runs (nothing to show yet).
    pub building: bool,
    /// True while the project's files are looked through for whether it plays
    /// in the editor or as a game of its own ([`Self::choose_window`]).
    /// [`Self::building`] is true then too.
    pub choosing: bool,
    /// Set on Stop; the viewport tears down the host and clears it.
    pub stop_requested: bool,
    /// Which Play the running build belongs to: bumped by every Play and
    /// Stop. A build finishing under another generation was overtaken by a
    /// Stop (or a later Play) while cargo ran, and its result is dropped
    /// instead of starting a game the user no longer asked for.
    pub build_generation: u64,
    /// Last build/start error, surfaced by the viewport/toolbar.
    pub last_error: Option<String>,
    /// [`Self::last_error`] is a running game that could not be drawn, not a
    /// build or a start: its notification is titled for that.
    pub draw_failed: bool,
    /// Asset updates (e.g. an edited class) waiting to be forwarded to the
    /// running game; the viewport delivers them on the render thread.
    pub pending_asset_updates: Vec<plugin_editor_api::AssetUpdated>,
    /// Set with [`Self::stop_requested`] while a game runs: the viewport
    /// restores the editor world (`SceneDomain::exit_play_mode`) right
    /// after the game shut down, so no game code runs against the restored
    /// world. See `end_pie`.
    pub restore_after_stop: bool,
    /// When the pending stop was requested, for the fallback restore when
    /// no viewport processes it.
    pub stop_requested_at: Option<std::time::Instant>,
    /// Pause (`Some(true)`) or resume (`Some(false)`) the running game's
    /// simulation; the viewport applies it on the render thread.
    pub pause_request: Option<bool>,
    /// Play requested by a caller with no window (the AI tools); the level
    /// editor panel starts Play-In-Editor on its next render.
    pub play_requested: bool,
    /// Frames to step while paused; the viewport applies them.
    pub step_request: u32,
    /// Whether the game's simulation is paused (mirrored by the viewport).
    pub paused: bool,
    /// Whether the running game supports pause / step (games built before
    /// the control entry point do not).
    pub supports_control: bool,
    /// Script problems (errors with class / function / node) the running
    /// game reported this session, oldest first (bounded).
    pub problems: Vec<pulsar_events::ScriptProblem>,
    /// The library the running game was loaded from, and its modification
    /// time then. Pressing Play again reloads only the script classes when
    /// neither the sources nor this library changed since.
    pub loaded_artifact: Option<(PathBuf, std::time::SystemTime)>,
    /// A screenshot of the running game a tool waits for, taken by the Game
    /// tab on the game's next tick, painted or not.
    pub pending_screenshot: Option<GameScreenshotRequest>,
    /// Timed input a tool waits to have played into the running game, taken by
    /// the Game tab on its next frame.
    pub pending_input: Option<PlayInput>,
    /// Alive while a call's input waits, plays or is still held down: a second
    /// call is refused until then.
    pub input_call: Weak<AtomicBool>,
    /// Reads of the running game tools wait for, taken by the Game tab on its
    /// next frame.
    pub pending_inspects: Vec<PlayInspect>,
    /// Method calls a tool waits for (`level_editor_play_call`), taken by
    /// the Game tab on its next frame.
    pub pending_calls: Vec<PlayCall>,
    /// One for each read or method call not yet answered, here or on the
    /// game's thread, by its [`PlayInspect::cancel`] or [`PlayCall::taken`]:
    /// their number is limited.
    pub inspect_calls: Vec<Weak<AtomicBool>>,
    /// A camera flight a tool asked of the running game (`viewport_flight`
    /// with `camera` `"play"`), which the game's thread takes once its tab is
    /// on screen. One that is dropped here ends the tool's wait.
    pub pending_flight: Option<engine_backend::subsystems::render::camera_flight::CameraFlight>,
    /// The editor camera when the running game was started, where its free
    /// camera began: what a relative flight is measured from.
    pub start_view: Option<engine_backend::subsystems::render::EditorCameraState>,
}

/// A read of the running game (`level_editor_play_inspect`), answered on the
/// game's thread between two frames.
#[derive(Clone, Debug)]
pub struct PlayInspect {
    pub query: pulsar_game::inspect::Inspect,
    /// How long to wait for the query's condition to hold.
    pub wait: Duration,
    /// Set by the caller when it stops waiting.
    pub cancel: Arc<AtomicBool>,
    pub reply: Sender<Result<serde_json::Value, String>>,
}

/// A method call on the running game, or the listing of what can be called
/// (`level_editor_play_call`), answered on the game's thread between two
/// frames.
#[derive(Clone, Debug)]
pub struct PlayCall {
    pub call: pulsar_game::play_call::Call,
    /// Set by whoever takes the call first: the game, which then runs it, or
    /// the caller giving up, after which it never runs.
    pub taken: Arc<AtomicBool>,
    pub reply: Sender<Result<serde_json::Value, String>>,
}

/// One step of a [`PlayInput`]: what reaches the game, and when.
#[derive(Clone, Debug)]
pub struct PlayStep {
    /// From the start of the playback.
    pub at: Duration,
    pub events: Vec<InputEvent>,
}

/// Input for the running game (`level_editor_play_input`), its steps in the
/// order of their times.
#[derive(Clone, Debug)]
pub struct PlayInput {
    pub steps: Arc<Vec<PlayStep>>,
    /// Set by the caller when it stops waiting.
    pub cancel: Arc<AtomicBool>,
    pub reply: Sender<Result<PlayInputOutcome, String>>,
}

/// What a finished [`PlayInput`] did.
#[derive(Clone, Copy, Debug)]
pub struct PlayInputOutcome {
    pub played: usize,
    pub total: usize,
    /// The game's frames and the time from the first step's clock to the end.
    pub frames: u64,
    pub seconds: f64,
    /// Whether the game's simulation was paused at any time during it.
    pub paused: bool,
    /// The game ended after the last step had reached it.
    pub game_stopped: bool,
}

/// A screenshot of the running game (`viewport_screenshot` with `camera`
/// `"play"`), at the size the game is drawn in.
#[derive(Clone, Debug)]
pub struct GameScreenshotRequest {
    /// Tells a call's own request from a later one's.
    pub id: u64,
    pub destination: PathBuf,
    pub format: ScreenshotFormat,
    pub reply: Sender<Result<McpScreenshotOutcome, String>>,
}

impl PieControl {
    /// The error still to be shown, with whether it is a failed draw.
    pub fn take_error(&mut self) -> Option<(String, bool)> {
        let draw_failed = std::mem::take(&mut self.draw_failed);
        self.last_error.take().map(|error| (error, draw_failed))
    }

    /// Play was pressed and where the project plays is being found out: shown
    /// as a build. What it returns goes to [`Self::window_chosen`].
    pub fn choose_window(&mut self) -> u64 {
        self.choosing = true;
        self.building = true;
        self.build_generation = self.build_generation.wrapping_add(1);
        self.build_generation
    }

    /// Forget the Play being prepared, whatever it waits for. A build still
    /// running belongs to it: its result must not start a game once it finishes.
    pub fn drop_build(&mut self) {
        self.pending_start = None;
        self.building = false;
        self.choosing = false;
        self.build_generation = self.build_generation.wrapping_add(1);
    }

    /// Where the project plays is known. Whether that Play is still wanted: a
    /// Stop in between ended it.
    pub fn window_chosen(&mut self, choice: u64) -> bool {
        if !self.choosing || self.build_generation != choice {
            return false;
        }
        self.choosing = false;
        self.building = false;
        true
    }
}

/// Problems kept in [`PieControl::problems`].
pub const MAX_PIE_PROBLEMS: usize = 200;

/// Everything the viewport needs to load an embedded game.
#[derive(Clone)]
pub struct PieStartRequest {
    /// The freshly built game `cdylib`; `None` to run the game in the
    /// editor's own process (a project whose gameplay is scripts).
    pub library: Option<PathBuf>,
    /// Game project root (contains `Cargo.toml` and `.pulsar/`).
    pub project_root: PathBuf,
    /// Path to the `.level` written from the editor's current `SceneDb`.
    pub scene_path: PathBuf,
    /// The open level's project-relative path (`None` for a never-saved
    /// one): a script's Load Level of it plays `scene_path`.
    pub level_name: Option<String>,
    /// The editor camera when Play was pressed: the game's free camera
    /// starts there.
    pub view: Option<crate::scene_edit::LevelEditorCameraState>,
    /// True when this load replaces a STILL-RUNNING game: the shared
    /// world keeps its entities/components, and the guest re-binds actor
    /// registrations instead of spawning duplicates (native hot reload).
    pub reload: bool,
    /// True when a game is running and nothing native changed since it was
    /// loaded: the viewport keeps the running game and reloads every
    /// script class in it instead of swapping the library.
    pub scripts_only: bool,
    /// What an in-editor game would read while it is built, read ahead by the
    /// build task. Empty for a game library, which reads its own.
    pub content: pulsar_game::play_content::PlayContent,
    /// `library` made ready to load by the build task. `None` when loading
    /// the same build again, which copies it where it is.
    pub library_copy: Option<std::sync::Arc<engine_backend::services::PieLibraryCopy>>,
    /// When `library` was built, as the build task found it.
    pub library_built: Option<std::time::SystemTime>,
    /// With `scripts_only`: what tells the running game to reload its
    /// classes, listed by the build task.
    pub reload_events: Vec<plugin_editor_api::AssetUpdated>,
}

#[cfg(test)]
mod pie_error_tests {
    use super::PieControl;

    #[test]
    fn a_failed_draw_is_told_apart_from_the_next_error() {
        let mut pie = PieControl {
            last_error: Some("drawing".into()),
            draw_failed: true,
            ..Default::default()
        };
        assert_eq!(pie.take_error(), Some(("drawing".into(), true)));
        assert_eq!(pie.take_error(), None);
        pie.last_error = Some("cargo".into());
        assert_eq!(pie.take_error(), Some(("cargo".into(), false)));
    }

    /// Where a project plays takes a search of its files: a Stop, or a Stop and
    /// another Play, before that is done leaves the first Play without effect.
    #[test]
    fn a_play_stopped_while_its_window_is_chosen_does_not_start() {
        let mut pie = PieControl::default();
        let first = pie.choose_window();
        assert!(pie.building, "shown as a build");
        pie.drop_build();
        assert!(!pie.building);
        assert!(!pie.window_chosen(first), "stopped");
        let second = pie.choose_window();
        assert!(!pie.window_chosen(first), "the first");
        assert!(pie.window_chosen(second));
        assert!(!pie.building && !pie.choosing);
    }
}
