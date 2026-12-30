//! The open level editors the AI tools act on.
//!
//! AI tools never touch a level file: they edit the live `LevelEditorState` of
//! an open editor -- exactly what the user edits, shown live -- and only a
//! save (the user's, or `level_editor_save_scene`) writes the file.
//!
//! Editors register themselves once when their panel is built and are dropped
//! from here with it, so the registry never depends on keeping a path key in
//! sync through open / Save As / New Scene. A tool call's file path is only a
//! way to pick one of several open editors, matched against each editor's
//! *current* scene path.

use crate::LevelEditorState;
use std::path::Path;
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

/// Forget an editor (its panel is closing).
pub fn unregister_editor(state: &EditorState) {
    let mut editors = OPEN_EDITORS.write().unwrap_or_else(|p| p.into_inner());
    editors.retain(|editor| editor.state.strong_count() > 0 && !editor.is(state));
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

fn same_file(a: &Path, b: &Path) -> bool {
    match (
        engine_fs::virtual_fs::canonicalize(a),
        engine_fs::virtual_fs::canonicalize(b),
    ) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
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
/// `requested` picks the editor showing that level. With no usable path --
/// none given, or one that isn't an existing file, e.g. for a level that was
/// never saved -- the call goes to the only open level. Where several editors
/// show the level, the one on screen is taken. Naming a real level that isn't
/// open, or leaving the choice ambiguous, is an error that lists the open
/// levels.
pub fn find_editor(requested: Option<&Path>) -> Result<EditorState, String> {
    let editors = editors_by_last_shown();
    if editors.is_empty() {
        return Err(
            "No level is open in the Level Editor. Open one with open_file_in_default_editor."
                .to_string(),
        );
    }
    if let Some(requested) = requested {
        let matching = editors.iter().find(|state| {
            state
                .read()
                .scene
                .current_scene
                .as_deref()
                .is_some_and(|open| same_file(open, requested))
        });
        if let Some(state) = matching {
            return Ok(state.clone());
        }
    }
    let names_a_real_file = requested.is_some_and(engine_fs::virtual_fs::is_file);
    if !names_a_real_file && (editors.len() == 1 || one_level(&editors)) {
        return Ok(editors[0].clone());
    }
    let mut open: Vec<String> = editors.iter().map(describe).collect();
    open.sort();
    open.dedup();
    Err(match requested.filter(|_| names_a_real_file) {
        Some(path) => format!(
            "{} is not open in the Level Editor. Open levels: {}. Open it with \
             open_file_in_default_editor, or pass the path of an open level.",
            path.display(),
            open.join(", ")
        ),
        None => format!(
            "Several levels are open; pass the file path of one: {}",
            open.join(", ")
        ),
    })
}
