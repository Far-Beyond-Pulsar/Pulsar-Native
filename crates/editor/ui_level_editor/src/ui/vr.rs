//! The level editor in VR: the panels it offers there, and the VR preview in
//! its viewport's Overlays menu. Everything else is `ui_vr`.

use gpui::IntoElement as _;
use ui_vr::{PanelKind, Placement};

use crate::extend::viewport::DebugOverlay;

pub(crate) const HIERARCHY: PanelKind =
    PanelKind::new("level_editor.hierarchy", "Hierarchy").placed(Placement::Hand);
pub(crate) const PROPERTIES: PanelKind =
    PanelKind::new("level_editor.properties", "Properties").placed(Placement::Hand);
pub(crate) const WORLD_SETTINGS: PanelKind =
    PanelKind::new("level_editor.world_settings", "World Settings").placed(Placement::Hand);

inventory::submit! {
    DebugOverlay {
        origin: pulsar_plugins::engine_origin!(),
        id: "vr_panel_preview",
        menu_label: "VR Panel Preview",
        debug_mode: None,
        panel: |overlay, _| {
            ui_vr::preview_card(overlay.gpu_engine.clone(), overlay.mailbox()).into_any_element()
        },
        perspective: |_| {},
        // The preview withdraws what it published when its card leaves the
        // screen.
        hidden: |_| {},
    }
}

#[cfg(test)]
mod tests {
    use crate::extend::viewport::debug_overlays;

    /// The viewport's Overlays menu lists the preview with no plugin enabled.
    #[test]
    fn the_overlays_menu_offers_the_vr_preview() {
        assert!(debug_overlays()
            .any(|overlay| overlay.id == "vr_panel_preview"
                && overlay.menu_label == "VR Panel Preview"));
    }
}
