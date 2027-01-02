//! Renaming and moving files that others name by their path: those get the new path
//! (`pulsar_content::MovedReferences`).

use std::path::{Path, PathBuf};

use gpui::{AnyWindowHandle, App, Context};
use pulsar_content::MovedReferences;
use rust_i18n::t;
use ui::notification::Notification;
use ui::ContextModal as _;
use ui_common::file_tabs;

use crate::components::FileManagerDrawer;

/// The most files a message names.
const NAMED: usize = 5;

type Moves = Vec<(PathBuf, PathBuf)>;

impl FileManagerDrawer {
    /// [`Self::rename_path`], which also gives the files that name `old` its new path. It
    /// refuses a bad name at once, and renames when those files are found: `then` gets the
    /// new path.
    pub fn rename_updating(
        &mut self,
        old: &Path,
        new_name: &str,
        cx: &mut Context<Self>,
        then: impl FnOnce(PathBuf, &mut Context<Self>) + 'static,
    ) -> Result<(), String> {
        let new = self.may_rename(old, new_name, cx)?;
        if new == old {
            return Ok(());
        }
        let (old, new_name) = (old.to_path_buf(), new_name.to_owned());
        self.move_updating(vec![(old.clone(), new)], cx, move |drawer, cx| match drawer
            .rename_path(&old, &new_name, cx)
        {
            Ok(new) => {
                then(new.clone(), cx);
                vec![(old, new)]
            }
            Err(error) => {
                tracing::error!(?old, "Rename failed: {error}");
                Vec::new()
            }
        });
        Ok(())
    }

    /// Find what names `moves`, have `go` do them, then give those files the new paths. `go`
    /// returns the moves it did. Nothing is moved while an open document would write an old
    /// path back: the person is told which one.
    pub(crate) fn move_updating(
        &mut self,
        moves: Moves,
        cx: &mut Context<Self>,
        go: impl FnOnce(&mut Self, &mut Context<Self>) -> Moves + 'static,
    ) {
        let Some(root) = self.project_path.clone() else {
            go(self, cx);
            return;
        };
        // Asked again while the first is looked into.
        if moves.iter().any(|(from, _)| self.moving.contains(from)) {
            return;
        }
        let items: Vec<PathBuf> = moves.iter().map(|(from, _)| from.clone()).collect();
        self.moving.extend(items.iter().cloned());
        let window = cx.active_window();
        let project = root.clone();
        let (tx, rx) = smol::channel::bounded(1);
        editor_task_queue::global().submit(
            editor_task_queue::TaskDescription::new(
                "Find what uses the moved files",
                "fs",
                editor_task_queue::TaskDuration::Short,
            ),
            move |ctx| {
                ctx.set_phase("Reading the project's files");
                let generated = asset_preparation::derived_files();
                let found = MovedReferences::find(&root, &moves, &|file| generated.contains(file));
                let found = found.map(|found| {
                    let unsaved = file_tabs::unsaved_levels_naming(&|text| found.is_named_in(text));
                    (found, unsaved)
                });
                let _ = tx.send_blocking(found);
                Ok(())
            },
        );
        cx.spawn(async move |drawer, cx| {
            let found = rx
                .recv()
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("the search did not finish")));
            let _ = drawer.update(cx, |drawer, cx| {
                for item in &items {
                    drawer.moving.remove(item);
                }
                let found = match found {
                    Ok((found, unsaved)) => {
                        let refused = unsaved
                            .first()
                            .map(|level| file_tabs::save_first(level))
                            .or_else(|| file_tabs::update_refused(&found.users, cx));
                        if let Some(reason) = refused {
                            file_tabs::say_refused(reason, cx);
                            return;
                        }
                        Some(found)
                    }
                    // Moving it back undoes it, so it is not held back.
                    Err(error) => {
                        let error = format!("{error:#}");
                        let message = t!("FileManager.ReferencesFailed", error = error);
                        say(window, Notification::warning(message.to_string()), cx);
                        None
                    }
                };
                let moved = go(drawer, cx);
                follow_imports(project, &moved);
                if let Some(found) = found.filter(|_| !moved.is_empty()) {
                    drawer.update_references(found, moved, window, cx);
                }
            });
        })
        .detach();
    }

    /// Write the new paths into the files `found`, and say what was done.
    fn update_references(
        &mut self,
        found: MovedReferences,
        moved: Moves,
        window: Option<AnyWindowHandle>,
        cx: &mut Context<Self>,
    ) {
        if found.users.is_empty() && found.by_hand.is_empty() {
            return;
        }
        let root = self.project_path.clone().unwrap_or_default();
        let by_hand = found.by_hand.clone();
        let done = editor_task_queue::writes::write_to(
            found.users.clone(),
            "Update what uses the moved files",
            move || found.update(&moved),
        );
        cx.spawn(async move |_, cx| {
            let updated = match done.await {
                Ok(updated) => updated,
                Err(error) => {
                    tracing::error!("the references of the moved files: {error}");
                    return;
                }
            };
            for path in &updated.changed {
                tracing::info!(path = %path.display(), "names a moved file by its new path");
            }
            for (path, error) in &updated.failed {
                tracing::error!(path = %path.display(), "still names a moved file by its old path: {error}");
            }
            let left: Vec<String> = updated
                .failed
                .iter()
                .map(|(path, _)| path)
                .chain(&by_hand)
                .map(|path| path.strip_prefix(&root).unwrap_or(path).display().to_string())
                .collect();
            cx.update(|cx| {
                if !updated.changed.is_empty() {
                    let count = updated.changed.len();
                    let message = t!("FileManager.PathsUpdated", count = count);
                    say(window, Notification::success(message.to_string()), cx);
                }
                if !left.is_empty() {
                    let mut files = left[..left.len().min(NAMED)].join(", ");
                    if left.len() > NAMED {
                        let more = t!("FileManager.MoreFiles", count = left.len() - NAMED);
                        files = format!("{files} {more}");
                    }
                    let message = t!("FileManager.PathsNotUpdated", files = files);
                    // It has to be read: some files are to be changed by hand.
                    let message = Notification::warning(message.to_string()).autohide(false);
                    say(window, message, cx);
                }
            });
        })
        .detach();
    }
}

/// Have the import records of `project` name what was `moved` by its new path, so that
/// the next import of a source updates its assets where they are now.
fn follow_imports(project: PathBuf, moved: &[(PathBuf, PathBuf)]) {
    if moved.is_empty() {
        return;
    }
    let moved = moved.to_vec();
    // Nothing waits for it: a failure is in the log.
    drop(editor_task_queue::writes::write_to(
        vec![asset_import::db::path(&project)],
        "Update the import records of the moved files",
        move || {
            if let Err(error) = asset_import::follow_moves(&project, &moved) {
                tracing::error!("the import records still name the old paths: {error}");
            }
        },
    ));
}

/// Show `message` in `window`, unless it is closed or shows none.
pub(crate) fn say(window: Option<AnyWindowHandle>, message: Notification, cx: &mut App) {
    let shown = window.map(|window| {
        window.update(cx, |_, window, cx| {
            if window.root::<ui::Root>().flatten().is_some() {
                window.push_notification(message, cx);
            }
        })
    });
    if let Some(Err(error)) = shown {
        tracing::warn!("a message about moved files could not be shown: {error}");
    }
}
