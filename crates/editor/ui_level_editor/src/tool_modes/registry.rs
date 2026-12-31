//! Tool Mode Registry
//!
//! Owns registered tool modes and the currently active mode ID.
//! Provides lookup, switching, and extensibility seams.

use super::{level_edit::LevelEditMode, ToolMode, ToolModeContext, ToolOverlay};
use crate::state::LevelEditorState;

// ── ToolModeId ─────────────────────────────────────────────────────────────

/// Strongly-typed identifier for a tool mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct ToolModeId(pub &'static str);

impl ToolModeId {
    /// The shell's own mode. Every other mode is a plugin's, with its own
    /// id ([`crate::extend::ToolModeRegistration`]).
    pub const LEVEL_EDIT: Self = Self("level_edit");
}

// ── ToolModeRegistry ───────────────────────────────────────────────────────

/// Registry containing all available editor tool modes.
pub struct ToolModeRegistry {
    modes: Vec<Box<dyn ToolMode>>,
    selected: ToolModeId,
    /// The origin of each mode a plugin registered; the shell's own has none.
    origins: std::collections::HashMap<ToolModeId, &'static str>,
    /// Whether an origin's plugin is enabled now.
    enabled: fn(&str) -> bool,
}

impl ToolModeRegistry {
    /// Constructs registry with the built-in Level Edit mode.
    pub fn builtin() -> Self {
        let mut registry = Self {
            modes: Vec::new(),
            selected: ToolModeId::LEVEL_EDIT,
            origins: Default::default(),
            enabled: pulsar_plugins::origin_enabled,
        };
        registry.register(Box::new(LevelEditMode));
        registry
    }

    /// Registers a tool mode, replacing any existing registration with matching ID.
    pub fn register(&mut self, mode: Box<dyn ToolMode>) {
        if let Some(pos) = self.modes.iter().position(|m| m.id() == mode.id()) {
            self.modes[pos] = mode;
        } else {
            self.modes.push(mode);
        }
    }

    /// [`Self::register`] a mode of the plugin `origin`: it gets input only
    /// while that plugin is enabled.
    pub fn register_from(&mut self, origin: &'static str, mode: Box<dyn ToolMode>) {
        self.origins.insert(mode.id(), origin);
        self.register(mode);
    }

    /// Go back to Level Edit if the selected mode's plugin has been disabled
    /// since the mode was registered, so it gets no more input.
    pub fn leave_disabled_mode(&mut self) {
        let origin = self.origins.get(&self.selected);
        if origin.is_some_and(|origin| !(self.enabled)(origin)) {
            self.selected = ToolModeId::LEVEL_EDIT;
        }
    }

    /// Answer "is this plugin enabled" with `enabled`, for a test that would
    /// otherwise change which plugins the whole process has active.
    #[cfg(test)]
    pub(crate) fn set_enabled_check(&mut self, enabled: fn(&str) -> bool) {
        self.enabled = enabled;
    }

    /// Returns a reference to the active tool mode.
    pub fn selected(&self) -> &dyn ToolMode {
        self.modes
            .iter()
            .find(|m| m.id() == self.selected)
            .map(|m| m.as_ref())
            .unwrap_or_else(|| self.modes[0].as_ref())
    }

    /// Returns a mutable reference to the active tool mode.
    pub fn selected_mut(&mut self) -> &mut dyn ToolMode {
        let selected_id = self.selected;
        if let Some(pos) = self.modes.iter().position(|m| m.id() == selected_id) {
            self.modes[pos].as_mut()
        } else {
            self.modes[0].as_mut()
        }
    }

    /// The modes that act now: the selected one, or, in Level Edit, those
    /// that apply to the selection ([`ToolMode::applies_to_selection`]), and
    /// Level Edit itself when none does.
    pub fn active_ids(&self, state: &LevelEditorState) -> Vec<ToolModeId> {
        if self.selected == ToolModeId::LEVEL_EDIT {
            let applying: Vec<ToolModeId> = self
                .modes
                .iter()
                .filter(|mode| {
                    let origin = self.origins.get(&mode.id());
                    origin.is_none_or(|origin| (self.enabled)(origin))
                        && mode.applies_to_selection(state)
                })
                .map(|mode| mode.id())
                .collect();
            if !applying.is_empty() {
                return applying;
            }
        }
        vec![self.selected().id()]
    }

