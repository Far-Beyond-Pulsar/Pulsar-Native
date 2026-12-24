//! The copies of the level's objects that the server made while playing
//! ([`CopyOf`](pulsar_class::replication::CopyOf)), made here from the same
//! level file. The object in the world will not do: play has changed it, or it
//! is gone.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, TryRecvError};

use engine_backend::scene::{sublevel_display, LevelPart, PreparedLevelFile, SceneWorldExt};
use pulsar_scenedb::{Entity, World};

use crate::tick::TickLoop;

enum File {
    Reading(Receiver<Result<PreparedLevelFile, String>>),
    /// `None`: it cannot be read.
    Read(Option<PreparedLevelFile>),
}

/// An object copies are made of.
struct Source {
    /// `None`: the level has no such object.
    part: Option<LevelPart>,
    /// What the ids of its level begin with in the world.
    prefix: String,
}

/// Of the level in the world.
#[derive(Default)]
pub(super) struct Copies {
    /// The level (`None`) and the ones it shows, as far as copies need them.
    files: HashMap<Option<String>, File>,
    sources: HashMap<String, Source>,
}

impl Copies {
    /// Whether copies of `source` can be made now. The first time its level is
    /// read, on a worker.
    pub fn ready(&mut self, game: &TickLoop, source: &str) -> bool {
        if self.sources.contains_key(source) {
            return true;
        }
        let shown = sublevel_display::shown(&game.scene_store.read().world);
        // The innermost of the levels shown inside each other.
        let inside = shown
            .into_iter()
            .map(|(owner, level)| (sublevel_display::member_prefix(&owner), level))
            .filter(|(prefix, _)| source.starts_with(prefix))
            .max_by_key(|(prefix, _)| prefix.len());
        let (prefix, level) = match inside {
            Some((prefix, level)) => (prefix, Some(level)),
            None => (String::new(), None),
        };
        let file = self
            .files
            .entry(level.clone())
            .or_insert_with(|| File::Reading(game.read_level_again(level.clone())));
        if let File::Reading(result) = file {
            let read = match result.try_recv() {
                Ok(read) => read,
                Err(TryRecvError::Empty) => return false,
                Err(TryRecvError::Disconnected) => Err("its reader ended".into()),
            };
            let read = read.inspect_err(|error| {
                tracing::error!(?level, "The level's copied objects are not shown: {error}");
            });
            *file = File::Read(read.ok());
        }
        let File::Read(read) = file else {
            return false;
        };
        let part = read
            .as_ref()
            .and_then(|level| level.part(source.strip_prefix(prefix.as_str())?));
        self.sources
            .insert(source.to_owned(), Source { part, prefix });
        true
    }

    /// The copy `id` of `source`, if its level has it.
    pub fn make(&self, world: &mut World, source: &str, id: &str) -> Option<Entity> {
        let source = self.sources.get(source)?;
        let placed = source.part.as_ref()?.place(world, &source.prefix, id);
        placed.unwrap_or_else(|error| {
            tracing::warn!("Could not copy an object of the level: {error}");
            world.entity_for(id)
        })
    }
}
