//! A reference to another object written as text: its id, or else its name.

use pulsar_scenedb::{Entity, World};

use crate::{Name, SceneWorldExt as _};

/// Seconds between searches for a name nothing has.
const RETRY: f32 = 0.5;

/// What a textual reference last led to, so that a frame does not search the
/// world. Keep one beside the component that holds the text.
#[derive(Debug, Default)]
pub struct NamedObject {
    text: String,
    object: Option<Entity>,
    wait: f32,
}

impl NamedObject {
    /// The object `text` names: by id, else by name. `dt` paces the search for
    /// a name that nothing has.
    pub fn find(&mut self, world: &World, text: &str, dt: f32) -> Option<Entity> {
        let text = text.trim();
        if text != self.text {
            *self = Self {
                text: text.to_owned(),
                ..Self::default()
            };
        }
        if text.is_empty() {
            return None;
        }
        if let Some(object) = self.object {
            if world.stable_id_of(object) == Some(text)
                || world.get::<Name>(object).is_some_and(|name| name.0 == text)
            {
                return Some(object);
            }
            self.object = None;
            self.wait = 0.0;
        }
        if let Some(object) = world.entity_for(text) {
            self.object = Some(object);
            return Some(object);
        }
        self.wait -= dt;
        if self.wait <= 0.0 {
            self.wait = RETRY;
            self.object = world
                .query::<&Name>()
                .find(|(_, name)| name.0 == text)
                .map(|(entity, _)| entity);
        }
        self.object
    }
}
