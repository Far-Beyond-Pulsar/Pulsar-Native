//! The open level editors the AI tools act on.
//!
//! AI tools never touch a level file: they edit the live `LevelEditorState` of
//! an open editor -- exactly what the user edits, shown live -- and only a
//! save (the user's, or `level_editor_save_scene`) writes the file.
//!
//! Editors register themselves once when their panel is built and are dropped
//! from here with it, so the registry never depends on keeping a path key in
//! sync through open / Save As / New Scene. A tool call's file path names one
//! of the open editors, matched against each editor's *current* scene path: a
//! call that names a level no editor shows is refused, and only a call that
//! names no file takes the only open level.

use crate::LevelEditorState;
use engine_backend::scene::lock::SceneLockExt as _;
use plugin_editor_api::DocumentId;
use plugin_manager::tool_bridge::no_file_named;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, RwLock, Weak};

type EditorState = Arc<parking_lot::RwLock<LevelEditorState>>;

struct OpenEditor {
    state: Weak<parking_lot::RwLock<LevelEditorState>>,
    /// When it was last drawn, in [`mark_shown`] order (0: never).
    shown: AtomicU64,
}

impl OpenEditor {
    fn is(&self, state: &EditorState) -> bool {
        self.state.as_ptr() == Arc::as_ptr(state)
    }
}

static OPEN_EDITORS: LazyLock<RwLock<Vec<OpenEditor>>> = LazyLock::new(|| RwLock::new(Vec::new()));

/// Make an open editor reachable by the AI tools. Idempotent.
pub fn register_editor(state: &EditorState) {
    ui_common::file_tabs::install_unsaved_levels(unsaved_naming);
    let mut editors = OPEN_EDITORS.write().unwrap_or_else(|p| p.into_inner());
    editors.retain(|editor| editor.state.strong_count() > 0);
    if !editors.iter().any(|editor| editor.is(state)) {
        editors.push(OpenEditor {
            state: Arc::downgrade(state),
            shown: AtomicU64::new(0),
        });
    }
}

/// An editor was just drawn. A hidden tab is not, so of several editors on one
/// level the last drawn is the one on screen, whether or not its window is the
/// active one (an AI client works from another program's window).
pub(crate) fn mark_shown(state: &EditorState) {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let editors = OPEN_EDITORS.read().unwrap_or_else(|p| p.into_inner());
    if let Some(editor) = editors.iter().find(|editor| editor.is(state)) {
        let now = NEXT.fetch_add(1, Ordering::Relaxed);
        editor.shown.store(now, Ordering::Relaxed);
    }
}

/// The names of the open levels with unsaved changes whose objects, as a save would write
/// them, `names` is true for.
fn unsaved_naming(names: &dyn Fn(&str) -> bool) -> Vec<String> {
    let registry = crate::scene_edit::classes::project_registry();
    let mut found = Vec::new();
    for editor in open_editors() {
        let (scene, name) = {
            let state = editor.read();
            if !state.scene.is_unsaved() {
                continue;
            }
            let file = state.scene.tab_file().and_then(Path::file_name);
            let name = file.map(|name| name.to_string_lossy().into_owned());
            (state.scene.shared_scene(), name)
        };
        let contents = {
            let scene = scene.read_traced();
            crate::scene_edit::level_io::level_contents(&scene.world, &registry)
        };
        if serde_json::to_string(&contents).is_ok_and(|text| names(&text)) {
            found.push(name.unwrap_or_else(|| "The level that has no file yet".into()));
        }
    }
    found
}

/// Forget an editor (its panel is closing).
pub fn unregister_editor(state: &EditorState) {
    let mut editors = OPEN_EDITORS.write().unwrap_or_else(|p| p.into_inner());
    editors.retain(|editor| editor.state.strong_count() > 0 && !editor.is(state));
}

/// Where the load of one level stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LevelLoad {
    /// Its editor is still choosing or loading it.
    Loading,
    /// An editor shows it: the level tools reach it.
    Loaded,
    /// No editor shows it or is about to: a load that ended so has failed.
    NotShown,
}