    /// The registered mode `id`.
    pub fn mode(&self, id: ToolModeId) -> Option<&dyn ToolMode> {
        self.modes
            .iter()
            .find(|mode| mode.id() == id)
            .map(|mode| mode.as_ref())
    }

    /// The overlays of the modes that act now.
    pub fn overlay(&self, state: &LevelEditorState) -> ToolOverlay {
        let mut all = ToolOverlay::default();
        for id in self.active_ids(state) {
            let Some(mode) = self.mode(id) else { continue };
            let overlay = mode.overlay(state);
            all.lines.extend(overlay.lines);
            all.points.extend(overlay.points);
            all.triangles.extend(overlay.triangles);
            all.labels.extend(overlay.labels);
        }
        all
    }

    /// Returns the ID of the active tool mode.
    pub fn selected_id(&self) -> ToolModeId {
        self.selected
    }

    /// Switches the active tool mode.
    ///
    /// If `ctx` is provided, invokes `on_mode_exited` on the previous mode and
    /// `on_mode_entered` on the newly selected mode.
    pub fn select(&mut self, id: ToolModeId, mut ctx: Option<&mut ToolModeContext>) {
        if self.selected == id {
            return;
        }

        let old_id = self.selected;
        let old_idx = self.modes.iter().position(|m| m.id() == old_id);
        let new_idx = self.modes.iter().position(|m| m.id() == id);

        if let Some(ref mut c) = ctx {
            if let Some(idx) = old_idx {
                self.modes[idx].on_mode_exited(c);
            }
        }

        self.selected = id;

        if let Some(ref mut c) = ctx {
            if let Some(idx) = new_idx {
                self.modes[idx].on_mode_entered(c);
            }
        }
    }

    /// Returns a slice of all registered modes.
    pub fn modes(&self) -> &[Box<dyn ToolMode>] {
        &self.modes
    }

    /// Temporarily swaps the mode `id` with a placeholder to allow dispatching
    /// with `&mut LevelEditorState`.
    pub fn swap_out(
        &mut self,
        id: ToolModeId,
        mut placeholder: Box<dyn ToolMode>,
    ) -> (Box<dyn ToolMode>, usize) {
        if let Some(idx) = self.modes.iter().position(|m| m.id() == id) {
            std::mem::swap(&mut self.modes[idx], &mut placeholder);
            (placeholder, idx)
        } else {
            (placeholder, 0)
        }
    }

    /// [`Self::swap_out`] the selected mode.
    pub fn swap_selected(
        &mut self,
        placeholder: Box<dyn ToolMode>,
    ) -> (Box<dyn ToolMode>, usize) {
        self.swap_out(self.selected, placeholder)
    }

    /// Restores a swapped mode back to its registry index.
    pub fn restore_swapped(&mut self, idx: usize, mut mode: Box<dyn ToolMode>) {
        if idx < self.modes.len() {
            std::mem::swap(&mut self.modes[idx], &mut mode);
        } else {
            self.modes.push(mode);
        }
    }
}

impl Clone for ToolModeRegistry {
    fn clone(&self) -> Self {
        Self {
            modes: self.modes.iter().map(|m| m.clone_box()).collect(),
            selected: self.selected,
            origins: self.origins.clone(),
            enabled: self.enabled,
        }
    }
}

impl Default for ToolModeRegistry {
    fn default() -> Self {
        Self::builtin()
    }
}

// ── Registration surface for external modes ───────────────────────────────

/// Registers every plugin's tool mode ([`crate::extend::ToolModeRegistration`]),
/// called once at editor construction right after [`ToolModeRegistry::builtin`].
/// A mode whose plugin the project disables is not registered.
pub fn register_tool_modes(registry: &mut ToolModeRegistry) {
    for mode in crate::extend::tool_modes() {
        registry.register_from(mode.origin, (mode.make)());
    }
}
