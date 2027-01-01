//! The active tool mode's overlay ([`ToolMode::overlay`]): handed to this
//! viewport's renderer, which draws its shapes, and its labels drawn here
//! where the renderer placed them.
//!
//! [`ToolMode::overlay`]: crate::tool_modes::ToolMode::overlay

use super::*;
use crate::tool_modes::ToolOverlay;

impl ViewportPanel {
    /// Publish the mode's overlay and read back where its labels are. Called
    /// from the panel's frame pump; whether the labels changed.
    pub(crate) fn sync_tool_overlay(
        &mut self,
        shared: &Arc<parking_lot::RwLock<LevelEditorState>>,
        window: &Window,
    ) -> bool {
        let Some(mailbox) = &self.mailbox else {
            return false;
        };
        let eye = mailbox.camera().position;
        if shared.read().editor.view_eye != Some(eye) {
            if let Some(mut state) = shared.try_write() {
                state.editor.view_eye = Some(eye);
            }
        }
        let shows_spaces = {
            let view = self.view_state.read();
            super::spaces_overlay::is_among(&view.overlays.state.debug_overlays)
        };
        let shows_cells = {
            let view = self.view_state.read();
            super::cells_overlay::is_among(&view.overlays.state.debug_overlays)
        };
        let shows_zones = {
            let view = self.view_state.read();
            super::zones_overlay::is_among(&view.overlays.state.debug_overlays)
        };
        if crate::core::scene_edit::view_aids::isolation_is_stale(&shared.read()) {
            if let Some(mut state) = shared.try_write() {
                crate::core::scene_edit::view_aids::sync_isolation(&mut state);
            }
        }
        let mut overlay = {
            let state = shared.read();
            // A playing game has no tool over it.
            if state.play.pie.active || !state.scene.is_edit_mode() {
                ToolOverlay::default()
            } else {
                state.editor.tool_mode_registry.overlay(&state)
            }
        };
        if shows_spaces {
            let state = shared.read();
            let selected = state.scene.selected_object();
            let world = state.scene.world();
            let eye = glam::DVec3::from_array(eye);
            super::spaces_overlay::add_to(&mut overlay, &world, selected.as_deref(), eye);
        }
        if shows_cells {
            let eye = glam::DVec3::from_array(eye);
            super::cells_overlay::add_to(&mut overlay, &shared.read(), eye);
        }
        if shows_zones {
            super::zones_overlay::add_to(&mut overlay, shared);
        }
        {
            let state = shared.read();
            if state.editor.show_bounds && state.scene.is_edit_mode() && !state.play.pie.active {
                let selected = state.scene.selected_objects();
                let lines = crate::core::scene_edit::view_aids::bounds_lines(
                    &state.scene.world(),
                    &selected,
                );
                overlay.lines.extend(lines);
            }
        }
        let has_labels = !overlay.labels.is_empty();
        mailbox.set_tool_overlay(overlay);
        let labels = mailbox.tool_overlay_labels();
        // The renderer places them a frame later, and moves them with the camera.
        if has_labels || !labels.is_empty() {
            crate::ui::frame_pump::keep_running(window);
        }
        if labels == self.tool_labels {
            return false;
        }
        self.tool_labels = labels;
        true
    }

    /// The overlay's labels, each centred on its position.
    pub(super) fn tool_overlay_labels(&self, background: Hsla) -> Vec<AnyElement> {
        self.tool_labels
            .iter()
            .map(|label| {
                let [r, g, b, a] = label.color;
                // A box of no size at the position, so its child centres on it.
                div()
                    .absolute()
                    .left(relative(label.at[0]))
                    .top(relative(label.at[1]))
                    .w_0()
                    .h_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .flex_none()
                            .whitespace_nowrap()
                            .px_1()
                            .rounded_sm()
                            .bg(background.opacity(0.7))
                            .text_xs()
                            .text_color(Rgba { r, g, b, a })
                            .child(label.text.clone()),
                    )
                    .into_any_element()
            })
            .collect()
    }
}
