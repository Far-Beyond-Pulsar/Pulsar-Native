//! Scene-wide tools: overview, save, undo/redo and Play-In-Editor.

use std::path::PathBuf;
use std::time::Duration;

use super::*;
use engine_fs::project_path::{in_project, Access};
use engine_fs::virtual_fs;
use tool_registry_macros::tool;

/// Overview of the open level. Call this first.
///
/// Returns object counts by kind, the selection, unsaved-changes state,
/// undo/redo availability and Play-In-Editor state.
///
/// Working with the level editor:
/// - A level is a hierarchy of objects. An object has a transform (metres,
///   Euler degrees, scale factors) and a list of components; what an object
///   looks like and does comes from its components (StaticMeshComponent,
///   LightComponent, ...), not from its `kind`, which is only a tag.
/// - Find objects with level_editor_list_objects / level_editor_get_hierarchy.
/// - Spawn with level_editor_spawn_object (components can be attached in the
///   same call). Discover component classes with
///   level_editor_list_component_classes and their fields with
///   level_editor_describe_component_class.
/// - Every edit is undoable (level_editor_undo) and stays in memory until
///   level_editor_save_scene writes the level file.
#[tool(category = "level_editor", effect = "read_only")]
pub fn level_editor_query_scene(ctx: &ToolContext) -> Result<Value> {
    let state_arc = open_scene(ctx)?;
    let state = state_arc.read();
    let world = state.scene.world();
    let objects = scene_edit::objects::get_all_objects(&world);
    let mut counts_by_kind = std::collections::BTreeMap::new();
    for object in &objects {
        *counts_by_kind
            .entry(object_kind(&object.object_type))
            .or_insert(0usize) += 1;
    }
    let pie = &state.play.pie;
    Ok(json!({
        "level_file": state.scene.current_scene.as_ref().map(|p| p.display().to_string()),
        "has_unsaved_changes": state.scene.has_unsaved_changes,
        "editor_mode": format!("{:?}", state.scene.editor_mode),
        "object_count": objects.len(),
        "root_object_count": scene_edit::objects::root_count(&world),
        "counts_by_kind": counts_by_kind,
        "selected_object_id": scene_edit::objects::get_selected_object_id(&world),
        "can_undo": state.scene.can_undo(),
        "can_redo": state.scene.can_redo(),
        "play": {
            "building": pie.building,
            "running": pie.active,
            "paused": pie.paused,
            "last_error": pie.last_error,
        },
    }))
}

/// Save the level to its file on disk (the editor's Save).
///
/// Edits made by any tool live only in the editor until this is called.
#[tool(category = "level_editor", effect = "destructive")]
pub fn level_editor_save_scene(ctx: &ToolContext) -> Result<Value> {
    let state_arc = edit_scene(ctx)?;
    let path = state_arc
        .read()
        .scene
        .current_scene
        .clone()
        .ok_or_else(|| anyhow!("This level has no file yet; the user must use Save As first"))?;
    // Same path as the editor's Save: snapshot under a brief read lock, write
    // with no lock held, ordered with every other save.
    crate::ui::save::save_now(&state_arc, &path, None).map_err(|e| anyhow!(e))?;
    crate::request_thumbnail_capture(&state_arc);
    Ok(json!({ "saved": path.display().to_string() }))
}

/// Save the level under a new name (the editor's Save As).
///
/// The open level is from then on this new file: level_editor_save_scene writes
/// there, and calls that name the level name the new path. The old level file
/// is not written. A level file that exists is never replaced. As with the
/// menu's Save As, plugins also save what they keep beside a level (navmeshes,
/// voxel and foliage edits), and the old level may share those files. Writing
/// cannot be undone. To start an empty level instead, use create_file_of_type.
///
/// # Arguments
/// * `path` - The new level file, in the project: relative to it or in full,
///   ending in `.level` (or the extension of the level's kind).
#[tool(category = "level_editor", effect = "writes")]
pub fn level_editor_save_scene_as(ctx: &ToolContext, path: String) -> Result<Value> {
    let project = engine_state::get_project_path().map(PathBuf::from);
    save_scene_as(ctx, &path, project.as_deref())
}

