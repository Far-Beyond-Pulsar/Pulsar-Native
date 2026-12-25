//! The credits of the enabled plugins (`pulsar_project::credits`) as the
//! About window and the loading screen show them.

use std::path::Path;
use std::sync::Arc;

use gpui::*;
use pulsar_project::credits::{self, Shown};
use pulsar_project::local_plugins::TrustStore;
use ui::v_flex;

#[derive(Clone)]
pub struct Credits(Arc<[(Shown, Option<Arc<Image>>)]>);

impl Credits {
    /// Of the plugins the project at `project` uses. Reads files: not for the
    /// UI thread.
    pub fn read(project: Option<&Path>) -> Self {
        let listed = project
            .and_then(|root| engine_state::project_plugins(root).ok())
            .unwrap_or_default();
        Self::of(credits::shown(project, &listed, &TrustStore::user()))
    }

    pub fn of(shown: Vec<Shown>) -> Self {
        Self(
            shown
                .into_iter()
                .map(|mut credit| {
                    let logo = credit.logo.take().map(|(format, bytes)| {
                        Arc::new(Image::from_bytes(image_format(format), bytes))
                    });
                    (credit, logo)
                })
                .collect(),
        )
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The logos in a row, `height` px high, as their files have them: ground and
    /// clear space are the owner's to give. A name where there is none.
    pub fn logos(&self, height: f32, color: Hsla) -> impl IntoElement {
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(height * 0.3))
            .children(self.0.iter().map(|(credit, logo)| {
                match logo {
                    Some(logo) => img(logo.clone())
                        .h(px(height))
                        .object_fit(ObjectFit::Contain)
                        .into_any_element(),
                    None => div()
                        .text_xs()
                        .text_color(color)
                        .child(credit.name.clone())
                        .into_any_element(),
                }
            }))
    }

    /// What they say beside their logos and names.
    pub fn texts(&self, color: Hsla) -> Div {
        let texts = self.0.iter().map(|(credit, _)| &credit.text);
        v_flex()
            .gap_1()
            .text_center()
            .children(texts.filter(|text| !text.is_empty()).map(|text| {
                div()
                    .text_xs()
                    .text_color(color)
                    .child(text.clone())
            }))
    }
}

pub fn image_format(format: pulsar_plugins::IconFormat) -> ImageFormat {
    match format {
        pulsar_plugins::IconFormat::Png => ImageFormat::Png,
        pulsar_plugins::IconFormat::Jpeg => ImageFormat::Jpeg,
        pulsar_plugins::IconFormat::Webp => ImageFormat::Webp,
        pulsar_plugins::IconFormat::Svg => ImageFormat::Svg,
    }
}
