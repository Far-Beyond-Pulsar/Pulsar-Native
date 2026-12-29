//! Named sets of a level's objects that a script turns on and off: a quest's
//! variant of a village.
//!
//! An object is in the layer its [`LAYER_PROP`] names, with everything under
//! it. A layer that is off is out of the world, wherever the viewer is, and
//! what play changed in it comes back with it. A layer is on when the level
//! starts, unless the World Settings list it under [`OFF_AT_START_KEY`].
//!
//! Between the two it can be [`LayerState::Ready`]: out of the world as one that
//! is off, but what is near of it was read from disk, so it is soon there when
//! it is turned on.
//!
//! What is asked for here is done by the next step of the level's streaming. A
//! level that does not stream has its layers all the same: only they come and
//! go in it.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{Mutex, PoisonError};

use bincode::{Decode, Encode};
use pulsar_scenedb::World;
use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use crate::scene::RenderProps;

/// The prop of an object that names its layer.
pub const LAYER_PROP: &str = "layer";
/// In the level's `world_settings`: the names of the layers that are off when
/// it starts, with commas between them.
pub const OFF_AT_START_KEY: &str = "layers_off_at_start";

/// What is asked of a layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Encode, Decode)]
pub enum LayerState {
    Off,
    /// Loaded, and not in the world.
    Ready,
    On,
}

impl From<bool> for LayerState {
    fn from(on: bool) -> Self {
        if on {
            Self::On
        } else {
            Self::Off
        }
    }
}

/// How a save spells [`LayerState::Ready`]. The others are `true` and `false`,
/// as before there was a third.
const READY: &str = "ready";

impl Serialize for LayerState {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Off => to.serialize_bool(false),
            Self::Ready => to.serialize_str(READY),
            Self::On => to.serialize_bool(true),
        }
    }
}

impl<'de> Deserialize<'de> for LayerState {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        match Value::deserialize(from)? {
            Value::Bool(on) => Ok(on.into()),
            Value::String(word) if word == READY => Ok(Self::Ready),
            other => Err(D::Error::custom(format!("{other} is no state of a layer"))),
        }
    }
}

/// What play last made of a layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct Setting {
    /// Above that of every setting there was when it was made. What a save
    /// says is older than all.
    count: u64,
    state: LayerState,
}

#[derive(Default)]
struct State {
    /// The layers the level has.
    known: BTreeSet<String>,
    off_at_start: BTreeSet<String>,
    /// What play set, whether or not it was so before.
    set: BTreeMap<String, Setting>,
    /// The layers the level's streaming has followed since they were set.
    settled: BTreeSet<String>,
}

impl State {
    fn make(&mut self, layer: &str, setting: Setting) {
        if self.of(layer) != setting.state {
            self.settled.remove(layer);
        }
        self.set.insert(layer.to_owned(), setting);
    }

    fn of(&self, layer: &str) -> LayerState {
        let at_start = || LayerState::from(!self.off_at_start.contains(layer));
        self.set.get(layer).map_or_else(at_start, |set| set.state)
    }
}

/// What the servers of one world tell each other of it: what play set, `None`
/// when that is nothing.
pub fn told(world: &World) -> Option<Vec<u8>> {
    with_state(world, |state| {
        let some = !state.set.is_empty();
        some.then(|| serde_json::to_vec(&state.set).ok()).flatten()
    })
}

