//! The controls of the Multi user page's rows (`utils::multiuser`).

use engine_fs::sync::SyncMode;
use gpui::prelude::*;
use gpui::*;
use ui::{
    button::{Button, ButtonVariants as _},
    h_flex, IconName, Sizable as _,
};

use super::SettingsScreen;
use crate::utils::multiuser;

impl SettingsScreen {
    pub(crate) fn render_multiuser_field(
        &mut self,
        key: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(settings) = self.multiuser.as_ref() else {
            return Empty.into_any_element();
        };
        if key == multiuser::OFFLINE {
            return Button::new("multiuser-offline")
                .label("Edit without the host")
                .small()
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(settings) = this.multiuser.as_ref() {
                        if let Err(error) = settings.edit_without_host() {
                            tracing::error!("Leaving the multi-user project: {error}");
                        }
                    }
                    // The row goes once the copy is an ordinary project.
                    crate::handlers::rebuild(this);
                    cx.notify();
                }))
                .into_any_element();
        }
        let current = settings.mode();
        let option = |mode: SyncMode, id: &'static str, label: &'static str, icon: IconName| {
            let button = Button::new(id).label(label).icon(icon).small();
            // The chosen one is filled, so it reads at a glance.
            if current == mode {
                button.primary()
            } else {
                button
            }
            .on_click(cx.listener(move |this, _, _, cx| {
                if let Some(settings) = this.multiuser.as_mut() {
                    settings.set_mode(mode);
                    crate::handlers::mark_changed(this, false);
                }
                cx.notify();
            }))
        };
        h_flex()
            .gap_1()
            .child(option(
                SyncMode::AuthorityLaw,
                "multiuser-authority",
                "Authority is law",
                IconName::Crown,
            ))
            .child(option(
                SyncMode::Merge,
                "multiuser-merge",
                "Merge",
                IconName::GitMerge,
            ))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use gpui::{
        point, px, size, AppContext as _, Bounds, TestAppContext, WindowBounds, WindowOptions,
    };

    use crate::{SettingsScreen, WindowKind};

    /// PNGs of both "Multi user" pages, when `PULSAR_SYNC_SHOTS` names a folder
    /// and a GPU adapter is available.
    #[test]
    fn multiuser_page_screenshots() {
        let Some(out) = std::env::var_os("PULSAR_SYNC_SHOTS").map(PathBuf::from) else {
            return;
        };
        let project = tempfile::tempdir().unwrap();
        let mut cx = TestAppContext::with_real_text_system().with_assets(ui::assets::Assets);
        cx.executor().allow_parking();
        cx.update(|cx| {
            ui::init(cx);
            ui::themes::init(cx);
        });
        engine_state::register_default_settings();
        let pages = [
            ("settings-project", WindowKind::Project),
            ("settings-editor", WindowKind::Editor),
            // Last: from here the copy is a participant's.
            ("settings-participant", WindowKind::Project),
        ];
        for (name, kind) in pages {
            if name == "settings-participant" {
                let sync = project.path().join(".pulsar/sync");
                std::fs::create_dir_all(&sync).unwrap();
                std::fs::write(sync.join("participant"), [1]).unwrap();
            }
            for (w, h) in [(1100., 700.), (780., 520.)] {
                let root = project.path().to_path_buf();
                let window = cx.update(|cx| {
                    let options = WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(0.), px(0.)),
                            size(px(w), px(h)),
                        ))),
                        ..Default::default()
                    };
                    cx.open_window(options, |window, cx| {
                        let view = cx.new(|cx| {
                            let page = Some("Multi user".to_owned());
                            SettingsScreen::new(kind, Some(root), page, window, cx)
                        });
                        cx.new(|cx| ui::Root::new(view.into(), window, cx))
                    })
                    .expect("window")
                });
                let headless = gpui::headless::HeadlessWindow::attach(
                    gpui::AnyWindowHandle::from(window),
                    &mut cx,
                )
                .expect("a GPU adapter");
                // Pages are measured over several frames.
                for _ in 0..6 {
                    headless.draw(&mut cx, true);
                    cx.run_until_parked();
                    std::thread::sleep(std::time::Duration::from_millis(30));
                }
                let _ = headless.settle(&mut cx);
                let (width, height) = headless.size();
                std::fs::create_dir_all(&out).unwrap();
                image::RgbaImage::from_raw(width, height, headless.presented())
                    .expect("frame size")
                    .save(out.join(format!("{name}-{}x{}.png", w as u32, h as u32)))
                    .unwrap();
            }
        }
    }
}
