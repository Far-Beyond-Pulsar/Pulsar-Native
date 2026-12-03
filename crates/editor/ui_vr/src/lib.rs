//! VR in the editors.
//!
//! VR is part of the engine and editor, so that every editor and plugin can
//! build on it: `pulsar_vr` holds the rules (panels, hands, pointers),
//! `pulsar_vr_overlay` what is drawn in the scene, and this crate what the
//! editors' UI needs.
//!
//! | Module | What |
//! |---|---|
//! | [`panels`] | Any editor panel as a VR panel |
//! | `preview` | The desktop preview: the mouse as the dominant hand's controller |
//! | `workspace` | Which panels are where: the off hand's dock and the floating ones |
//! | [`settings`] | The dominant hand |
//! | `publish` | Handing the renderer what changed |
//! | `forward` | Mouse input in the viewport, and sending it on to the real panels |
//! | `draw` | The pointer's state as the overlay to draw |
//! | `controls` | The preview's card, which an editor viewport shows |
//! | `headset` | The editor in the headset (`pulsar_vr_runtime` draws it) |
//! | `quick`, `quick_art` | The quick menu: an editor's actions in a ring in the scene |
//! | `toolbar` | VR in an editor's toolbar ([`toolbar_button`]) |

mod controls;
mod draw;
mod forward;
mod headset;
mod hover;
pub mod panels;
mod preview;
mod publish;
mod quick;
mod quick_art;
pub mod settings;
mod toolbar;
mod workspace;

use engine_backend::subsystems::render::RenderFeatureRegistration;

pub use controls::preview_card;
pub use panels::{PanelKind, PanelSurface, Placement};
pub use quick::{QuickAction, QuickRun};
pub use toolbar::toolbar_button;

inventory::submit! {
    RenderFeatureRegistration {
        origin: pulsar_plugins::engine_origin!(),
        features: || {
            helio_feature_api::FeatureSet::new().with(pulsar_vr_overlay::VrOverlayFeature)
        },
        configure: |config| config,
    }
}

#[cfg(test)]
mod tests {
    use engine_backend::subsystems::render::helio_renderer::render_features;

    /// The overlay pass is the engine's own: no plugin has to be enabled.
    #[test]
    fn the_overlay_pass_is_among_the_render_features() {
        let features = render_features::plugin_features();
        assert!(
            features.ids().contains(&"pulsar.vr_overlay"),
            "features: {:?}",
            features.ids()
        );
    }
}