/// Take what another server [`told`]. What was set last holds, so all servers
/// come to the same, whoever was away; of what was set at the same time, that
/// a layer is on, and then that it is ready.
pub fn hear(world: &World, told: &[u8]) -> Result<(), String> {
    let told: BTreeMap<String, Setting> =
        serde_json::from_slice(told).map_err(|error| error.to_string())?;
    with_state(world, |state| {
        for (layer, setting) in told {
            let newer = state.set.get(&layer).is_none_or(|set| *set < setting);
            if newer && state.known.contains(&layer) {
                state.make(&layer, setting);
            }
        }
    });
    Ok(())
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
pub fn named_in(props: &HashMap<String, Value>) -> Option<&str> {
    let layer = props.get(LAYER_PROP)?.as_str()?.trim();
    (!layer.is_empty()).then_some(layer)
}

/// Whether an object of `world` names a layer, whoever put the level there. It
/// looks at every object until one does: for the start of a level, not a tick.
pub fn are_named_in(world: &World) -> bool {
    let mut objects = world.query::<&RenderProps>();
    objects.any(|(_, it)| named_in(&it.props).is_some())
}

/// Turn `layer` on or off. `false` when the level has no such layer.
pub fn set_on(world: &World, layer: &str, on: bool) -> bool {
    set(world, layer, on.into())
}

/// Ask for `layer` to be so. `false` when the level has no such layer.
pub fn set(world: &World, layer: &str, to: LayerState) -> bool {
    with_state(world, |state| {
        if !state.known.contains(layer) {
            return false;
        }
        if state.set.get(layer).is_none_or(|set| set.state != to) {
            let newest = state.set.values().map(|set| set.count).max();
            let count = newest.map_or(1, |count| count.saturating_add(1));
            state.make(layer, Setting { count, state: to });
        }
        true
    })
}

/// What was last asked of `layer`. `None` for one the level does not have.
pub fn state(world: &World, layer: &str) -> Option<LayerState> {
    with_state(world, |state| {
        state.known.contains(layer).then(|| state.of(layer))
    })
}

/// Whether `layer` is on, or about to be. `false` for one the level does not
/// have.
pub fn is_on(world: &World, layer: &str) -> bool {
    state(world, layer) == Some(LayerState::On)
}

/// Whether what was last asked of `layer` is done: it is on and what of it is
/// near is in the world, it is [`LayerState::Ready`] and that is loaded and out
/// of the world, or it is off and out of it. It waits for everything else that
/// is streaming in, and is also true when a part of the layer could not be read;
/// the log says which.
pub fn is_ready(world: &World, layer: &str) -> bool {
    with_state(world, |state| state.settled.contains(layer))
}

/// The layers of the level, in the order of their names.
pub fn all(world: &World) -> Vec<String> {
    with_state(world, |state| state.known.iter().cloned().collect())
}

/// What play set, for a save.
pub fn set_by_play(world: &World) -> BTreeMap<String, LayerState> {
    with_state(world, |state| {
        let set = state.set.iter();
        set.map(|(layer, set)| (layer.clone(), set.state)).collect()
    })
}

/// For the game, when a level begins: the layers it has, with what a save says
/// of them.
pub fn begin(
    world: &World,
    layers: &[String],
    world_settings: &Value,
    saved: BTreeMap<String, LayerState>,
) {
    let off = world_settings.get(OFF_AT_START_KEY).and_then(Value::as_str);
    let off = off.unwrap_or_default().split(',').map(str::trim);
    with_state(world, |state| {
        *state = State {
            known: layers.iter().cloned().collect(),
            off_at_start: off.map(str::to_owned).collect(),
            set: saved
                .into_iter()
                .map(|(layer, state)| (layer, Setting { count: 0, state }))
                .collect(),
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

/// What was last asked of each of `layers`.
pub(super) fn states(world: &World, layers: &[String]) -> Vec<LayerState> {
    with_state(world, |state| {
        // Without `begin` (a tool that streams a level), all of them are on.
        layers.iter().map(|layer| state.of(layer)).collect()
    })
}

/// For the game: what was asked of every layer is done. The level's streaming
/// says so itself; a level that has none has nothing to take in or out.
pub fn settled(world: &World) {
    with_state(world, |state| {
        if state.settled.len() != state.known.len() {
            state.settled = state.known.clone();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A save from before there was a third state is read as it was meant.
    #[test]
    fn a_save_spells_on_and_off_as_it_always_did() {
        let json = r#"{"a":true,"b":false,"c":"ready"}"#;
        let layers: BTreeMap<String, LayerState> = serde_json::from_str(json).unwrap();
        let states: Vec<LayerState> = layers.values().copied().collect();
        assert_eq!(states, [LayerState::On, LayerState::Off, LayerState::Ready]);
        assert_eq!(serde_json::to_string(&layers).unwrap(), json);
        assert!(serde_json::from_str::<LayerState>("\"loud\"").is_err());
    }

    /// Whoever is heard first, all servers come to the same.
    #[test]
    fn of_what_is_set_at_once_on_wins_and_then_ready() {
        let says = |state: &str| format!(r#"{{"quest":{{"count":1,"state":{state}}}}}"#);
        let (off, ready, on) = (says("false"), says("\"ready\""), says("true"));
        let after = |told: &[&String]| {
            let world = World::new();
            let layers = ["quest".to_owned()];
            begin(&world, &layers, &Value::Null, BTreeMap::new());
            for told in told {
                hear(&world, told.as_bytes()).unwrap();
            }
            assert!(hear(&world, says("\"loud\"").as_bytes()).is_err());
            state(&world, "quest")
        };
        for told in [
            [&off, &ready, &on],
            [&on, &ready, &off],
            [&ready, &on, &off],
        ] {
            assert_eq!(after(&told), Some(LayerState::On));
        }
        assert_eq!(after(&[&ready, &off]), Some(LayerState::Ready));
        assert_eq!(after(&[&off, &ready]), Some(LayerState::Ready));
    }
}
