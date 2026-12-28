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
        RenameObject,
        FocusSelected, // Keyboard: F - Frame selected object
        // Hierarchy operations
        ExpandAll,
        CollapseAll,
        // View operations
        ToggleGrid,
        ToggleWireframe,
        ToggleLighting,
        TogglePerformanceOverlay,
        ToggleCameraModeSelector,
        ToggleViewportOptions,
        OpenEnvironmentConfig,
        OpenHighResScreenshot,
        Toggle3DRenderer,
        ToggleGpuRenderer,
        ToggleFpsGraphType,
        // Performance metrics toggles
        ToggleFpsGraph,
        ToggleTpsGraph,
        ToggleFrameTimeGraph,
        ToggleMemoryGraph,
        ToggleDrawCallsGraph,
        ToggleVerticesGraph,
        ToggleInputLatencyGraph,
        ToggleUiConsistencyGraph,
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

#[derive(gpui::Action, Clone, PartialEq, Deserialize, JsonSchema)]
#[action(namespace = level_editor)]
pub struct UpdateObjectProperty {
    pub object_id: String,
    pub property: String,
    pub value: String,
}