/// Where the load of the level at `path` stands, for a caller that opened it
/// and waits for it.
pub fn level_load(path: &Path) -> LevelLoad {
    let (mut shown, mut choosing) = (false, false);
    for editor in open_editors() {
        let (file, is_choosing, is_loading) = {
            let state = editor.read();
            let scene = &state.scene;
            let file = scene.tab_file().map(Path::to_path_buf);
            (file, scene.is_choosing(), scene.is_loading())
        };
        if file.is_some_and(|file| same_file(&file, path)) {
            if is_choosing || is_loading {
                return LevelLoad::Loading;
            }
            shown = true;
        }
        // An editor still choosing its level may choose this one.
        choosing |= is_choosing;
    }
    match (shown, choosing) {
        (true, _) => LevelLoad::Loaded,
        (false, true) => LevelLoad::Loading,
        (false, false) => LevelLoad::NotShown,
    }
}

/// Every live level editor, oldest first.
pub fn open_editors() -> Vec<EditorState> {
    let editors = OPEN_EDITORS.read().unwrap_or_else(|p| p.into_inner());
    editors
        .iter()
        .filter_map(|editor| editor.state.upgrade())
        .collect()
}

/// Every live level editor, the last drawn first.
fn editors_by_last_shown() -> Vec<EditorState> {
    let editors = OPEN_EDITORS.read().unwrap_or_else(|p| p.into_inner());
    let mut shown: Vec<(u64, EditorState)> = editors
        .iter()
        .filter_map(|editor| {
            let state = editor.state.upgrade()?;
            Some((editor.shown.load(Ordering::Relaxed), state))
        })
        .collect();
    shown.sort_by_key(|(shown, _)| std::cmp::Reverse(*shown));
    shown.into_iter().map(|(_, state)| state).collect()
}

/// Whether two paths are one file, however each is spelled. A file that is not
/// on disk (an open level that was moved or deleted) is compared by its path.
fn same_file(a: &Path, b: &Path) -> bool {
    let id = |path: &Path| {
        let real = engine_fs::virtual_fs::canonicalize(path);
        DocumentId::for_path(real.as_deref().unwrap_or(path))
    };
    id(a) == id(b)
}

/// The file a call names, in full (a relative path is one in `project`), or
/// `None` when it names no file. A host whose caller named none passes no path,
/// an empty one, the project folder (the tool panel) or [`no_file_named`] (the
/// MCP server).
fn named_level(requested: &Path, project: Option<&Path>) -> Option<PathBuf> {
    if requested.as_os_str().is_empty() {
        return None;
    }
    let Some(project) = project else {
        return Some(requested.to_path_buf());
    };
    // The project may itself be relative (`--project-path` as typed), and then
    // what a host built on it must not be joined to it again.
    let in_project = requested.is_relative()
        && !requested.starts_with(project)
        && !engine_fs::is_cloud_path(requested);
    let path = if in_project {
        project.join(requested)
    } else {
        requested.to_path_buf()
    };
    let unnamed = same_file(&path, project) || same_file(&path, &no_file_named(project));
    (!unnamed).then_some(path)
}

/// Whether every editor shows one and the same saved level.
fn one_level(editors: &[EditorState]) -> bool {
    let levels: Option<Vec<_>> = editors
        .iter()
        .map(|state| state.read().scene.current_scene.clone())
        .collect();
    levels.is_some_and(|levels| levels.windows(2).all(|pair| same_file(&pair[0], &pair[1])))
}

/// Describe an editor for messages: its level path, or that it's unsaved.
fn describe(state: &EditorState) -> String {
    match &state.read().scene.current_scene {
        Some(path) => path.display().to_string(),
        None => "<unsaved new level>".to_string(),
    }
}

/// The editor a tool call is for.
///
/// A call that names a file gets the editor showing that level, or an error:
/// never another level, whether or not the file exists. A call that names none
/// (see `named_level`) gets the only open level, which is how a never-saved one
/// is reached. Where several editors show the level, the one on screen is taken.
/// Errors list the open levels.
pub fn find_editor(requested: Option<&Path>) -> Result<EditorState, String> {
    let project = engine_state::get_project_path().map(PathBuf::from);
    find_editor_in(requested, project.as_deref())
}

