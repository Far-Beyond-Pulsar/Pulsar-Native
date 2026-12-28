//! Named sets of a level's objects that a script turns on and off: a quest's
//! variant of a village.
//!
//! An object is in the layer its [`LAYER_PROP`] names, with everything under
//! it. A layer that is off is out of the world, wherever the viewer is, and
//! what play changed in it comes back with it. A layer is on when the level
//! starts, unless the World Settings list it under [`OFF_AT_START_KEY`].
//!
//! What is asked for here is done by the next step of the level's streaming. A
//! level that does not stream has its layers all the same: only they come and
//! go in it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Mutex, PoisonError};

use pulsar_scenedb::World;
use serde_json::Value;

use crate::scene::RenderProps;

/// The prop of an object that names its layer.
pub const LAYER_PROP: &str = "layer";
/// In the level's `world_settings`: the names of the layers that are off when
/// it starts, with commas between them.
pub const OFF_AT_START_KEY: &str = "layers_off_at_start";

#[derive(Default)]
struct State {
    /// The layers the level has.
    known: BTreeSet<String>,
    off_at_start: BTreeSet<String>,
    /// What play turned on or off, whether or not it was so before.
    set: BTreeMap<String, bool>,
    /// The layers the level's streaming has followed since they were set.
    settled: BTreeSet<String>,
}

impl State {
    fn is_on(&self, layer: &str) -> bool {
        let at_start = || !self.off_at_start.contains(layer);
        self.set.get(layer).copied().unwrap_or_else(at_start)
    }
}

/// The world's layers, beside it, as the sources are.
#[derive(Default)]
struct Shared(Mutex<State>);

fn with_state<R>(world: &World, run: impl FnOnce(&mut State) -> R) -> R {
    let shared = world.extension::<Shared>();
    let mut state = shared.0.lock().unwrap_or_else(PoisonError::into_inner);
    run(&mut state)
}

/// The layer that the props of an object put it in.
pub(super) fn named_in(props: &HashMap<String, Value>) -> Option<&str> {
    let layer = props.get(LAYER_PROP)?.as_str()?.trim();
    (!layer.is_empty()).then_some(layer)
}

/// Whether an object of `world` names a layer, whoever put the level there. It
/// looks at every object until one does: for the start of a level, not a tick.
pub fn are_named_in(world: &World) -> bool {
    let mut objects = world.query::<&RenderProps>();
    objects.any(|(_, it)| named_in(&it.props).is_some())
}

/// The layers that objects of `world` name, in the order of their names. It
/// looks at every object: for a menu that opens, not a frame.
pub fn named_by_objects(world: &World) -> BTreeSet<String> {
    let mut objects = world.query::<&RenderProps>();
    let mut layers = BTreeSet::new();
    for (_, it) in &mut objects {
        if let Some(layer) = named_in(&it.props) {
            if !layers.contains(layer) {
                layers.insert(layer.to_owned());
            }
        }
    }
    layers
}

/// The names in a `text` as [`OFF_AT_START_KEY`] has it.
pub fn names_in(text: &str) -> impl Iterator<Item = &str> {
    text.split(',').map(str::trim).filter(|it| !it.is_empty())
}

/// Turn `layer` on or off. `false` when the level has no such layer.
pub fn set_on(world: &World, layer: &str, on: bool) -> bool {
    with_state(world, |state| {
        if !state.known.contains(layer) {
            return false;
        }
        if state.is_on(layer) != on {
            state.settled.remove(layer);
        }
        state.set.insert(layer.to_owned(), on);
        true
    })
}

/// Whether `layer` is on, or about to be. `false` for one the level does not
/// have.
pub fn is_on(world: &World, layer: &str) -> bool {
    with_state(world, |state| {
        state.known.contains(layer) && state.is_on(layer)
    })
}

/// Whether what was last asked of `layer` is done: it is on and what of it is
/// near is in the world, or it is off and out of it. It waits for everything
/// else that is streaming in, and is also true when a part of the layer could
/// not be read; the log says which.
pub fn is_ready(world: &World, layer: &str) -> bool {
    with_state(world, |state| state.settled.contains(layer))
}

/// The layers of the level, in the order of their names.
pub fn all(world: &World) -> Vec<String> {
    with_state(world, |state| state.known.iter().cloned().collect())
}

/// What play turned on or off, for a save.
pub fn set_by_play(world: &World) -> BTreeMap<String, bool> {
    with_state(world, |state| state.set.clone())
}

/// For the game, when a level begins: the layers it has, with what a save says
/// of them.
pub fn begin(
    world: &World,
    layers: &[String],
    world_settings: &Value,
    saved: BTreeMap<String, bool>,
) {
    let off = world_settings.get(OFF_AT_START_KEY).and_then(Value::as_str);
    let off = names_in(off.unwrap_or_default());
    with_state(world, |state| {
        *state = State {
            known: layers.iter().cloned().collect(),
            off_at_start: off.map(str::to_owned).collect(),
            set: saved,
            settled: BTreeSet::new(),
        };
        // One the level has no more is nothing a later save should speak of.
        let State { known, set, .. } = state;
        set.retain(|layer, _| known.contains(layer));
    });
}

/// For the game, when a level ends.
pub fn clear(world: &World) {
    with_state(world, |state| *state = State::default());
}

/// Whether each of `layers` is on.
pub(super) fn are_on(world: &World, layers: &[String]) -> Vec<bool> {
    with_state(world, |state| {
        // Without `begin` (a tool that streams a level), all of them are.
        layers.iter().map(|layer| state.is_on(layer)).collect()
    })
}

/// What was asked of every layer is done.
pub(super) fn settled(world: &World) {
    with_state(world, |state| {
        if state.settled.len() != state.known.len() {
            state.settled = state.known.clone();
        }
    });
}
