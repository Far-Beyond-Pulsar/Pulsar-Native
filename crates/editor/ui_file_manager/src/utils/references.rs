//! The References view (which files use an asset, and which it uses) and the
//! warning when a delete would take something other files still use.

use std::path::{Path, PathBuf};

use anyhow::Result;
use asset_import::TRASH_DIR;
use gpui::{
    div, prelude::FluentBuilder as _, px, AnyElement, Context, InteractiveElement as _,
    IntoElement as _, ParentElement as _, StatefulInteractiveElement as _, Styled as _, WeakEntity,
    Window,
};
use pulsar_content::References;
use rust_i18n::t;
use ui::button::ButtonVariant;
use ui::modal::ModalButtonProps;
use ui::notification::Notification;
use ui::{v_flex, ActiveTheme as _, ContextModal as _};

use crate::components::FileManagerDrawer;
use crate::utils::actions::ShowReferences;
use crate::utils::cloud_join;

/// The most files one list of a dialog names; the rest are counted.
const LISTED: usize = 100;

pub(crate) fn handle_show_references(
    d: &mut FileManagerDrawer,
    action: &ShowReferences,
    window: &mut Window,
    cx: &mut Context<FileManagerDrawer>,
) {
    let Some(root) = d.project_path.clone() else {
        return;
    };
    let targets: Vec<PathBuf> = if action.item_path.is_empty() {
        d.selected_items.iter().cloned().collect()
    } else {
        vec![PathBuf::from(&action.item_path)]
    };
    let Some(first) = targets.first() else {
        return;
    };
    let name = first
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    d.find_references(targets, window, cx, move |_, found, window, cx| {
        let found = match found {
            Ok(found) => found,
            Err(error) => {
                let message = t!("FileManager.ReferencesFailed", error = format!("{error:#}"));
                window.push_notification(Notification::error(message.to_string()), cx);
                return;
            }
        };
        let drawer = cx.weak_entity();
        let title = t!("FileManager.ReferencesTitle", name = name).to_string();
        window.open_modal(cx, move |modal, _, cx| {
            modal.alert().width(px(520.)).title(title.clone()).child(
                v_flex()
                    .gap_3()
                    .child(section(
                        "used-by",
                        t!("FileManager.UsedBy").to_string(),
                        &found.used_by,
                        &root,
                        &drawer,
                        cx,
                    ))
                    .child(section(
                        "uses",
                        t!("FileManager.Uses").to_string(),
                        &found.uses,
                        &root,
                        &drawer,
                        cx,
                    )),
            )
        });
    });
}

/// Read what the files of the project at `root` name before anyone asks, so
/// the first delete does not wait for the whole project to be read.
pub(crate) fn read_ahead(root: PathBuf) {
    // A remote file has no modification time, so nothing read from it is kept: reading ahead
    // would only download the project.
    if engine_fs::virtual_fs::is_remote() || engine_fs::is_cloud_path(&root) {
        return;
    }
    editor_task_queue::global().submit(
        editor_task_queue::TaskDescription::new(
            "Read asset references",
            "fs",
            editor_task_queue::TaskDuration::Long,
        ),
        move |ctx| {
            ctx.set_phase("Reading the project's files");
            if let Err(error) = pulsar_content::read_references_ahead(&root) {
                // The search itself says so when someone asks for one.
                tracing::warn!("could not read the project's references: {error:#}");
            }
            Ok(())
        },
    );
}

/// The references to and from `targets`, as the drawer and the
/// `asset_references` tool show them. Reads the project: not for a thread that
/// draws or takes input.
pub(crate) fn search(root: &Path, targets: &[PathBuf]) -> Result<References> {
    let generated = asset_preparation::derived_files();
    pulsar_content::references(root, targets, &|file| generated.contains(file))
}

