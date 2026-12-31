//! The game Play runs in the editor's own process, for a project whose
//! gameplay is scripts. The level editor says here what it needs of the game
//! runtime; the shell implements it and hands it in with [`set_play_game`], so
//! a change to the game does not rebuild the level editor.

use std::any::Any;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use engine_backend::services::render_runtimes::FrameTarget;
use pulsar_pie_abi::InputEvent;

/// What [`PlayGame::read_content`] read ahead of a start; only the runtime
/// that read it looks inside. `None`: the start reads it.
pub type PlayContent = Option<Arc<dyn Any + Send + Sync>>;

/// What [`PlayGame::start`] runs.
pub struct EditorGameStart {
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    /// The format of the surface the viewport samples the game's texture into.
    pub color_format: wgpu::TextureFormat,
    pub width: u32,
    pub height: u32,
    /// The editor's world, holding the open level.
    pub world: engine_backend::scene::SharedScene,
    pub project_root: PathBuf,
    /// The open level as saved for this Play.
    pub scene_path: PathBuf,
    /// Its project-relative path; a never-saved level has none.
    pub level_name: Option<String>,
    /// The editor camera: position, yaw, pitch.
    pub view: Option<([f64; 3], f32, f32)>,
    pub content: PlayContent,
    /// The viewport surface the engine's render thread draws the game into.
    pub output: Arc<dyn FrameTarget>,
}

/// A running game. It is made, driven and dropped on one thread; dropping it
/// ends the session.
pub trait EditorGame {
    /// Advance the game to now and draw a frame.
    fn tick(&mut self);
    fn resize(&mut self, width: u32, height: u32);
    fn input(&mut self, event: &InputEvent);
    /// Draw one frame into the game's own picture, on this thread.
    fn draw_offscreen(&mut self, width: u32, height: u32);
    /// Whether [`Self::out_texture`] holds a frame yet.
    fn has_picture(&self) -> bool;
    fn out_texture(&self) -> wgpu::Texture;
    /// A [`pulsar_pie_abi::control`] command.
    fn control(&mut self, command: u32, arg: u64) -> u64;
    fn is_paused(&self) -> bool;
    fn quit_requested(&self) -> bool;
    /// Why the game can no longer be drawn, if it cannot.
    fn draw_failure(&self) -> Option<String>;
    /// The script problems raised since the last call.
    fn take_problems(&mut self) -> Vec<pulsar_events::ScriptProblem>;
    fn events_snapshot(&self) -> pulsar_events::EventsSnapshot;
    /// The session's event hub; the caller owns the reference it holds.
    fn export_event_bus(&self) -> pulsar_events::gamma::ffi::RawBus;
}

/// The game runtime, as the level editor uses it.
pub trait PlayGame: Send + Sync {
    /// Read what a start reads from disk. Call it off the UI thread.
    fn read_content(&self, project_root: &Path, level: &Path) -> PlayContent;
    /// Compile the project's script classes against the natives the game
    /// runs with.
    fn compile_scripts(&self, project_root: &Path) -> Result<(), String>;
    fn start(&self, start: EditorGameStart) -> Result<Box<dyn EditorGame>, String>;
}

static PLAY_GAME: OnceLock<Box<dyn PlayGame>> = OnceLock::new();

const NO_RUNTIME: &str = "This editor has no game runtime to play in";

/// Hand in the game runtime. The first call stays.
pub fn set_play_game(game: Box<dyn PlayGame>) {
    let _ = PLAY_GAME.set(game);
}

pub(crate) fn read_content(project_root: &Path, level: &Path) -> PlayContent {
    PLAY_GAME
        .get()
        .and_then(|game| game.read_content(project_root, level))
}

pub(crate) fn compile_scripts(project_root: &Path) -> Result<(), String> {
    PLAY_GAME
        .get()
        .ok_or(NO_RUNTIME)?
        .compile_scripts(project_root)
}

pub(crate) fn start(start: EditorGameStart) -> Result<Box<dyn EditorGame>, String> {
    PLAY_GAME.get().ok_or(NO_RUNTIME)?.start(start)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fake;

    impl PlayGame for Fake {
        fn read_content(&self, _: &Path, level: &Path) -> PlayContent {
            Some(Arc::new(level.to_path_buf()))
        }
        fn compile_scripts(&self, root: &Path) -> Result<(), String> {
            Err(root.display().to_string())
        }
        fn start(&self, _: EditorGameStart) -> Result<Box<dyn EditorGame>, String> {
            Err("not in this test".into())
        }
    }

    #[test]
    fn calls_reach_the_runtime_that_was_handed_in() {
        set_play_game(Box::new(Fake));
        assert_eq!(compile_scripts(Path::new("p")), Err("p".to_string()));
        let content = read_content(Path::new("p"), Path::new("a.level")).unwrap();
        assert_eq!(content.downcast_ref(), Some(&PathBuf::from("a.level")));
    }
}
