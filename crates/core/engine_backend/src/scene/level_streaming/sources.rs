//! Where the world is wanted, and whether it is there.
//!
//! The game gives the viewer, the player's view target and, on a server, every
//! player's character. A plugin adds to them with a
//! [`StreamingSourceRegistration`], running code with [`add`]: a teleport adds a
//! source where it goes, waits until [`area_state`] is [`AreaState::Ready`], and
//! removes it. All of it is on the world, whether or not its level streams, so a
//! plugin that streams data of its own follows the same places
//! ([`streaming_sources`]).

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, PoisonError};

use pulsar_scenedb::World;

/// Somewhere content is wanted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StreamingSource {
    /// In the world, metres.
    pub position: [f64; 3],
    /// Metres a second: what lies ahead comes in before. Zero when unknown.
    pub velocity: [f64; 3],
    /// Times each cell's own range: 1 is normal, and it is kept between 0.1
    /// and 4.
    pub range_scale: f32,
    /// The higher one gets more of the time for loading. The viewer is 0.
    pub priority: i8,
    /// The one [`add`] gave; `None` for the game's and the plugins' own.
    pub id: Option<SourceId>,
}

impl StreamingSource {
    /// A source at rest.
    pub fn at(position: [f64; 3]) -> Self {
        Self {
            position,
            velocity: [0.0; 3],
            range_scale: 1.0,
            priority: 0,
            id: None,
        }
    }
}

impl From<[f64; 3]> for StreamingSource {
    fn from(position: [f64; 3]) -> Self {
        Self::at(position)
    }
}

/// A source that running code added.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SourceId(pub(super) u64);

impl SourceId {
    /// For a script, which holds it as a number.
    pub fn to_bits(self) -> i64 {
        self.0 as i64
    }

    pub fn from_bits(bits: i64) -> Self {
        Self(bits as u64)
    }
}

/// Whether everything a source wants is in the world.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AreaState {
    /// There is no such source.
    Unknown,
    /// `left` cells are still to come; 0 before the first look.
    Loading {
        left: u32,
    },
    Ready,
    /// All is there but the cells that could not be read.
    Failed {
        cells: u32,
    },
}

/// A plugin's sources.
pub struct StreamingSourceRegistration {
    /// The plugin that registers it.
    pub origin: &'static str,
    /// Stable id within the plugin.
    pub name: &'static str,
    /// Adds the places where content is wanted now. Asked every tick while the
    /// world is read, so it has to be quick.
    pub sources: fn(&World, &mut Vec<StreamingSource>),
}