impl FileManagerDrawer {
    /// Delete `paths`, first asking if files outside them still use any of
    /// them. What is in the trash already goes without the question.
    pub fn delete_asking(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.project_path.clone() else {
            return;
        };
        let trash = cloud_join(&root, TRASH_DIR);
        // One search per item: Delete pressed again while it runs does nothing.
        let paths: Vec<PathBuf> = paths
            .into_iter()
            .filter(|path| !self.checking_delete.contains(path))
            .collect();
        if paths.iter().all(|path| path.starts_with(&trash)) {
            self.delete_paths(&paths, window, cx);
            return;
        }
        self.checking_delete.extend(paths.iter().cloned());
        self.find_references(paths.clone(), window, cx, move |d, found, window, cx| {
            for path in &paths {
                d.checking_delete.remove(path);
            }
            let used_by = match found {
                Ok(found) => {
                    if !found.unchecked.is_empty() {
                        let files: Vec<String> = found
                            .unchecked
                            .iter()
                            .take(5)
                            .map(|path| path.display().to_string())
                            .collect();
                        let message = t!("FileManager.ReferencesFailed", error = files.join(", "));
                        window.push_notification(Notification::warning(message.to_string()), cx);
                    }
                    found.used_by
                }
                // The delete goes to the trash and can be undone, so it is
                // not held back; the person is told it was not checked.
                Err(error) => {
                    let message = t!("FileManager.ReferencesFailed", error = format!("{error:#}"));
                    window.push_notification(Notification::warning(message.to_string()), cx);
                    Vec::new()
                }
            };
            if used_by.is_empty() {
                d.delete_paths(&paths, window, cx);
                return;
            }
            let drawer = cx.weak_entity();
            window.open_modal(cx, move |modal, _, cx| {
                let (confirmed, paths) = (drawer.clone(), paths.clone());
                modal
                    .confirm()
                    .width(px(520.))
                    .title(t!("FileManager.StillUsedTitle").to_string())
                    .child(section(
                        "used-by",
                        t!("FileManager.StillUsedBody").to_string(),
                        &used_by,
                        &root,
                        &drawer,
                        cx,
                    ))
                    .button_props(
                        ModalButtonProps::default()
                            .ok_text(t!("FileManager.DeleteAnyway").to_string())
                            .ok_variant(ButtonVariant::Danger),
                    )
                    .on_ok(move |_, window, cx| {
                        let _ = confirmed.update(cx, |d, cx| d.delete_paths(&paths, window, cx));
                        true
                    })
            });
        });
    }

    /// Search the project for the references of `targets` in a task, then
    /// hand them to `done`.
    fn find_references(
        &mut self,
        targets: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
        done: impl FnOnce(&mut Self, Result<References>, &mut Window, &mut Context<Self>) + 'static,
    ) {
        let Some(root) = self.project_path.clone() else {
            return;
        };
        let (tx, rx) = smol::channel::bounded(1);
        editor_task_queue::global().submit(
            editor_task_queue::TaskDescription::new(
                "Find references",
                "fs",
                editor_task_queue::TaskDuration::Short,
            ),
            move |ctx| {
                ctx.set_phase("Reading the project's files");
                let _ = tx.send_blocking(search(&root, &targets));
                Ok(())
            },
        );
        cx.spawn_in(window, async move |drawer, cx| {
            let found = rx
                .recv()
                .await
                .unwrap_or_else(|_| Err(anyhow::anyhow!("the search did not finish")));
            let _ = drawer.update_in(cx, |drawer, window, cx| done(drawer, found, window, cx));
        })
        .detach();
    }
}

/// A heading and the files under it; clicking one shows it in the drawer.
fn section(
    id: &'static str,
    heading: String,
    files: &[PathBuf],
    root: &Path,
    drawer: &WeakEntity<FileManagerDrawer>,
    cx: &mut gpui::App,
) -> AnyElement {
    let muted = cx.theme().muted_foreground;
    let hover = cx.theme().secondary;
    let rows = files.iter().take(LISTED).enumerate().map(|(index, path)| {
        let label = path.strip_prefix(root).unwrap_or(path);
        let label = label.to_string_lossy().replace('\\', "/");
        let (drawer, path) = (drawer.clone(), path.clone());
        div()
            .id((id, index))
            .px_2()
            .py_0p5()
            .rounded_sm()
            .text_sm()
            .cursor_pointer()
            .hover(move |style| style.bg(hover))
            .child(label)
            .on_click(move |_, window, cx| {
                window.close_modal(cx);
                let path = path.clone();
                let _ = drawer.update(cx, |drawer, cx| drawer.reveal(path, cx));
            })
    });
    let more = files.len().saturating_sub(LISTED);
    v_flex()
        .gap_1()
        .child(div().text_sm().text_color(muted).child(heading))
        .child(
            v_flex()
                .id(id)
                .max_h(px(220.))
                .overflow_y_scroll()
                .children(rows),
        )
        .when(files.is_empty(), |list| {
            list.child(
                div()
                    .px_2()
                    .text_sm()
                    .child(t!("FileManager.NoReferences").to_string()),
            )
        })
        .when(more > 0, |list| {
            list.child(
                div()
                    .px_2()
                    .text_sm()
                    .text_color(muted)
                    .child(t!("FileManager.MoreFiles", count = more).to_string()),
            )
        })
        .into_any_element()
}
