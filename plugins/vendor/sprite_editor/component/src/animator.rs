//! [`SpriteAnimatorComponent`]: plays a `.sprite`'s tags on the object's
//! `SpriteComponent`.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use engine_class_derive::{engine_class, world_component};
use pulsar_component_lifecycle::{ActorCx, WorldActor};
use pulsar_scenedb::{Entity, World};
use pulsar_world_registry::dispatch::{get_component_property, set_component_property};
use pulsar_world_registry::instances::resolve_instance;
use serde_json::json;
use sprite_format::{io::SheetLayout, playback, Sprite};

/// The class name scripts and level files use.
pub const ANIMATOR_CLASS_NAME: &str = "SpriteAnimatorComponent";

/// The class this component drives (`pulsar.sprites`), reached by name.
const SPRITE_CLASS: &str = "SpriteComponent";

pulsar_world_registry::asset_path_type! {
    /// A `.sprite` file, project-relative.
    pub SpriteAssetPath, empty = "No sprite", extensions = ["sprite"]
}

/// What the animator has loaded and where it is in it. Never authored.
#[derive(Clone, Debug, Default)]
pub struct AnimatorState {
    /// The loaded sprite and the path it came from.
    pub sprite: Option<(String, Arc<Sprite>)>,
    /// The path that failed to load (not retried until it changes).
    pub failed: String,
    /// Milliseconds since the current tag started, before `speed`.
    pub elapsed_ms: f64,
    /// The tag the clock runs for.
    pub clock_tag: String,
    /// The sheet and grid are set on the sprite renderer.
    pub bound: bool,
    /// The last frame written.
    pub frame: i32,
    /// The tag has played its repeats.
    pub finished: bool,
}

/// Plays a `.sprite` file's animation tag on the object's `SpriteComponent`.
/// Place it next to one: it sets that sprite's image to the `.sprite`'s sheet
/// and steps its frame. Set `tag` (or call `play`) to choose the animation;
/// an empty or unknown tag plays every frame in order.
#[engine_class(category = "Rendering", clone, debug, serialize, deserialize)]
#[category("Sprite Animator", category_color = "#F59E0B")]
#[serde(default)]
pub struct SpriteAnimatorComponent {
    #[property(category = "Sprite Animator")]
    pub enabled: bool,
    /// The `.sprite` file (project-relative). Its sheet image is the
    /// `<name>.sheet.png` the editor writes beside it on save.
    #[property(category = "Sprite Animator")]
    pub sprite: SpriteAssetPath,
    /// The animation tag to play; empty plays every frame.
    #[property(category = "Sprite Animator")]
    pub tag: String,
    /// Playback speed: 1 is as authored, 2 twice as fast.
    #[property(min = 0.0, max = 16.0, step = 0.05, category = "Sprite Animator")]
    pub speed: f32,
    /// Whether time advances. Off holds the current frame.
    #[property(category = "Sprite Animator")]
    pub playing: bool,
    /// Runtime state.
    #[serde(skip)]
    pub state: AnimatorState,
}

#[world_component]
impl SpriteAnimatorComponent {}

impl Default for SpriteAnimatorComponent {
    fn default() -> Self {
        Self {
            enabled: true,
            sprite: SpriteAssetPath::default(),
            tag: String::new(),
            speed: 1.0,
            playing: true,
            state: AnimatorState::default(),
        }
    }
}

/// Where a project-relative path lives on disk.
fn absolute(path: &str) -> PathBuf {
    match engine_state::get_project_path() {
        Some(root) => Path::new(&root).join(path),
        None => PathBuf::from(path),
    }
}

/// The sheet image of a `.sprite` path, project-relative (`a/b.sprite`
/// to `a/b.sheet.png`).
pub fn sheet_asset(sprite_path: &str) -> String {
    Path::new(sprite_path)
        .with_extension("sheet.png")
        .to_string_lossy()
        .replace('\\', "/")
}

fn load(path: &str) -> Result<Arc<Sprite>, String> {
    let bytes = engine_fs::virtual_fs::read_file(&absolute(path)).map_err(|e| e.to_string())?;
    sprite_format::io::from_bytes(&bytes)
        .map(Arc::new)
        .map_err(|e| e.to_string())
}

/// What one animator step decides.
#[derive(Debug, PartialEq, Eq)]
pub struct Step {
    pub frame: usize,
    pub finished: bool,
}

/// The frame `elapsed_ms` of playback shows, for a tag by name.
pub fn step(sprite: &Sprite, tag: &str, elapsed_ms: f64) -> Step {
    let tag = (!tag.is_empty())
        .then(|| sprite.tags.iter().find(|t| t.name == tag))
        .flatten();
    let at = playback::frame_at(sprite, tag, elapsed_ms);
    Step {
        frame: at.frame,
        finished: at.finished,
    }
}

