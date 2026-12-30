//! The window Build and Play open when something a build needs is missing:
//! each missing tool, how to get it, and, where the editor can, a button that
//! installs it.

use std::collections::HashMap;
use std::path::PathBuf;

use engine_state::build_config::TargetPlatform;
use gpui::{
    App, AppContext as _, Context, IntoElement, ParentElement as _, Render, Styled as _, Window,
    div, px,
};
use pulsar_platforms::{Requirement, TargetContext, missing_requirements};
use rust_i18n::t;
use ui::button::{Button, ButtonVariants as _};
use ui::{ContextModal as _, h_flex, v_flex};

use crate::configurator::Palette;
use crate::configurator::installs::{InstallHost, Installs, Key};
use crate::configurator::requirements::row;

struct MissingTools {
    platform: TargetPlatform,
    /// Under `platform`: what is missing, `None` while it is checked again.
    missing: HashMap<TargetPlatform, Option<Vec<Requirement>>>,
    installs: Installs,
}

impl InstallHost for MissingTools {
    fn installs(&mut self) -> &mut Installs {
        &mut self.installs
    }

    fn finished(&mut self, key: Key, result: Result<(), String>) {
        self.installs.finished(key, result, &mut self.missing);
    }
}

impl MissingTools {
    /// Look again, off the UI thread.
    fn check(&mut self, cx: &mut Context<Self>) {
        let platform = self.platform;
        let Some(root) = engine_state::get_project_path().map(PathBuf::from) else {
            return;
        };
        self.missing.insert(platform, None);
        let found = cx.background_executor().spawn(async move {
            missing_requirements(&TargetContext {
                platform,
                project_root: &root,
            })
        });
        cx.spawn(async move |this, cx| {
            let found = found.await;
            let _ = this.update(cx, |this, cx| {
                this.missing.insert(platform, Some(found));
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for MissingTools {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::of(cx);
        // An install that ended forgot what was found.
        if !self.missing.contains_key(&self.platform) {
            self.check(cx);
        }
        let body = v_flex().w_full().gap_3();
        let body = match self.missing.get(&self.platform) {
            Some(Some(missing)) if missing.is_empty() => {
                body.child(div().text_sm().child(t!("Build.Tools.Ready").to_string()))
            }
            Some(Some(missing)) => body
                .child(
                    div()
                        .text_sm()
                        .text_color(p.muted)
                        .child(t!("Build.Tools.Intro").to_string()),
                )
                .children(
                    missing
                        .iter()
                        .map(|requirement| row(self.platform, requirement, &self.installs, p, cx))
                        .collect::<Vec<_>>(),
                ),
            _ => body.child(
                div()
                    .text_sm()
                    .text_color(p.muted)
                    .child(t!("Build.Requirements.Checking").to_string()),
            ),
        };
        body.child(
            h_flex()
                .w_full()
                .justify_end()
                .gap_2()
                .child(
                    Button::new("tools-check-again")
                        .primary()
                        .label(t!("Build.Requirements.Again").to_string())
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.check(cx);
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("tools-close")
                        .ghost()
                        .label(t!("Build.Tools.Close").to_string())
                        .on_click(|_, window, cx| window.close_modal(cx)),
                ),
        )
    }
}

/// Open the window on what `platform`'s build of `name` found missing.
pub fn show(
    platform: TargetPlatform,
    missing: Vec<Requirement>,
    name: String,
    window: &mut Window,
    cx: &mut App,
) {
    let view = cx.new(|_| MissingTools {
        platform,
        missing: HashMap::from([(platform, Some(missing))]),
        installs: Default::default(),
    });
    let title = t!("Build.Tools.Title", name = name).to_string();
    window.open_modal(cx, move |modal, _, _| {
        modal
            .width(px(640.))
            .title(title.clone())
            .show_close(true)
            .child(view.clone())
    });
}
