//! The level editor in VR: the panels it offers there, and the VR preview in
//! its viewport's Overlays menu. Everything else is `ui_vr`.

use std::sync::Arc;

use gpui::IntoElement as _;
use parking_lot::RwLock;
use ui_vr::{PanelKind, Placement, QuickAction};

use crate::commands::{execute_command, SceneCommand};
use crate::extend::viewport::DebugOverlay;
use crate::LevelEditorState;

/// How far one choice of a turn goes, degrees about the vertical.
const TURN: f32 = 45.0;
/// How much one choice of bigger or smaller scales.
const GROW: f32 = 1.25;

/// The VR quick menu's actions on the level, clockwise from the top; opposite
/// sides mirror each other. Each is the editor's own command, so each is
/// undoable.
pub(crate) fn quick_actions(state: Arc<RwLock<LevelEditorState>>) -> Vec<QuickAction> {
    let action = |label, run: fn(&mut LevelEditorState)| {
        let state = state.clone();
        QuickAction::new(label, move |_| run(&mut state.write()))
    };
    let undone = state.clone();
    let undo = QuickAction::new("Undo", move |cx| {
        crate::ui::regions::step_history(&undone, false, cx.background_executor());
    });
    vec![
        action("Duplicate", |state| {
            crate::ui::hierarchy::duplicate_selection(state);
        }),
        // Positive turns about the vertical are counterclockwise from above.
        action("Turn\nright 45°", |state| turn(state, -TURN)),
        action("Bigger", |state| scale(state, GROW)),
        action("Delete", |state| {
            crate::ui::hierarchy::delete_selection(state);
        }),
        // At the bottom, where it comes up.
        QuickAction::toggle_in_view("Content\nDrawer", ui_vr::panels::CONTENT_DRAWER),
        undo,
        action("Smaller", |state| scale(state, 1.0 / GROW)),
        action("Turn\nleft 45°", |state| turn(state, TURN)),
    ]
}

/// Change each selected object's transform with `change`, as the editor's
/// transform command (one undo step each). Objects inside another selected
/// one are left to it.
fn transform_selection(
    state: &mut LevelEditorState,
    change: impl Fn(&mut crate::scene_edit::Transform),
) {
    for id in crate::ui::hierarchy::selection_roots(state) {
        let object = crate::scene_edit::objects::get_object(&state.scene.world(), &id);
        let Some(mut transform) = object.map(|object| object.transform) else {
            continue;
        };
        change(&mut transform);
        execute_command(
            state,
            SceneCommand::SetTransform {
                id,
                position: None,
                rotation: Some(transform.rotation),
                scale: Some(transform.scale),
            },
        );
    }
}

/// Turn the selection about the vertical, each object about its own origin.
fn turn(state: &mut LevelEditorState, degrees: f32) {
    transform_selection(state, |transform| {
        // Rotations are yaw first (`rotation[1]`), in degrees.
        transform.rotation[1] = (transform.rotation[1] + degrees + 180.0).rem_euclid(360.0) - 180.0;
    });
}

fn scale(state: &mut LevelEditorState, factor: f32) {
    transform_selection(state, |transform| {
        for axis in &mut transform.scale {
            *axis *= factor;
        }
    });
}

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