impl SpriteAnimatorComponent {
    /// Advance by `dt` seconds; returns the grid and frame to show once the
    /// sprite is loaded.
    fn advance(&mut self, dt: f32) -> Option<(SheetLayout, usize)> {
        let path = self.sprite.0.clone();
        if path.is_empty() {
            self.state = AnimatorState::default();
            return None;
        }
        if self.state.sprite.as_ref().map(|(p, _)| p.as_str()) != Some(path.as_str()) {
            if self.state.failed == path {
                return None;
            }
            match load(&path) {
                Ok(sprite) => {
                    self.state = AnimatorState {
                        sprite: Some((path, sprite)),
                        ..AnimatorState::default()
                    };
                }
                Err(message) => {
                    tracing::warn!("sprite animator: cannot load {path}: {message}");
                    self.state = AnimatorState {
                        failed: path,
                        ..AnimatorState::default()
                    };
                    return None;
                }
            }
        }
        let sprite = self.state.sprite.as_ref()?.1.clone();
        if self.state.clock_tag != self.tag {
            self.state.clock_tag = self.tag.clone();
            self.state.elapsed_ms = 0.0;
            self.state.finished = false;
        }
        if self.playing && !self.state.finished {
            self.state.elapsed_ms += dt as f64 * 1000.0 * self.speed.max(0.0) as f64;
        }
        let at = step(&sprite, &self.tag, self.state.elapsed_ms);
        self.state.finished = at.finished;
        Some((SheetLayout::for_sprite(&sprite), at.frame))
    }
}

/// Writes `value` to the sibling sprite's property unless it already holds it.
fn put(world: &mut World, owner: Entity, property: &str, value: serde_json::Value) {
    let same = get_component_property(world, owner, SPRITE_CLASS, 0, property)
        .map(|current| current == value)
        .unwrap_or(false);
    if !same {
        let _ = set_component_property(world, owner, SPRITE_CLASS, 0, property, value);
    }
}

impl WorldActor for SpriteAnimatorComponent {
    fn enabled(&self) -> bool {
        self.enabled
    }

    fn construct(world: &mut World, _cx: &mut ActorCx<'_>, instance: Entity) {
        // A changed sprite or tag rebinds the renderer on the next tick.
        if let Some(mut a) = world.get_mut::<Self>(instance) {
            a.state.bound = false;
            a.state.clock_tag.clear();
            a.state.sprite = None;
            a.state.failed.clear();
        }
    }

    fn tick(world: &mut World, cx: &mut ActorCx<'_>, instance: Entity, dt: f32) {
        let Some(mut a) = world.get_mut::<Self>(instance) else {
            return;
        };
        let Some((layout, frame)) = a.advance(dt) else {
            return;
        };
        let need_bind = !a.state.bound;
        let changed = a.state.frame != frame as i32 || need_bind;
        a.state.frame = frame as i32;
        let sheet = sheet_asset(&a.sprite.0);
        drop(a);
        if !changed {
            return;
        }
        let owner = cx.entity;
        // No sibling sprite: nothing to animate.
        if resolve_instance(world, owner, SPRITE_CLASS, 0).is_none() {
            return;
        }
        if need_bind {
            put(world, owner, "texture", json!(sheet));
            put(world, owner, "atlas_columns", json!(layout.columns));
            put(world, owner, "atlas_rows", json!(layout.rows));
        }
        put(world, owner, "atlas_frame", json!(frame));
        if let Some(mut a) = world.get_mut::<Self>(instance) {
            a.state.bound = true;
        }
    }
}

// ── Script methods ──────────────────────────────────────────────────────────

#[pulsar_scenedb::component_methods]
impl SpriteAnimatorComponent {
    /// Start `tag` from its first frame (empty: every frame in order).
    #[world_method(category = "Sprite")]
    fn play(world: &mut World, entity: Entity, tag: String) -> Result<(), String> {
        let mut a = world
            .get_mut::<SpriteAnimatorComponent>(entity)
            .ok_or("SpriteAnimatorComponent is missing")?;
        a.tag = tag;
        a.state.clock_tag.clear();
        a.state.finished = false;
        a.playing = true;
        Ok(())
    }

    /// Hold the current frame.
    #[world_method(category = "Sprite")]
    fn stop(world: &mut World, entity: Entity) -> Result<(), String> {
        let mut a = world
            .get_mut::<SpriteAnimatorComponent>(entity)
            .ok_or("SpriteAnimatorComponent is missing")?;
        a.playing = false;
        Ok(())
    }

    /// Whether the current tag has played all its repeats.
    #[reflect_method(side_effect_free, category = "Sprite")]
    fn is_finished(&self) -> bool {
        self.state.finished
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sprite_format::Sprite;

    fn sprite() -> Sprite {
        let mut s = Sprite::new(4, 4).unwrap();
        for i in 0..3 {
            s.add_frame(i);
        }
        for f in &mut s.frames {
            f.duration_ms = 100;
        }
        let t = s.add_tag(1, 3);
        s.tags[t].name = "walk".into();
        s
    }

    #[test]
    fn sheet_path_follows_the_editor_convention() {
        assert_eq!(sheet_asset("art/hero.sprite"), "art/hero.sheet.png");
    }

    #[test]
    fn an_unknown_tag_plays_every_frame() {
        let s = sprite();
        assert_eq!(step(&s, "", 0.0).frame, 0);
        assert_eq!(step(&s, "missing", 150.0).frame, 1);
    }

    #[test]
    fn a_tag_stays_inside_its_range() {
        let s = sprite();
        assert_eq!(step(&s, "walk", 0.0).frame, 1);
        assert_eq!(step(&s, "walk", 250.0).frame, 3);
    }

    #[test]
    fn the_default_animator_plays() {
        let a = SpriteAnimatorComponent::default();
        assert!(a.enabled && a.playing);
        assert_eq!(a.speed, 1.0);
    }
}
