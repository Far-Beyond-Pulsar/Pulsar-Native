//! Before a project loads: when another engine version last opened it, say so
//! and back it up (`pulsar_project::engine_record`). Nothing that could change
//! the project runs until then.

use std::{path::Path, path::PathBuf, sync::Arc};

use gpui::{prelude::*, *};
use pulsar_project::engine_record::{self, Compared};
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex, v_flex, ActiveTheme as _,
};
use ui_common::PulsarWindowExt as _;
use window_manager::{PulsarWindow, WindowConfig};

use crate::LoadingScreen;

type OnComplete = Arc<dyn Fn(PathBuf, &mut gpui::App) + Send + Sync>;

/// The engine version check, then the loading screen ([`crate::open_checked`]
/// comes first). With `skip_notice` (scripted runs) the backup is made without
/// asking, and a backup that fails quits.
///
/// The window opens only once the project's version has been read. The
/// returned task ends then: closing the app's last window quits it, so a caller
/// that closes its own window does it after the task, and any other detaches it.
#[must_use]
pub(crate) fn check_version(
    path: PathBuf,
    on_complete: OnComplete,
    skip_notice: bool,
    cx: &mut gpui::App,
) -> gpui::Task<()> {
    // A cloud project lives on its server: there is nothing here to copy.
    if engine_fs::is_cloud_path(&path) {
        LoadingScreen::open((path, on_complete), cx);
        return gpui::Task::ready(());
    }
    let compared = cx.background_executor().spawn({
        let path = path.clone();
        async move {
            in_task("Check the project's engine version", || {
                engine_fs::virtual_fs::reset_to_local();
                Ok(engine_record::compare(
                    &path,
                    &package_manager::engine_version(),
                ))
            })
        }
    });
    cx.spawn(async move |cx| {
        let compared = compared.await;
        match compared {
            Ok(Compared::Current) => {
                cx.update(|cx| LoadingScreen::open((path, on_complete), cx));
            }
            Ok(compared) if skip_notice => {
                let backed_up = cx.background_executor().spawn({
                    let path = path.clone();
                    async move { back_up_and_record(&path, &compared) }
                });
                let backed_up = backed_up.await;
                cx.update(|cx| match backed_up {
                    Ok(()) => LoadingScreen::open((path, on_complete), cx),
                    Err(error) => {
                        tracing::error!(%error, "the project was not opened: its backup failed");
                        cx.quit();
                    }
                });
            }
            Ok(compared) => {
                cx.update(|cx| UpgradeNotice::open((path, on_complete, compared), cx));
            }
            Err(error) => {
                tracing::error!(%error, "the project was not opened");
                cx.update(|cx| cx.quit());
            }
        }
    })
}

fn in_task<T>(name: &str, work: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    let description = editor_task_queue::TaskDescription::foreground(name, "project");
    editor_task_queue::scope(description, |_| work())
}

fn back_up_and_record(path: &Path, compared: &Compared) -> Result<(), String> {
    in_task("Back up the project", || {
        let running = package_manager::engine_version();
        let from = match compared {
            Compared::Older(version) | Compared::Newer(version) => Some(version),
            Compared::Current | Compared::Unrecorded => None,
        };
        let backup =
            engine_record::back_up(path, from, &running).map_err(|error| error.to_string())?;
        tracing::info!("The project is backed up to {}", backup.display());
        engine_record::record(path, &running).map_err(|error| error.to_string())
    })
}

enum State {
    Asking,
    BackingUp,
    Failed(SharedString),
}

struct UpgradeNotice {
    path: PathBuf,
    on_complete: OnComplete,
    compared: Compared,
    state: State,
}