impl pulsar_plugins::Contribution for StreamingSourceRegistration {
    const CATEGORY: &'static str = "level.streaming_source";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(StreamingSourceRegistration);

/// What a plugin streams by itself, for who waits for an area: a navmesh, say.
pub struct AreaReadyRegistration {
    /// The plugin that registers it.
    pub origin: &'static str,
    /// Stable id within the plugin.
    pub name: &'static str,
    /// Whether the plugin has everything for the source; a source far from its
    /// data is ready. Asked each time a script asks for the area once the level's
    /// own cells are in, on the script's thread, so it has to be quick. Every
    /// plugin is asked, also while another one is not ready: it may begin its
    /// part then.
    pub is_ready: fn(&World, &StreamingSource) -> bool,
}

impl pulsar_plugins::Contribution for AreaReadyRegistration {
    const CATEGORY: &'static str = "level.area_ready";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(AreaReadyRegistration);

#[derive(Default)]
struct State {
    /// Ids that were given are not given again in this world.
    last: u64,
    added: BTreeMap<SourceId, StreamingSource>,
    /// All of the last tick.
    now: Arc<[StreamingSource]>,
    areas: HashMap<SourceId, AreaState>,
}

/// The world's sources, beside it: code that only reads the world asks for an
/// area too.
#[derive(Default)]
struct Shared(Mutex<State>);

fn with_state<R>(world: &World, run: impl FnOnce(&mut State) -> R) -> R {
    let shared = world.extension::<Shared>();
    let mut state = shared.0.lock().unwrap_or_else(PoisonError::into_inner);
    run(&mut state)
}

/// Content is wanted at `source` until [`remove`], or until the level ends.
pub fn add(world: &World, source: StreamingSource) -> SourceId {
    with_state(world, |state| {
        state.last += 1;
        let id = SourceId(state.last);
        let source = StreamingSource {
            id: Some(id),
            ..source
        };
        state.added.insert(id, source);
        id
    })
}

/// The source `id` is now `source`. `false` when there is none.
pub fn set(world: &World, id: SourceId, source: StreamingSource) -> bool {
    with_state(world, |state| {
        let Some(place) = state.added.get_mut(&id) else {
            return false;
        };
        // What is known of it is of what it wanted.
        if (place.position, place.range_scale) != (source.position, source.range_scale) {
            state.areas.remove(&id);
        }
        *place = StreamingSource {
            id: Some(id),
            ..source
        };
        true
    })
}

/// The source `id` as it was given.
pub fn get(world: &World, id: SourceId) -> Option<StreamingSource> {
    with_state(world, |state| state.added.get(&id).copied())
}

/// `false` when there is no such source.
pub fn remove(world: &World, id: SourceId) -> bool {
    with_state(world, |state| {
        state.areas.remove(&id);
        state.added.remove(&id).is_some()
    })
}

/// Everywhere content was wanted in the last tick. Where no game plays, where
/// the world is looked at from.
pub fn streaming_sources(world: &World) -> Arc<[StreamingSource]> {
    let now = with_state(world, |state| Arc::clone(&state.now));
    if now.is_empty() {
        return Arc::new([StreamingSource::at(world.asset_focus())]);
    }
    now
}

/// Whether all of `answers` are yes. It takes every one of them: a plugin may
/// begin its part when it is asked, so none waits for the one before it.
fn are_all(answers: impl Iterator<Item = bool>) -> bool {
    answers.fold(true, |all, answer| all & answer)
}

/// Whether what `id` wants is in the world, and ready for every plugin that
/// has a say ([`AreaReadyRegistration`]).
pub fn area_state(world: &World, id: SourceId) -> AreaState {
    let Some((area, source)) = with_state(world, |state| {
        let area = state.areas.get(&id).copied();
        let source = *state.added.get(&id)?;
        Some((area.unwrap_or(AreaState::Loading { left: 0 }), source))
    }) else {
        return AreaState::Unknown;
    };
    let ready = |plugin: &AreaReadyRegistration| (plugin.is_ready)(world, &source);
    match area {
        AreaState::Ready if !are_all(pulsar_plugins::registered().map(ready)) => {
            AreaState::Loading { left: 0 }
        }
        area => area,
    }
}

/// For the game, every tick: all sources, from its `own` ones on.
pub fn collect(world: &World, own: Vec<StreamingSource>) -> Arc<[StreamingSource]> {
    let mut all = own;
    for registration in pulsar_plugins::registered::<StreamingSourceRegistration>() {
        (registration.sources)(world, &mut all);
    }
    with_state(world, |state| {
        // An id is only for those that were given one.
        all.iter_mut().for_each(|source| source.id = None);
        all.extend(state.added.values().copied());
        all.retain(|source| {
            let numbers = source.position.iter().chain(&source.velocity);
            numbers.copied().all(f64::is_finite)
        });
        state.now = all.into();
        Arc::clone(&state.now)
    })
}

/// For the game, after a tick has streamed: what is known of each source that
/// running code added.
pub fn tell_areas(world: &World, area: impl Fn(SourceId) -> AreaState) {
    with_state(world, |state| {
        // One added since this tick looked is not known yet, nor is one that
        // was moved since.
        let looked = state.now.iter().filter_map(|then| Some((then.id?, then)));
        let same = looked.filter(|(id, then)| state.added.get(id) == Some(then));
        state.areas = same.map(|(id, _)| (id, area(id))).collect();
    });
}

/// For the game, when a level ends: its sources end with it.
pub fn clear(world: &World) {
    with_state(world, |state| {
        state.added.clear();
        state.areas.clear();
        state.now = Arc::new([]);
    });
}

#[cfg(test)]
mod tests {
    use super::are_all;

    #[test]
    fn every_plugin_is_asked_also_after_one_that_is_not_ready() {
        let mut asked = 0;
        let answers = [false, true, false].into_iter().inspect(|_| asked += 1);
        assert!(!are_all(answers));
        assert_eq!(asked, 3);
        assert!(are_all([true, true].into_iter()));
        assert!(are_all(std::iter::empty()));
    }
}
