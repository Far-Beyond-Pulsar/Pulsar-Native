//! What other plugins use of the example plugin. They depend on this crate alone, and find nothing
//! in a project where the plugin is off.

pulsar_world_registry::component_api! {
    /// The tints of a level, one object at a time.
    pub struct ScreenTint for "ScreenTintComponent" {
        /// The colour mixed into the picture, linear red, green and blue.
        pub color: [f32; 3],
        /// How much of the picture it is, from 0 to 1.
        pub strength: f32,
    }
}
