//! Before anything of a project loads: ask whether the user trusts it, unless
//! they already said so on this computer
//! ([`ProjectTrust`](pulsar_project_trust::ProjectTrust), kept outside every
//! project). Nothing in the project is read until they answer.

use std::{
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

use gpui::{prelude::*, *};
use pulsar_project_trust::ProjectTrust;
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, ActiveTheme as _,
};
use ui_common::PulsarWindowExt as _;
use window_manager::{PulsarWindow, WindowConfig};

use crate::upgrade::check_version;

type OnComplete = Arc<dyn Fn(PathBuf, &mut gpui::App) + Send + Sync>;

/// The project the command line said to open without asking.
static FOR_THIS_RUN: OnceLock<PathBuf> = OnceLock::new();

/// Open `path` without asking, in this process only: nothing is remembered.
pub fn trust_for_this_run(path: PathBuf) {
    let _ = FOR_THIS_RUN.set(path);
}

/// Open the project at `path`: ask first if the user has not trusted it yet,
/// then check the engine version and load. With `skip_notice` (scripted runs,
/// where nobody can answer) an untrusted project is not opened, and the editor
/// quits.
///
/// The returned task ends once the next window is open: closing the app's last
/// window quits it, so a caller that closes its own window does it after the
/// task, and any other detaches it.
#[must_use]
pub fn open_checked(
    path: PathBuf,
    on_complete: OnComplete,
    skip_notice: bool,
    cx: &mut gpui::App,
) -> gpui::Task<()> {
    let trusted = cx.background_executor().spawn({
        let path = path.clone();
        async move {
            in_task("Check that the project is trusted", || {
                if !engine_fs::is_cloud_path(&path) {
                    engine_fs::virtual_fs::reset_to_local();
                }
                Ok(is_trusted(
                    &path,
                    FOR_THIS_RUN.get().map(PathBuf::as_path),
                    &ProjectTrust::user_opening(),
                    &ProjectTrust::user(),
                ))
            })
        }
    });
    cx.spawn(async move |cx| {
        let trusted = trusted.await;
        let next = cx.update(|cx| match trusted {
            Ok(true) => Some(check_version(path, on_complete, skip_notice, cx)),
            Ok(false) if skip_notice => {
                tracing::error!(
                    "the project was not opened: it is not trusted on this computer. \
                     Open it once and choose to trust it, or pass --trust-project with --project-path"
                );
                cx.quit();
                None
            }
            Ok(false) => {
                TrustNotice::open((path, on_complete), cx);
                None
            }
            Err(error) => {
                tracing::error!(%error, "the project was not opened");
                cx.quit();
                None
            }
        });
        if let Some(next) = next {
            next.await;
        }
    })
}

/// Whether `path` opens without asking. Allowing a project's native code is a
/// wider consent than opening it, so it counts too.
fn is_trusted(
    path: &Path,
    for_this_run: Option<&Path>,
    opened: &ProjectTrust,
    native: &ProjectTrust,
) -> bool {
    for_this_run == Some(path) || opened.allows(path) || native.allows(path)
}

fn in_task<T>(name: &str, work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let description = editor_task_queue::TaskDescription::foreground(name, "project");
    editor_task_queue::scope(description, |_| work())
}

struct TrustNotice {
    path: PathBuf,
    on_complete: OnComplete,
    saving: bool,
    error: Option<SharedString>,
}

impl TrustNotice {
    fn trust(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.saving = true;
        cx.notify();
        let path = self.path.clone();
        let saved = cx.background_executor().spawn(async move {
            in_task("Remember the trusted project", || {
                ProjectTrust::user_opening().allow(&path)
            })
        });
        cx.spawn_in(window, async move |this, cx| {
            let saved = saved.await;
            let opened = this.update_in(cx, |this, _, cx| match saved {
                Ok(()) => Some(check_version(
                    this.path.clone(),
                    this.on_complete.clone(),
                    false,
                    cx,
                )),
                Err(error) => {
                    tracing::warn!(%error, "the trusted project was not saved");
                    this.saving = false;
                    this.error = Some(error.into());
                    cx.notify();
                    None
                }
            });
            // This can be the only window: it goes once the next one is open.
            if let Ok(Some(opened)) = opened {
                opened.await;
                cx.update(|window, _| window.remove_window()).ok();
            }
        })
        .detach();
    }
}

#[window_manager::register_window]
impl PulsarWindow for TrustNotice {
    type Params = (PathBuf, OnComplete);

    fn window_name() -> &'static str {
        "ProjectTrustNotice"
    }

    fn window_options(_: &Self::Params) -> WindowOptions {
        WindowConfig::dialog(560.0, 320.0)
    }

    fn build(params: Self::Params, _: &mut Window, cx: &mut gpui::App) -> Entity<Self> {
        let (path, on_complete) = params;
        cx.new(|_| Self {
            path,
            on_complete,
            saving: false,
            error: None,
        })
    }
}

impl Render for TrustNotice {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cancel = Button::new("trust-cancel")
            .label("Don't open")
            .on_click(|_, window, cx| {
                // With no other window there is nothing left to do.
                if cx.windows().len() <= 1 {
                    cx.quit();
                } else {
                    window.remove_window();
                }
            });
        let buttons = h_flex().w_full().justify_end().gap_2();
        let buttons = if self.saving {
            buttons.child("Opening the project…")
        } else {
            buttons.child(cancel).child(
                Button::new("trust-open")
                    .primary()
                    .label("Trust and open")
                    .on_click(cx.listener(|this, _, window, cx| this.trust(window, cx))),
            )
        };

        v_flex()
            .size_full()
            .gap_4()
            .p_5()
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Do you trust this project?"),
            )
            .child(div().text_sm().child(self.path.display().to_string()))
            .child(div().text_sm().child(
                "A project can bring code and tools that run on this computer with your rights. \
                 Open it only if you trust where it came from. Pulsar asks once for each project.",
            ))
            .child(div().flex_1().children(self.error.clone().map(|error| {
                div()
                    .text_sm()
                    .text_color(cx.theme().danger)
                    .child(format!("Could not remember your answer: {error}"))
            })))
            .child(buttons)
    }
}

#[cfg(test)]
mod tests {
    // Named imports: `super::*` would bring in gpui's `test` attribute.
    use super::{is_trusted, ProjectTrust};

    #[test]
    fn a_project_opens_without_asking_only_once_the_user_said_so() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let opened = ProjectTrust::opening_at(dir.path().join("opened.json"));
        let native = ProjectTrust::at(dir.path().join("native.json"));
        let trusted = |for_this_run| is_trusted(&project, for_this_run, &opened, &native);

        assert!(!trusted(None));
        assert!(!trusted(Some(dir.path())), "another folder was named");
        assert!(trusted(Some(project.as_path())));
        assert!(!trusted(None), "nothing was remembered");

        native.allow(&project).unwrap();
        assert!(trusted(None));
        native.revoke(&project).unwrap();
        opened.allow(&project).unwrap();
        assert!(trusted(None));
    }
}