fn find_editor_in(requested: Option<&Path>, project: Option<&Path>) -> Result<EditorState, String> {
    let editors = editors_by_last_shown();
    if editors.is_empty() {
        return Err(
            "No level is open in the Level Editor. Open one with editor_open_file (in the \
             editor's chat: open_file_in_default_editor)."
                .to_string(),
        );
    }
    let requested = requested.and_then(|path| named_level(path, project));
    let found = match &requested {
        Some(requested) => editors.iter().find(|state| {
            let level = state.read().scene.current_scene.clone();
            level.is_some_and(|level| same_file(&level, requested))
        }),
        None => (editors.len() == 1 || one_level(&editors)).then(|| &editors[0]),
    };
    if let Some(state) = found {
        return Ok(state.clone());
    }
    let mut open: Vec<String> = editors.iter().map(describe).collect();
    open.sort();
    open.dedup();
    Err(match requested {
        Some(path) => format!(
            "{} is not open in the Level Editor, so nothing was done. Open levels: {}. Pass the \
             path of an open level, open this one first, or name no file to act on the only \
             open level.",
            path.display(),
            open.join(", ")
        ),
        None => format!(
            "Several levels are open; pass the file path of one: {}",
            open.join(", ")
        ),
    })
}

/// The open editors are one list for the process: a test that registers one, or
/// asks which are open, holds this for its whole duration.
#[cfg(test)]
pub(super) fn registry_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene_edit::Transform;

    /// A registered editor showing `level` (`None`: a never-saved level).
    fn open_editor(level: Option<&Path>) -> EditorState {
        let state = Arc::new(parking_lot::RwLock::new(LevelEditorState::new()));
        state.write().scene.current_scene = level.map(Path::to_path_buf);
        register_editor(&state);
        state
    }

    /// What a host passes for a call that named no file.
    fn unnamed(project: &Path) -> [Option<PathBuf>; 4] {
        [
            None,
            Some(PathBuf::new()),
            Some(project.to_path_buf()),
            Some(no_file_named(project)),
        ]
    }

    #[test]
    fn a_named_level_is_the_level_or_the_call_fails() {
        let _registry = registry_lock();
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path();
        let (open, closed) = (project.join("Open.level"), project.join("Closed.level"));
        std::fs::write(&open, "{}").unwrap();
        std::fs::write(&closed, "{}").unwrap();
        let editor = open_editor(Some(&open));
        // A mistyped name, and a level that exists but is not open.
        for wrong in [project.join("Opne.level"), closed, "Opne.level".into()] {
            let error = find_editor_in(Some(&wrong), Some(project)).err();
            let error = error.unwrap_or_else(|| panic!("{} was taken", wrong.display()));
            assert!(error.contains("is not open"), "{error}");
            assert!(error.contains(&open.display().to_string()), "{error}");
        }
        for none in unnamed(project) {
            let found = find_editor_in(none.as_deref(), Some(project)).unwrap();
            assert!(Arc::ptr_eq(&found, &editor), "{none:?}");
        }
        unregister_editor(&editor);
    }

    #[test]
    fn no_file_is_not_a_choice_among_several_levels_or_none() {
        let _registry = registry_lock();
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path();
        for none in unnamed(project) {
            let error = find_editor_in(none.as_deref(), Some(project))
                .err()
                .unwrap();
            assert!(error.contains("No level is open"), "{error}");
        }
        let saved = open_editor(Some(&project.join("A.level")));
        let unsaved = open_editor(None);
        for none in unnamed(project) {
            let error = find_editor_in(none.as_deref(), Some(project))
                .err()
                .unwrap();
            assert!(error.contains("Several levels"), "{error}");
            assert!(error.contains("<unsaved new level>"), "{error}");
        }
        unregister_editor(&saved);
        // The never-saved level alone: reached by naming no file, not by a guess.
        for none in unnamed(project) {
            let found = find_editor_in(none.as_deref(), Some(project)).unwrap();
            assert!(Arc::ptr_eq(&found, &unsaved), "{none:?}");
        }
        let guess = Path::new("untitled.level");
        assert!(find_editor_in(Some(guess), Some(project)).is_err());
        unregister_editor(&unsaved);
    }

    #[test]
    fn a_level_is_loaded_once_its_editor_has_read_it() {
        let _registry = registry_lock();
        let dir = tempfile::tempdir().unwrap();
        let level = dir.path().join("Town.level");
        std::fs::write(&level, "{}").unwrap();
        assert_eq!(level_load(&level), LevelLoad::NotShown);
        let editor = open_editor(None);
        editor.write().scene.expect_opening(None);
        assert_eq!(level_load(&level), LevelLoad::Loading, "may be chosen");
        editor.write().scene.begin_opening(Some(level.clone()));
        assert_eq!(level_load(&level), LevelLoad::Loading);
        editor.write().scene.current_scene = Some(level.clone());
        editor.write().scene.finish_opening(Some(&level));
        assert_eq!(level_load(&level), LevelLoad::Loaded);
        // A load that failed leaves no level behind.
        editor.write().scene.current_scene = None;
        editor.write().scene.begin_opening(Some(level.clone()));
        editor.write().scene.finish_opening(Some(&level));
        assert_eq!(level_load(&level), LevelLoad::NotShown);
        unregister_editor(&editor);
    }

    #[test]
    fn a_relative_project_path_is_not_joined_twice() {
        let project = Path::new("examples/game");
        for none in unnamed(project).into_iter().flatten() {
            assert_eq!(named_level(&none, Some(project)), None, "{none:?}");
        }
        let level = project.join("Town.level");
        for spelling in [level.as_path(), Path::new("Town.level")] {
            assert_eq!(named_level(spelling, Some(project)), Some(level.clone()));
        }
    }

    #[test]
    fn one_level_may_be_spelled_several_ways() {
        let _registry = registry_lock();
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path();
        std::fs::create_dir(project.join("levels")).unwrap();
        let level = project.join("levels").join("Town.level");
        std::fs::write(&level, "{}").unwrap();
        let editor = open_editor(Some(&level));
        let other = open_editor(Some(&project.join("Other.level")));
        let mut spellings = vec![
            level.clone(),
            PathBuf::from("levels/Town.level"),
            PathBuf::from("./levels/../levels/Town.level"),
        ];
        if cfg!(windows) {
            spellings.push(r"levels\Town.level".into());
            spellings.push(level.display().to_string().replace('\\', "/").into());
            spellings.push(PathBuf::from("LEVELS/town.LEVEL"));
        }
        let assert_found = |spellings: &[PathBuf]| {
            for spelling in spellings {
                let found = find_editor_in(Some(spelling), Some(project));
                let found = found.unwrap_or_else(|error| panic!("{error}"));
                assert!(Arc::ptr_eq(&found, &editor), "{}", spelling.display());
            }
        };
        assert_found(&spellings);

        // Moved while open: the editor still holds the old path, so that names
        // it, and the new one names a level that is not open.
        let moved = project.join("Moved.level");
        std::fs::rename(&level, &moved).unwrap();
        // `..` is only resolved by path alone on Windows.
        spellings.retain(|path| cfg!(windows) || !path.to_string_lossy().contains(".."));
        assert_found(&spellings);
        assert!(find_editor_in(Some(&moved), Some(project)).is_err());
        unregister_editor(&editor);
        unregister_editor(&other);
    }

    #[test]
    fn an_unsaved_level_says_that_it_uses_a_file() {
        use crate::commands::{execute_command, SceneCommand};
        let _registry = registry_lock();
        let state = Arc::new(parking_lot::RwLock::new(LevelEditorState::new()));
        register_editor(&state);
        let data = serde_json::json!({
            "id": "", "name": "Rock", "object_type": "Empty", "transform": Transform::default(),
            "visible": true, "locked": false, "parent": null, "children": [], "scene_path": "",
            "props": { "file": "only/in_this_test.mesh" },
        });
        let data = serde_json::from_value(data).unwrap();
        let naming = || unsaved_naming(&|text| text.contains("only/in_this_test.mesh"));
        assert!(naming().is_empty());
        let parent_id = None;
        execute_command(
            &mut state.write(),
            SceneCommand::AddObject { data, parent_id },
        );
        assert_eq!(naming(), ["The level that has no file yet"]);
        unregister_editor(&state);
    }
}