/// How long a Save As waits for the viewport to say where its camera is.
const CAMERA_WAIT: Duration = Duration::from_secs(2);

/// Held from the look for a file until it is written: of two calls that name the
/// same new file, the second is refused.
static NEW_FILE: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

fn save_scene_as(ctx: &ToolContext, path: &str, project: Option<&Path>) -> Result<Value> {
    let state_arc = edit_scene(ctx)?;
    let project = project.ok_or_else(|| anyhow!("No project is open, so nothing was saved"))?;
    let path = in_project(project, Path::new(path), Access::Write)
        .map_err(|refused| anyhow!("{refused}. Nothing was saved."))?
        .path;
    if !is_level_file(&path) {
        let extensions: Vec<String> = crate::extend::level_file_extensions()
            .into_iter()
            .map(|extension| match extension {
                "json" => ".level.json".to_string(),
                extension => format!(".{extension}"),
            })
            .collect();
        bail!(
            "'{}' is not the name of a level file, so nothing was saved. End it in one of: {}",
            path.display(),
            extensions.join(", ")
        );
    }
    let (was, epoch, is_loading) = {
        let state = state_arc.read();
        let was = state.scene.current_scene.clone();
        (was, state.scene.level_epoch, state.scene.is_loading())
    };
    if is_loading {
        bail!("The level is still loading, so nothing was saved. Try again when it has finished.");
    }
    // As the menu's Save As does; without an answer the new file has no camera.
    let camera = super::camera_of(&state_arc, CAMERA_WAIT);

    let _new_file = NEW_FILE.lock();
    let is_there = virtual_fs::exists(&path)
        .map_err(|error| anyhow!("Cannot look at '{}': {error}", path.display()))?;
    if is_there {
        bail!(
            "'{}' exists, and this tool never replaces a file, so nothing was saved. Pass a path \
             that is free, or use level_editor_save_scene to save the level to its own file.",
            path.display()
        );
    }
    crate::ui::save::save_as_now(&state_arc, &path, camera, epoch).map_err(|e| anyhow!(e))?;
    // The tab shows the new name. Without an editor window there is nothing to draw.
    let _ = ui_common::ui_call::call(CAMERA_WAIT, |cx| cx.refresh_windows());
    Ok(json!({
        "saved": path.display().to_string(),
        "was": was.map(|was| was.display().to_string()),
    }))
}

fn step_history(ctx: &ToolContext, steps: Option<u32>, redo: bool) -> Result<Value> {
    let state_arc = edit_scene(ctx)?;
    let mut state = state_arc.write();
    let requested = steps.unwrap_or(1).max(1);
    let mut applied = 0;
    while applied < requested {
        let ok = if redo {
            state.scene.redo()
        } else {
            state.scene.undo()
        };
        if !ok {
            break;
        }
        applied += 1;
    }
    if applied > 0 {
        state.scene.bump_revision(true);
        state.scene.pending_selection_sync = true;
    }
    Ok(json!({
        "applied": applied,
        "can_undo": state.scene.can_undo(),
        "can_redo": state.scene.can_redo(),
    }))
}

/// Undo the most recent edits (the user's or any tool's), like Ctrl+Z.
///
/// # Arguments
/// * `steps` - How many edits to undo. Default 1.
#[tool(category = "level_editor", effect = "destructive")]
pub fn level_editor_undo(ctx: &ToolContext, steps: Option<u32>) -> Result<Value> {
    step_history(ctx, steps, false)
}

/// Redo edits undone by level_editor_undo, like Ctrl+Y.
///
/// # Arguments
/// * `steps` - How many edits to redo. Default 1.
#[tool(category = "level_editor", effect = "destructive")]
pub fn level_editor_redo(ctx: &ToolContext, steps: Option<u32>) -> Result<Value> {
    step_history(ctx, steps, true)
}

/// How long "play" waits for the level's panel to take the request.
const PLAY_PICKUP: Duration = Duration::from_secs(3);

