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
        /// Move the selected object up in the hierarchy.
        MoveObjectUp,
        /// Move the selected object down in the hierarchy.
        MoveObjectDown,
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
