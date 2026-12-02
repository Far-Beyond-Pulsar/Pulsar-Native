//! Sprite animation (`pulsar.sprite_editor`): the runtime half of the
//! `.sprite` file type.
//!
//! [`SpriteAnimatorComponent`] plays a `.sprite` file's tags. It owns no
//! drawing: it drives the `SpriteComponent` on the same object (the 2D
//! renderer of `pulsar.sprites`), setting its sheet image, its grid and the
//! frame to show. The frame a time maps to is
//! `sprite_format::playback::frame_at`, the same function the editor's
//! preview calls, so a game shows what the editor showed.
//!
//! The sprite renderer is reached through reflected properties by class
//! name (`pulsar_world_registry::dispatch`), never through its types: this
//! plugin links no other plugin, and an object without a `SpriteComponent`
//! simply has nothing to animate.

pub mod animator;

pub use animator::*;