/// Leave the Play request for the level's panel, which starts Play when it is
/// next drawn; `redraw` asks for that, and answers whether it could. A tab that
/// is not shown is not drawn: after `wait` the request is taken back, so that
/// Play does not start unasked when the tab is shown later.
fn request_play(state: &StateArc, wait: Duration, redraw: impl FnOnce() -> bool) -> Result<()> {
    state.write().play.pie.play_requested = true;
    // No frame can be asked for from here, so there is nothing to wait for.
    if !redraw() {
        return Ok(());
    }
    let started = std::time::Instant::now();
    while state.read().play.pie.play_requested {
        if started.elapsed() >= wait {
            if std::mem::take(&mut state.write().play.pie.play_requested) {
                bail!(
                    "The level's tab is not shown (another tab is in front of it, or its window \
                     is minimised), so Play was not started. Show the level with \
                     editor_open_file (in the editor's chat: open_file_in_default_editor), then \
                     call again."
                );
            }
            break;
        }
        std::thread::sleep(Duration::from_millis(16));
    }
    Ok(())
}

/// Start, stop, pause, resume or single-step Play-In-Editor.
///
/// Starting builds the game and runs it against a snapshot of the level;
/// stopping restores the level exactly as it was before Play. Starting is
/// asynchronous: poll level_editor_query_scene (`play.building` /
/// `play.running` / `play.last_error`) to follow it. "play" is refused when the
/// level's tab is not shown.
///
/// # Arguments
/// * `action` - One of: play, stop, pause, resume, step.
/// * `frames` - For `step`: how many frames to advance while paused. Default 1.
#[tool(category = "level_editor", effect = "destructive")]
pub fn level_editor_play_control(
    ctx: &ToolContext,
    action: String,
    frames: Option<u32>,
) -> Result<Value> {
    let state_arc = open_scene(ctx)?;
    match action.as_str() {
        "play" => request_play(&state_arc, PLAY_PICKUP, || {
            ui_common::ui_call::call(PLAY_PICKUP, |cx| cx.refresh_windows()).is_ok()
        })?,
        "stop" => {
            // A game Play started in a window of its own leaves the editor in edit mode.
            if engine_state::playback::playback().get().game_running {
                crate::play_build::stop_game();
            } else {
                if state_arc.read().scene.is_edit_mode() {
                    bail!("Play-In-Editor is not running");
                }
                crate::ui::panel::pie::end_pie(state_arc)
            }
        }
        "pause" | "resume" => {
            let mut state = state_arc.write();
            if !state.play.pie.active {
                bail!("The game is not running");
            }
            state.play.pie.pause_request = Some(action == "pause");
        }
        "step" => {
            let mut state = state_arc.write();
            if !state.play.pie.active {
                bail!("The game is not running");
            }
            state.play.pie.step_request += frames.unwrap_or(1).max(1);
        }
        other => bail!("Unknown action '{other}'. Use play, stop, pause, resume or step."),
    }
    Ok(json!({ "requested": action }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An editor with one object, on a level that has no file yet, in a project
    /// of its own.
    struct Editor {
        state: StateArc,
        project: tempfile::TempDir,
        _registry: std::sync::MutexGuard<'static, ()>,
    }

    impl Editor {
        fn new() -> Self {
            let registry = sessions::registry_lock();
            let state = StateArc::new(parking_lot::RwLock::new(LevelEditorState::new()));
            sessions::register_editor(&state);
            let editor = Self {
                state,
                project: tempfile::tempdir().unwrap(),
                _registry: registry,
            };
            super::super::execute_ai_tool(
                Path::new(""),
                "level_editor_spawn_object",
                json!({ "name": "Crate" }),
            )
            .unwrap();
            editor
        }

        fn save_as(&self, path: &str) -> Result<Value> {
            let ctx = ToolContext::new().with_current_file(Path::new(""));
            save_scene_as(&ctx, path, Some(self.project.path()))
        }

        fn refused(&self, path: &str) -> String {
            match self.save_as(path) {
                Ok(answer) => panic!("{path} was saved: {answer}"),
                Err(error) => error.to_string(),
            }
        }

        fn level(&self) -> Option<PathBuf> {
            self.state.read().scene.current_scene.clone()
        }
    }

    impl Drop for Editor {
        fn drop(&mut self) {
            sessions::unregister_editor(&self.state);
        }
    }

    #[test]
    fn play_is_refused_and_taken_back_when_the_tab_does_not_take_it() {
        let editor = Editor::new();
        let requested = || editor.state.read().play.pie.play_requested;
        let error = request_play(&editor.state, Duration::ZERO, || true).unwrap_err();
        assert!(error.to_string().contains("not shown"), "{error}");
        assert!(!requested(), "it must not start later");
        // A panel that is drawn takes the request.
        let drawn = || {
            editor.state.write().play.pie.play_requested = false;
            true
        };
        request_play(&editor.state, Duration::ZERO, drawn).unwrap();
        // With no window to draw, the request stays for one.
        request_play(&editor.state, Duration::ZERO, || false).unwrap();
        assert!(requested());
    }

    #[test]
    fn a_level_is_saved_under_a_new_name_and_lives_there() {
        let editor = Editor::new();
        let first = editor.project.path().join("scene").join("First.level");
        let answer = editor.save_as("scene/First.level").unwrap();
        assert_eq!(answer["saved"], json!(first.display().to_string()));
        assert_eq!(answer["was"], Value::Null);
        assert_eq!(editor.level(), Some(first.clone()));
        assert!(!editor.state.read().scene.has_unsaved_changes);
        let saved = std::fs::read_to_string(&first).unwrap();
        assert!(saved.contains("Crate"));

        // Under another name: the first file stays as it was.
        let second = editor.project.path().join("Second.level");
        let answer = editor.save_as(&second.display().to_string()).unwrap();
        assert_eq!(answer["was"], json!(first.display().to_string()));
        assert_eq!(editor.level(), Some(second.clone()));
        assert!(std::fs::read_to_string(&second).unwrap().contains("Crate"));
        assert_eq!(std::fs::read_to_string(&first).unwrap(), saved);
        // The level's history goes with it.
        assert!(editor.state.write().scene.undo());
    }

    #[test]
    fn a_file_that_exists_is_not_replaced() {
        let editor = Editor::new();
        let other = editor.project.path().join("Other.level");
        std::fs::write(&other, "theirs").unwrap();
        let error = editor.refused("Other.level");
        assert!(error.contains("never replaces"), "{error}");
        assert_eq!(std::fs::read_to_string(&other).unwrap(), "theirs");
        assert_eq!(editor.level(), None);
        assert!(editor.state.read().scene.has_unsaved_changes);

        // Also the level's own file.
        editor.save_as("Own.level").unwrap();
        assert!(editor.refused("Own.level").contains("never replaces"));
    }

    #[test]
    fn a_name_that_cannot_be_saved_to_is_refused() {
        let editor = Editor::new();
        let outside = editor.project.path().parent().unwrap().join("Out.level");
        for path in ["../Out.level".to_string(), outside.display().to_string()] {
            let error = editor.refused(&path);
            assert!(error.contains("outside the open project"), "{error}");
        }
        assert!(!outside.exists());
        for path in ["Notes.txt", "Town"] {
            let error = editor.refused(path);
            assert!(error.contains("not the name of a level file"), "{error}");
            assert!(!editor.project.path().join(path).exists());
        }
        assert!(editor.refused("").contains("Nothing was saved"));
        let ctx = ToolContext::new().with_current_file(Path::new(""));
        let error = save_scene_as(&ctx, "Town.level", None).unwrap_err();
        assert!(error.to_string().contains("No project is open"), "{error}");
        assert_eq!(editor.level(), None);
    }

    #[test]
    fn nothing_is_saved_under_a_name_while_the_game_plays_or_the_level_loads() {
        let editor = Editor::new();
        let file = editor.project.path().join("New.level");

        editor.state.write().scene.enter_play_mode();
        let error = editor.refused("New.level");
        assert!(error.contains("Play-In-Editor is running"), "{error}");
        editor.state.write().scene.exit_play_mode();

        editor.state.write().scene.begin_opening(None);
        let error = editor.refused("New.level");
        assert!(error.contains("still loading"), "{error}");
        editor.state.write().scene.finish_opening(None);

        assert!(!file.exists());
        assert_eq!(editor.level(), None);
    }
}
