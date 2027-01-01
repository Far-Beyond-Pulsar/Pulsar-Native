//! AI tool bridge for the level editor.
//!
//! Two halves, kept together because they serve one consumer (the editor's
//! AI tooling in `plugin_editor_api`):
//!
//! - [`sessions`] — registry of currently open scenes, keyed by normalized
//!   file path, so AI tools can find the `LevelEditorState` a `.level` file
//!   is being edited in.
//! - [`tools`] — ToolbeltRS `#[tool]` functions, collected by namespace and
//!   exposed as `ai_tools` / `capabilities_for_file` / `execute_ai_tool`,
//!   that mutate those states through the ordinary `SceneCommand` path.

mod camera_flight;
mod game_screenshot;
mod play_call;
mod play_input;
mod play_inspect;
pub mod screenshot_tool;
pub mod sessions;
pub mod tools;
