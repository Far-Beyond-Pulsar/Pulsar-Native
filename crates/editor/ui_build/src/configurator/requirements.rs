//! Whether this machine can build the configuration's platforms: what each
//! platform plugin says its targets need, found or missing with how to get it.
//!
//! Checks run the platforms' tools, so each selected platform is checked once
//! off the UI thread, and again only when asked.

use engine_state::build_config::TargetPlatform;
use gpui::{
    AnyElement, Context, IntoElement as _, ParentElement as _, SharedString, Styled as _, div,
};
use pulsar_platforms::{Install, Requirement, RequirementState, TargetContext, support_for};
use rust_i18n::t;
use ui::button::Button;
use ui::{Disableable as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use ui_common::tokens;

use super::installs::{InstallHost, Installs, State, install};
use super::{BuildConfiguratorWindow, Palette};
use crate::text::platform_label;

impl BuildConfiguratorWindow {
    /// Start a check of every platform of `selected` that has not had one.
    fn check_requirements(&mut self, selected: &[TargetPlatform], cx: &mut Context<Self>) {
        let Some(root) = engine_state::get_project_path().map(std::path::PathBuf::from) else {
            return;
        };
        for &platform in selected {
            if self.requirements.contains_key(&platform) {
                continue;
            }
            let Some(support) = support_for(platform) else {
                continue;
            };
            self.requirements.insert(platform, None);
            let description = editor_task_queue::TaskDescription::new(
                t!(
                    "Build.Requirements.Task",
                    platform = platform_label(platform)
                )
                .to_string(),
                "Build",
                editor_task_queue::TaskDuration::Short,
            );
            let executor = cx.background_executor().clone();
            let root = root.clone();
            cx.spawn(async move |this, cx| {
                let found = editor_task_queue::tracked(description, async move {
                    let checking = executor.spawn(async move {
                        (support.requirements)(&TargetContext {
                            platform,
                            project_root: &root,
                        })
                    });
                    Ok::<_, String>(checking.await)
                })
                .await;
                let _ = this.update(cx, |this, cx| {
                    this.requirements.insert(platform, found.ok());
                    cx.notify();
                });
            })
            .detach();
        }
    }

    /// What each of the `selected` platforms needs on this machine. `None`
    /// when none are selected.
    pub(super) fn render_requirements(
        &mut self,
        selected: &[TargetPlatform],
        p: Palette,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if selected.is_empty() {
            return None;
        }
        self.check_requirements(selected, cx);
        let platforms: Vec<AnyElement> = selected
            .iter()
            .map(|&platform| {
                let status: Vec<AnyElement> = match support_for(platform) {
                    None => vec![note(t!("Build.Requirements.Unchecked").to_string(), p)],
                    Some(_) => match self.requirements.get(&platform) {
                        Some(Some(found)) => found
                            .iter()
                            .map(|requirement| row(platform, requirement, &self.installs, p, cx))
                            .collect(),
                        _ => vec![note(t!("Build.Requirements.Checking").to_string(), p)],
                    },
                };
                v_flex()
                    .gap_1()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .child(platform_label(platform)),
                    )
                    .children(status)
                    .into_any_element()
            })
            .collect();
        let heading = h_flex()
            .gap_2()
            .items_center()
            .child(
                div()
                    .flex_1()
                    .text_xs()
                    .text_color(p.muted)
                    .child(t!("Build.Requirements.Title").to_string()),
            )
            .child(
                Button::new("bc-requirements-again")
                    .small()
                    .label(t!("Build.Requirements.Again").to_string())
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.requirements.clear();
                        cx.notify();
                    })),
            );
        Some(
            v_flex()
                .gap_3()
                .p_3()
                .rounded_md()
                .border_1()
                .border_color(p.border)
                .child(heading)
                .children(platforms)
                .into_any_element(),
        )
    }
}

fn note(text: String, p: Palette) -> AnyElement {
    div()
        .text_xs()
        .text_color(p.muted)
        .child(text)
        .into_any_element()
}

/// One requirement: whether it is there, and if not, what is wrong, how to
/// get it and, when the platform offers to install it, a button that does.
pub(crate) fn row<H: InstallHost>(
    platform: TargetPlatform,
    requirement: &Requirement,
    installs: &Installs,
    p: Palette,
    cx: &mut Context<H>,
) -> AnyElement {
    let offer = (!matches!(requirement.state, RequirementState::Met(_)))
        .then_some(requirement.install.as_ref())
        .flatten()
        .map(|offer| install_offer(platform, &requirement.name, offer, installs, p, cx));
    let (icon, color, lines) = match &requirement.state {
        RequirementState::Met(detail) => (IconName::CircleCheck, p.muted, vec![detail.clone()]),
        RequirementState::Missing { problem, remedy } => (
            IconName::CircleX,
            p.danger,
            vec![problem.clone(), remedy.clone()],
        ),
        RequirementState::Unknown(why) => (IconName::TriangleAlert, p.warning, vec![why.clone()]),
    };
    h_flex()
        .gap_2()
        .items_start()
        .child(
            div()
                .pt_0p5()
                .child(Icon::new(icon).size(tokens::ICON_ROW).text_color(color)),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .text_xs()
                .child(SharedString::from(requirement.name.clone()))
                .children(
                    lines
                        .into_iter()
                        .map(|line| div().text_color(p.muted).child(line)),
                )
                .children(offer),
        )
        .into_any_element()
}

/// What installing would fetch, from where and under which licence, and the
/// button that does it.
fn install_offer<H: InstallHost>(
    platform: TargetPlatform,
    requirement: &str,
    offer: &Install,
    installs: &Installs,
    p: Palette,
    cx: &mut Context<H>,
) -> AnyElement {
    let key = (platform, requirement.to_owned());
    let (running, failed) = match installs.state(&key) {
        Some(State::Running(percent)) => (Some(*percent), None),
        Some(State::Failed(error)) => (None, Some(error.clone())),
        None => (None, None),
    };
    // A size of zero is an install that downloads nothing of its own to count.
    let label = match running {
        Some(_) if offer.size == 0 => t!("Build.Requirements.Running"),
        Some(percent) => t!("Build.Requirements.Installing", percent = percent),
        None => t!("Build.Requirements.Install"),
    };
    let what = if offer.size == 0 {
        t!(
            "Build.Requirements.OfferRuns",
            name = &offer.name,
            licence = &offer.licence
        )
    } else {
        t!(
            "Build.Requirements.Offer",
            name = &offer.name,
            size = megabytes(offer.size),
            licence = &offer.licence
        )
    };
    let id = SharedString::from(format!("bc-install-{platform:?}-{requirement}"));
    let chosen = offer.clone();
    v_flex()
        .gap_1()
        .items_start()
        .child(div().text_color(p.muted).child(what.to_string()))
        .child(div().text_color(p.muted).child(offer.source.clone()))
        .child(
            Button::new(id)
                .small()
                .label(label.to_string())
                .disabled(running.is_some())
                .on_click(cx.listener(move |this, _, _, cx| {
                    install(this, key.clone(), chosen.clone(), cx);
                })),
        )
        .children(failed.map(|error| {
            div().text_color(p.danger).child(
                t!(
                    "Build.Requirements.InstallFailed",
                    name = &offer.name,
                    error = error
                )
                .to_string(),
            )
        }))
        .into_any_element()
}

/// `bytes` as a user reads a download's size.
fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_000_000.0)
}
