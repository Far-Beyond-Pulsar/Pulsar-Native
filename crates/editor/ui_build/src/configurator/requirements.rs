//! Whether this machine can build the configuration's platforms: what each
//! platform plugin says its targets need, found or missing with how to get it.
//!
//! Checks run the platforms' tools, so each selected platform is checked once
//! off the UI thread, and again only when asked.

use engine_state::build_config::TargetPlatform;
use gpui::{
    AnyElement, Context, IntoElement as _, ParentElement as _, SharedString, Styled as _, div, px,
};
use pulsar_platforms::{Requirement, RequirementState, TargetContext, support_for};
use rust_i18n::t;
use ui::button::Button;
use ui::{Icon, IconName, Sizable as _, h_flex, v_flex};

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
                            .map(|requirement| row(requirement, p))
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

/// One requirement: whether it is there, and if not, what is wrong and how to
/// get it.
fn row(requirement: &Requirement, p: Palette) -> AnyElement {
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
                .pt(px(2.))
                .child(Icon::new(icon).size(px(13.)).text_color(color)),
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
                ),
        )
        .into_any_element()
}