impl UpgradeNotice {
    fn back_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state = State::BackingUp;
        cx.notify();
        let path = self.path.clone();
        let compared = self.compared.clone();
        let backed_up = cx
            .background_executor()
            .spawn(async move { back_up_and_record(&path, &compared) });
        cx.spawn_in(window, async move |this, cx| {
            let backed_up = backed_up.await;
            this.update_in(cx, |this, window, cx| match backed_up {
                Ok(()) => this.load(window, cx),
                Err(error) => {
                    tracing::warn!(%error, "the project's backup failed");
                    this.state = State::Failed(error.into());
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    fn load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let params = (self.path.clone(), self.on_complete.clone());
        LoadingScreen::open(params, cx);
        window.remove_window();
    }

    /// Record the running engine without a copy, as the user chose.
    fn load_without_backup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state = State::BackingUp;
        cx.notify();
        let path = self.path.clone();
        let recorded = cx.background_executor().spawn(async move {
            in_task("Record the engine version", || {
                engine_record::record(&path, &package_manager::engine_version())
                    .map_err(|error| error.to_string())
            })
        });
        cx.spawn_in(window, async move |this, cx| {
            // A record that cannot be written asks again next time.
            if let Err(error) = recorded.await {
                tracing::warn!(%error, "the engine version was not recorded");
            }
            this.update_in(cx, |this, window, cx| this.load(window, cx))
                .ok();
        })
        .detach();
    }

    fn message(&self) -> String {
        let running = package_manager::engine_version();
        let copy = "Pulsar first copies the project to its .pulsar/backups folder.";
        match &self.compared {
            Compared::Older(from) => format!(
                "This project was last opened with Pulsar {from}. Pulsar {running} may change its files. {copy}"
            ),
            Compared::Newer(from) => format!(
                "This project was last opened with Pulsar {from}, which is newer than Pulsar {running}. Opening it here can lose what the newer version saved. {copy}"
            ),
            Compared::Current | Compared::Unrecorded => format!(
                "This project does not say which engine last opened it. {copy}"
            ),
        }
    }
}

#[window_manager::register_window]
impl PulsarWindow for UpgradeNotice {
    type Params = (PathBuf, OnComplete, Compared);

    fn window_name() -> &'static str {
        "UpgradeNotice"
    }

    fn window_options(_: &Self::Params) -> WindowOptions {
        WindowConfig::dialog(560.0, 300.0)
    }

    fn build(params: Self::Params, window: &mut Window, cx: &mut gpui::App) -> Entity<Self> {
        let (path, on_complete, compared) = params;
        cx.new(|cx| {
            let mut notice = Self {
                path,
                on_complete,
                compared,
                state: State::Asking,
            };
            // Nothing to decide for a project with no record: just copy it.
            if notice.compared == Compared::Unrecorded {
                notice.back_up(window, cx);
            }
            notice
        })
    }
}

impl Render for UpgradeNotice {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cancel = Button::new("upgrade-cancel")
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
        let buttons = match &self.state {
            State::Asking => buttons.child(cancel).child(
                Button::new("upgrade-back-up")
                    .primary()
                    .label("Back up and open")
                    .on_click(cx.listener(|this, _, window, cx| this.back_up(window, cx))),
            ),
            State::BackingUp => buttons.child("Backing up the project…"),
            State::Failed(_) => buttons
                .child(cancel)
                .child(
                    Button::new("upgrade-without-backup")
                        .label("Open without a backup")
                        .on_click(
                            cx.listener(|this, _, window, cx| this.load_without_backup(window, cx)),
                        ),
                )
                .child(
                    Button::new("upgrade-retry")
                        .primary()
                        .label("Try again")
                        .on_click(cx.listener(|this, _, window, cx| this.back_up(window, cx))),
                ),
        };
        let failure = match &self.state {
            State::Failed(error) => Some(error.clone()),
            State::Asking | State::BackingUp => None,
        };

        v_flex()
            .size_full()
            .gap_4()
            .p_5()
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Back up before opening"),
            )
            .child(div().text_sm().child(self.message()))
            .child(div().flex_1().children(failure.map(|error| {
                div()
                    .text_sm()
                    .text_color(cx.theme().danger)
                    .child(format!("The backup failed: {error}"))
            })))
            .child(buttons)
    }
}
