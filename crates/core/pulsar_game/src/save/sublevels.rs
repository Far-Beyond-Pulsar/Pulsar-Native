//! The levels shown inside the level that is saved (`SubLevelDisplayComponent`).
//!
//! An object of a sublevel is saved like any other: its id is its display's
//! object id and its own (`door/lamp`). What a save needs of the sublevel is
//! its file: to compare with when it is made ([`Shown::add_to`]), and to have the
//! objects in the world before the saved values are written onto them
//! ([`Sublevel`]). Only the sublevels a save speaks of are in it; the others come
//! in as in a new game.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use engine_backend::scene::{
    frames, sublevel_display, PreparedLevelFile, RuntimeLevel, SceneWorldExt,
};
use pulsar_class::ClassRegistry;
use pulsar_scenedb::World;

use super::capture::Capture;
use super::format::{ParentState, SaveData};

/// The levels displays showed when a level was captured, by the id of the
/// display's object.
#[derive(Clone, Default, PartialEq)]
pub(crate) struct Shown(Vec<(String, String)>);

/// Every display whose object `id` could be in: `a/b/c` is in `a` and `a/b`.
fn displays_of(id: &str) -> impl Iterator<Item = &str> {
    id.match_indices('/').map(|(at, _)| &id[..at])
}

pub(crate) fn read(level: &str, registry: &ClassRegistry) -> Result<PreparedLevelFile, String> {
    let failed = |error: String| format!("the sublevel '{level}' could not be read: {error}");
    let path =
        sublevel_display::resolve(level).ok_or_else(|| failed("no project is open".into()))?;
    RuntimeLevel::prepare(&path, registry).map_err(|error| failed(error.to_string()))
}

impl Shown {
    pub(crate) fn in_world(world: &World) -> Self {
        Self(sublevel_display::shown(world))
    }

    /// Add to `level`, the file `capture` is compared with, the sublevels it has
    /// objects of.
    pub(crate) fn add_to(
        &self,
        level: &mut PreparedLevelFile,
        capture: &Capture,
    ) -> Result<(), String> {
        if self.0.is_empty() {
            return Ok(());
        }
        let parents = capture.objects.values().filter_map(|o| match &o.parent {
            Some(ParentState::Object(id)) => Some(id),
            _ => None,
        });
        let needed: HashSet<&str> = (capture.objects.values().map(|object| &object.id))
            .chain(parents)
            .chain(&capture.gone)
            .chain(capture.referred.values().map(|object| &object.id))
            .flat_map(|id| displays_of(id))
            .collect();
        let registry = level.registry().clone();
        let mut files = HashMap::new();
        for (owner, name) in &self.0 {
            if !needed.contains(owner.as_str()) {
                continue;
            }
            let file = match files.get(name) {
                Some(file) => Arc::clone(file),
                None => {
                    let file = Arc::new(read(name, &registry)?);
                    files.insert(name, Arc::clone(&file));
                    file
                }
            };
            level.append_shown(owner, &file);
        }
        Ok(())
    }

    /// The ones `save` speaks of, and those with a script of `scripts` (ids),
    /// whose `begin_play` must not come after the saved game's.
    pub(crate) fn named_by(
        &self,
        save: &SaveData,
        scripts: &HashSet<String>,
    ) -> BTreeMap<String, String> {
        if self.0.is_empty() {
            return BTreeMap::new();
        }
        let strings = save.strings();
        let named: HashSet<&str> = strings
            .iter()
            .chain(scripts)
            .flat_map(|id| displays_of(id))
            .collect();
        let shown = self.0.iter();
        shown
            .filter(|(owner, _)| named.contains(owner.as_str()))
            .cloned()
            .collect()
    }
}

/// A sublevel a save speaks of, read and ready to be shown.
pub(crate) struct Sublevel {
    owner: String,
    level: String,
    file: Arc<PreparedLevelFile>,
}

/// The sublevels of `save`, a display before the ones in its level. One that
/// cannot be read is left out, as the game shows none then.
pub(crate) fn prepare(save: &SaveData, registry: &ClassRegistry) -> Vec<Sublevel> {
    let mut files: HashMap<&str, Option<Arc<PreparedLevelFile>>> = HashMap::new();
    // An outer display's id is the beginning of an inner one's, so it is first.
    save.sublevels
        .iter()
        .filter_map(|(owner, level)| {
            let file = files.entry(level).or_insert_with(|| {
                read(level, registry)
                    .map(Arc::new)
                    .map_err(|error| tracing::warn!("Saved changes left out: {error}"))
                    .ok()
            });
            Some(Sublevel {
                owner: owner.clone(),
                level: level.clone(),
                file: file.clone()?,
            })
        })
        .collect()
}

/// Bring `sublevels` into a world that has their level.
pub(crate) fn show(world: &mut World, sublevels: &[Sublevel]) {
    if sublevels.is_empty() {
        return;
    }
    profiling::profile_scope!("save::show_sublevels");
    for sublevel in sublevels {
        // The display may be gone in a newer version of the level.
        if let Some(owner) = world.entity_for(&sublevel.owner) {
            sublevel_display::show(world, owner, &sublevel.level, &sublevel.file);
        }
    }
    frames::sync_spaces(world);
}

/// Whether the object `id` is of a sublevel that is not shown.
pub(crate) fn is_hidden(world: &World, id: &str) -> bool {
    displays_of(id).any(|owner| {
        world.entity_for(owner).is_none_or(|owner| {
            world
                .get::<sublevel_display::LevelInstanceState>(owner)
                .is_none_or(|state| !state.loaded)
        })
    })
}
