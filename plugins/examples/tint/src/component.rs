//! The component: what a level saves, the inspector shows and a script changes.

use engine_class_derive::{engine_class, world_component};

/// Mixes a colour into the whole picture while its object is in the level.
#[engine_class(category = "Rendering", clone, debug, serialize, deserialize)]
#[category("Tint", category_color = "#D18F6F")]
#[serde(default)]
pub struct ScreenTintComponent {
    /// The colour mixed into the picture, linear red, green and blue.
    #[property(category = "Tint")]
    pub color: [f32; 3],
    /// How much of the picture it is. At 0 the pass costs nothing.
    #[property(min = 0.0, max = 1.0, step = 0.01, category = "Tint")]
    pub strength: f32,
}

impl Default for ScreenTintComponent {
    fn default() -> Self {
        Self {
            color: [1.0, 0.5, 0.2],
            strength: 0.25,
        }
    }
}

// Makes it a class of the world. The plugin's `build` registers it.
#[world_component]
impl ScreenTintComponent {}
