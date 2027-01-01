//! Panels of the level editor: hierarchy, properties, viewport, toolbar, world settings and
//! the `LevelEditorPanel` that hosts them.

pub(crate) mod actions;
mod environment_config_window;
pub(crate) use ui_common::frame_pump;
pub(crate) mod class_conflict_findings;
pub(crate) mod hierarchy;
mod high_res_screenshot_window;
mod level_file_findings;
mod limit_findings;
mod missing_files;
pub(crate) mod mode_widgets;
pub(crate) mod names_menu;
pub(crate) mod new_class;
mod outside_changes;
pub(crate) mod panel;
pub(crate) mod properties;
pub(crate) mod regions;
pub(crate) mod save;
pub(crate) mod selection;
#[cfg(test)]
mod state_lock_tests;
mod streaming_findings;
mod toolbar;
mod viewport;
pub(crate) mod vr;
mod world_settings;

pub use hierarchy::HierarchyPanel;
pub use panel::LevelEditorPanel;
pub use properties::{
    ObjectHeaderSection, ObjectTypeFieldsSection, PropertiesPanel, TransformSection,
};
pub use toolbar::SetToolMode;
pub use toolbar::{GlobalToolbarView, ToolbarView, GLOBAL_TOOLBAR_HEIGHT};
pub use viewport::ViewportPanel;
pub use world_settings::WorldSettingsPanelImpl;
pub(crate) use world_settings::WorldSettingsWatch;
