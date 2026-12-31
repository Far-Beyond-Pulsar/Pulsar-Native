use crate::tool_modes::ToolModeId;
use gpui::*;

// Action for tool mode dropdown
#[derive(Action, Clone, PartialEq)]
#[action(namespace = level_editor_toolbar, no_json)]
pub struct SetToolMode(pub ToolModeId);

/// An entry of the active tool mode's viewport context menu.
#[derive(Action, Clone, PartialEq)]
#[action(namespace = level_editor_toolbar, no_json)]
pub struct RunToolMenuItem(pub &'static str);

#[derive(Action, Clone, PartialEq)]
#[action(namespace = level_editor_toolbar, no_json)]
pub struct SetViewportDebugMode(pub u32);

// Actions for toolbar dropdowns
#[derive(Action, Clone, PartialEq)]
#[action(namespace = level_editor_toolbar, no_json)]
pub struct SetTimeScale(pub f32);

#[derive(Action, Clone, PartialEq)]
#[action(namespace = level_editor_toolbar, no_json)]
pub struct SetTransformSnap(pub u8, pub f32);
