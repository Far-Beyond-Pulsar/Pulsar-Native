use gpui::actions;
use schemars::JsonSchema;
use serde::Deserialize;

// Define actions for the level editor
actions!(
    level_editor,
    [
        // Transform tools
        SelectTool, // Keyboard: Q
        MoveTool,   // Keyboard: W
        RotateTool, // Keyboard: E
        ScaleTool,  // Keyboard: R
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
        FocusSelected, // Keyboard: F - Frame selected object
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
