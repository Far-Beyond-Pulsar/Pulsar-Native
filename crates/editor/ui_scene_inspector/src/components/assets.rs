//! The assets of the scene's world and where each stands: what is loading,
//! resident, kept without a user, being replaced, dropped or failed.

use gpui::*;
use pulsar_scenedb::{AssetStage, AssetStatus};
use ui::{h_flex, v_flex, ActiveTheme};

use crate::components::widgets::{caption, empty_state, virtual_list, MONO};
use crate::screen::SceneInspectorView;
use crate::utils::format;

/// The word shown for a stage.
pub(crate) fn stage_name(stage: &AssetStage) -> &'static str {
    match stage {
        AssetStage::Waiting => "Waiting",
        AssetStage::Loading => "Loading",
        AssetStage::Resident => "Resident",
        AssetStage::Cached => "Cached",
        AssetStage::Stale => "Stale",
        AssetStage::Evicted => "Evicted",
        AssetStage::Failed(_) => "Failed",
    }
}

/// How many assets are at each stage that any is at.
pub(crate) fn summary(assets: &[AssetStatus]) -> String {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for asset in assets {
        let name = stage_name(&asset.stage);
        match counts.iter_mut().find(|(known, _)| *known == name) {
            Some((_, count)) => *count += 1,
            None => counts.push((name, 1)),
        }
    }
    counts
        .into_iter()
        .map(|(name, count)| format!("{count} {}", name.to_lowercase()))
        .collect::<Vec<_>>()
        .join(" · ")
}

fn row(asset: &AssetStatus, cx: &App) -> AnyElement {
    let theme = cx.theme();
    let failed = matches!(asset.stage, AssetStage::Failed(_));
    let note = match &asset.stage {
        AssetStage::Failed(reason) => reason.to_string(),
        _ => format!(
            "{} references · {}",
            asset.references,
            format::bytes(asset.bytes as u64)
        ),
    };
    h_flex()
        .w_full()
        .gap_3()
        .px_3()
        .py_1()
        .text_xs()
        .child(
            div()
                .flex_none()
                .w(px(70.0))
                .text_color(if failed {
                    theme.danger
                } else {
                    theme.foreground
                })
                .child(stage_name(&asset.stage)),
        )
        .child(
            div()
                .flex_none()
                .w(px(100.0))
                .text_color(theme.muted_foreground)
                .child(asset.kind),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .font_family(MONO)
                .child(asset.source.to_string()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(theme.muted_foreground)
                .child(note),
        )
        .into_any_element()
}

impl SceneInspectorView {
    pub(crate) fn render_assets(&mut self, cx: &mut Context<Self>) -> AnyElement {
        if self.assets.is_empty() {
            return empty_state(
                ui::IconName::Database,
                "No assets",
                "The assets a component of this scene names are listed here.",
                cx,
            );
        }
        let assets = self.assets.clone();
        let list = virtual_list(
            "scene-assets",
            assets.len(),
            &self.asset_scroll,
            cx,
            move |_, range, cx| {
                range
                    .filter_map(|index| Some(row(assets.get(index)?, cx)))
                    .collect()
            },
        );
        v_flex()
            .size_full()
            .child(
                h_flex()
                    .flex_none()
                    .px_3()
                    .py_1()
                    .child(caption(summary(&self.assets), cx)),
            )
            .child(list)
            .into_any_element()
    }
}
