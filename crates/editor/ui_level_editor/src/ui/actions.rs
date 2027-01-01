use gpui::actions;
use schemars::JsonSchema;
use serde::Deserialize;

// Define actions for the level editor
actions!(
    level_editor,
    [
        /// The select tool.
        SelectTool,
        /// The move tool.
        MoveTool,
        /// The rotate tool.
        RotateTool,
        /// The scale tool.
        ScaleTool,
        /// Step through the move, rotate and scale tools.
        CycleTool,
        /// Switch the handles between the world's axes and the object's.
        ToggleGizmoSpace,
        /// Deselect, or cancel what the tool mode is doing.
        Deselect,
        /// Select everything in the level.
        SelectAll,
        /// Select every object with the same settings as the selection.
        SelectSimilar,
        /// Drop the selected objects onto what is below them.
        DropToFloor,
        /// Rest what the move tool drags on the surface under it.
        ToggleSurfaceSnap,
        /// Move the selected object up in the hierarchy.
        MoveObjectUp,
        /// Move the selected object down in the hierarchy.
        MoveObjectDown,
        /// Remember this view as bookmark 1.
        SetCameraBookmark1,
        /// Remember this view as bookmark 2.
        SetCameraBookmark2,
        /// Remember this view as bookmark 3.
        SetCameraBookmark3,
        /// Remember this view as bookmark 4.
        SetCameraBookmark4,
        /// Remember this view as bookmark 5.
        SetCameraBookmark5,
        /// Remember this view as bookmark 6.
        SetCameraBookmark6,
        /// Remember this view as bookmark 7.
        SetCameraBookmark7,
        /// Remember this view as bookmark 8.
        SetCameraBookmark8,
        /// Remember this view as bookmark 9.
        SetCameraBookmark9,
        /// Fly to camera bookmark 1.
        JumpToCameraBookmark1,
        /// Fly to camera bookmark 2.
        JumpToCameraBookmark2,
        /// Fly to camera bookmark 3.
        JumpToCameraBookmark3,
        /// Fly to camera bookmark 4.
        JumpToCameraBookmark4,
        /// Fly to camera bookmark 5.
        JumpToCameraBookmark5,
        /// Fly to camera bookmark 6.
        JumpToCameraBookmark6,
        /// Fly to camera bookmark 7.
        JumpToCameraBookmark7,
        /// Fly to camera bookmark 8.
        JumpToCameraBookmark8,
        /// Fly to camera bookmark 9.
        JumpToCameraBookmark9,
        // Scene operations
        NewScene,
        OpenScene,
        SaveScene,
        SaveSceneAs,
        SplitIntoRegions,
        ConvertToOneFile,
        // Object operations
        AddObject,
        DeleteObject,
        DuplicateObject,
        /// Frame the selected object in the viewport.
        FocusSelected,
        // View operations
        ToggleGrid,
        ToggleWireframe,
        ToggleBounds,
        ToggleIsolation,
        KeepPlayChanges,
        ToggleLighting,
        TogglePerformanceOverlay,
        ToggleCameraModeSelector,
        ToggleViewportOptions,
        OpenEnvironmentConfig,
        OpenHighResScreenshot,
        /// Keep animating the viewport (wind, particles) or freeze it.
        ToggleRealtime,
        /// Draw bloom in the viewport.
        ToggleBloom,
        // Camera modes
        PerspectiveView,
        OrthographicView,
        TopView,
        FrontView,
        SideView,
        // Viewport layout
        SplitViewportsHalf,
        SplitViewportsQuad,
        // Play/Edit mode
        PlayScene,
        StopScene,
        // Edit operations
        Undo,
        Redo,
        Copy,
        Paste,
        Cut,
    ]
);

/// Put the panel column back as the editor starts it.
#[derive(gpui::Action, Clone, PartialEq, Deserialize, JsonSchema)]
#[action(namespace = level_editor)]
pub struct ResetLevelLayout;

/// Ask for a name and save the panel column's arrangement under it.
#[derive(gpui::Action, Clone, PartialEq, Deserialize, JsonSchema)]
#[action(namespace = level_editor)]
pub struct SaveLevelLayout;

#[derive(gpui::Action, Clone, PartialEq, Deserialize, JsonSchema)]
#[action(namespace = level_editor)]
pub struct ApplyLevelLayout {
    pub name: String,
}

#[derive(gpui::Action, Clone, PartialEq, Deserialize, JsonSchema)]
#[action(namespace = level_editor)]
pub struct DeleteLevelLayout {
    pub name: String,
}

#[derive(gpui::Action, Clone, PartialEq, Deserialize, JsonSchema)]
#[action(namespace = level_editor)]
pub struct AddObjectOfType {
    pub object_type: String,
    /// World-space placement point captured when a viewport context menu opens.
    #[serde(default)]
    pub world_position: Option<[f64; 3]>,
}

#[derive(gpui::Action, Clone, PartialEq, Deserialize, JsonSchema)]
#[action(namespace = level_editor)]
pub struct SelectObject {
    pub object_id: String,
}

#[derive(gpui::Action, Clone, PartialEq, Deserialize, JsonSchema)]
#[action(namespace = level_editor)]
pub struct ToggleObjectExpanded {
    pub object_id: String,
}
