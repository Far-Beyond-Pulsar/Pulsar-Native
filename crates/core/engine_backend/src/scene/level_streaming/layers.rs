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
//! A layer can also be unloaded ([`unload`]): it is off, and what play changed in
//! it is forgotten. When it is turned on again its objects are as the level has
//! them. How often that was done is counted ([`LayerSetting::unloads`]), so that
//! a server, a player or a save that hears only the last thing that was set
//! still knows of it.
//!
//! When several servers have one world, the first of them decides about its
//! layers ([`begin_shared`]). On another one, [`set`] and [`unload`] ask it. Until
//! it answers the layer stays as it was, on the server that asked too, so all
//! players see the same world, and [`is_waiting`] says so. While the first server
//! is away that is so until it is back.
//!
//! What it decides has a number that goes with its clock, so that it is newer than
//! what others heard of one before it. **Limit.** When its clock is set back while
//! it is away, or it decided more than once a second for long, a server that comes
//! back may decide with a lower number than one that another server still has.
//! When they meet, that older decision holds.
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

use crate::clock::SystemTime;
use crate::scene::RenderProps;

/// So many answers are remembered. A server that crashes asks again for what
/// waited when its store was written, and that was answered at most this many
/// answers ago. **Limit.** One that was answered before that is done again. So is
/// one whose answer both servers lost in a crash, if they meet each other before
/// one that knows it.
const ANSWERS: usize = 128;
/// The count of a setting that the server that decides has from its store.
const STORED: u64 = 1;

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

/// What play set a layer to, as servers, players and saves pass it on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub struct LayerSetting {
    pub state: LayerState,
    /// How often it was unloaded since the game began. When servers share the
    /// world, a number that is higher after each time.
    pub unloads: u32,
}

/// What a server wants a layer to be that is not the one that decides: the last
/// thing it was asked for, and not what came before.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode, Serialize, Deserialize)]
pub struct LayerAsk {
    /// No other one has it, so that it is done once however often it is heard.
    id: u64,
    state: LayerState,
    /// Forget what play changed, unless that was done since this
    /// [number](LayerSetting::unloads) was the last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    unload_after: Option<u32>,
}

/// The layers for which what was asked is done, each with the count and the
/// unloads of the setting that it was done for.
pub type Done = BTreeMap<String, (u64, u32)>;

/// What another server tells the one that decides.
#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub struct Here {
    asks: BTreeMap<String, LayerAsk>,
    done: Done,
}

/// The last answers: the count of the decision, and the [`LayerAsk::id`].
type Answers = BTreeSet<(u64, u64)>;

/// What the store of a server that shares its world has about layers, besides
/// what they are set to.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LayersShared {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    waiting: BTreeMap<String, LayerAsk>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    answered: Answers,
}

impl LayersShared {
    pub fn is_empty(&self) -> bool {
        self.waiting.is_empty() && self.answered.is_empty()
    }
}

/// How a save spells a layer that was unloaded. One that never was is its
/// [`LayerState`] alone.
#[derive(Serialize, Deserialize)]
struct Unloaded {
    state: LayerState,
    unloads: u32,
}

impl Serialize for LayerSetting {
    fn serialize<S: Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        let Self { state, unloads } = *self;
        match unloads {
            0 => state.serialize(to),
            _ => Unloaded { state, unloads }.serialize(to),
        }
    }
}

impl<'de> Deserialize<'de> for LayerSetting {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(from)?;
        let read = if value.is_object() {
            Unloaded::deserialize(value).map(|it| (it.state, it.unloads))
        } else {
            LayerState::deserialize(value).map(|state| (state, 0))
        };
        let (state, unloads) = read.map_err(D::Error::custom)?;
        Ok(Self { state, unloads })
    }
}

/// What the level's streaming has to do for a layer.
#[derive(Clone, Copy)]
pub(super) struct Asked {
    pub(super) state: LayerState,
    /// How often it was to be forgotten since the level began.
    pub(super) forgets: u32,
}

/// What play last made of a layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Setting {
    /// Above that of every setting there was when it was made. What a save
    /// says is older than all, and among saves that of the server that decides is
    /// the newest.
    count: u64,
    state: LayerState,
    /// See [`LayerSetting::unloads`]. No part of what is newer: the most that any
    /// server or save says of it holds.
    #[serde(default)]
    unloads: u32,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Decides {
    /// There is no other server.
    #[default]
    Alone,
    /// This one, for the others too.
    ForAll,
    Another,
}

/// What the servers of one world tell each other.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Told {
    set: BTreeMap<String, Setting>,
    answered: Answers,
}

#[derive(Default)]
struct State {
    /// The layers the level has.
    known: BTreeSet<String>,
    off_at_start: BTreeSet<String>,
    /// What play set, whether or not it was so before.
    set: BTreeMap<String, Setting>,
    /// How often each layer was to be forgotten since the level began. What a
    /// save says of that was done before.
    forgets: BTreeMap<String, u32>,
    /// The layers the level's streaming has followed since they were set.
    settled: BTreeSet<String>,
    decides: Decides,
    /// Asked for here and not decided yet, by layer.
    asks: BTreeMap<String, LayerAsk>,
    /// At most [`ANSWERS`].
    answered: Answers,
    /// Done on all servers, as the one that decides says.
    done_by_all: Done,
    /// What each server that is there has done, by its number.
    others: BTreeMap<u16, Done>,
    /// How often something changed that others are told.
    changes: u64,
    /// What was [`told`] last, and after how many changes.
    told: Option<(u64, Option<Vec<u8>>)>,
}

impl State {
    /// For the next level. It has the same servers.
    fn anew(&mut self) -> Self {
        Self {
            changes: self.changes + 1,
            others: std::mem::take(&mut self.others),
            ..Self::default()
        }
    }

    fn make(&mut self, layer: &str, setting: Setting) {
        let is_forgotten = setting.unloads > self.unloads(layer);
        if is_forgotten {
            *self.forgets.entry(layer.to_owned()).or_default() += 1;
        }
        if is_forgotten || self.of(layer) != setting.state {
            self.settled.remove(layer);
        }
        self.set.insert(layer.to_owned(), setting);
        self.changes += 1;
    }

    fn of(&self, layer: &str) -> LayerState {
        let at_start = || LayerState::from(!self.off_at_start.contains(layer));
        self.set.get(layer).map_or_else(at_start, |set| set.state)
    }

    fn unloads(&self, layer: &str) -> u32 {
        self.set.get(layer).map_or(0, |set| set.unloads)
    }

    /// The number after `last`. For several servers it is also above what one
    /// before this gave and its store never had, which others may have heard: so
    /// it goes with the clock, in seconds.
    fn after(&self, last: u64) -> u64 {
        let next = last.saturating_add(1);
        if self.decides != Decides::ForAll {
            return next;
        }
        let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
        next.max(since.map_or(0, |since| since.as_secs()))
    }

    fn unloads_after(&self, last: u32) -> u32 {
        u32::try_from(self.after(last.into())).unwrap_or(u32::MAX)
    }

    fn newest(&self) -> u64 {
        let set = self.set.values().map(|set| set.count).max();
        let answered = self.answered.last().map(|(count, _)| *count);
        set.max(answered).unwrap_or(0)
    }

    /// Whether `layer` was set to `state`, and not only a store says so, which
    /// may be older than what another server has.
    fn is_decided(&self, layer: &str, state: LayerState) -> bool {
        let is_new = |set: &Setting| self.decides == Decides::Alone || set.count > STORED;
        let set = self.set.get(layer);
        set.is_some_and(|set| set.state == state && is_new(set))
    }

    /// Do what another server asks for, unless that was done.
    fn answer(&mut self, layer: &str, ask: LayerAsk) {
        if self.answered.iter().any(|(_, id)| *id == ask.id) {
            return;
        }
        let last = self.unloads(layer);
        let unloads = match ask.unload_after {
            Some(after) if last <= after => self.unloads_after(last),
            _ => last,
        };
        let count = if !self.known.contains(layer)
            || unloads == last && self.is_decided(layer, ask.state)
        {
            self.after(self.newest())
        } else {
            self.decide(layer, ask.state, unloads);
            self.newest()
        };
        self.remember([(count, ask.id)].into());
    }

    /// These were answered, so nobody waits for them any more.
    fn remember(&mut self, answers: Answers) {
        if answers.is_subset(&self.answered) {
            return;
        }
        self.answered.extend(answers);
        // Before old ones go: an answer may be older than all that stay.
        let answered = &self.answered;
        let waits = |ask: &LayerAsk| answered.iter().all(|(_, id)| *id != ask.id);
        self.asks.retain(|_, ask| waits(ask));
        while self.answered.len() > ANSWERS {
            self.answered.pop_first();
        }
        self.changes += 1;
    }

    fn decide(&mut self, layer: &str, state: LayerState, unloads: u32) {
        let count = self.after(self.newest());
        let setting = Setting {
            count,
            state,
            unloads,
        };
        self.make(layer, setting);
    }

    /// Ask the server that decides, instead of what was asked before. When that
    /// was to forget what play changed, it still is.
    fn ask(&mut self, layer: &str, state: LayerState, unloads: bool) {
        let before = self.asks.get(layer).copied();
        if before.is_none() && !unloads && self.is_decided(layer, state) {
            return;
        }
        let unload_after = if unloads {
            Some(self.unloads(layer))
        } else {
            before.and_then(|ask| ask.unload_after)
        };
        if before.is_some_and(|it| (it.state, it.unload_after) == (state, unload_after)) {
            return;
        }
        let ask = LayerAsk {
            id: uuid::Uuid::new_v4().as_u64_pair().0,
            state,
            unload_after,
        };
        self.asks.insert(layer.to_owned(), ask);
        self.changes += 1;
    }

    /// What [`Done`] says of a layer that is as it is now.
    fn version(&self, layer: &str) -> (u64, u32) {
        let set = self.set.get(layer);
        set.map_or((0, 0), |set| (set.count, set.unloads))
    }

    fn is_ready(&self, layer: &str) -> bool {
        let is_done = |done: &Done| done.get(layer) == Some(&self.version(layer));
        self.settled.contains(layer)
            && match self.decides {
                Decides::Alone => true,
                Decides::ForAll => self.others.values().all(is_done),
                Decides::Another => !self.asks.contains_key(layer) && is_done(&self.done_by_all),
            }
    }

    fn done(&self, is_done: impl Fn(&str) -> bool) -> Done {
        let done = self.settled.iter().filter(|layer| is_done(layer));
        done.map(|layer| (layer.clone(), self.version(layer)))
            .collect()
    }
}

/// What the servers of one world tell each other of it: what play set and which
/// asks were answered. `None` when that is nothing.
pub fn told(world: &World) -> Option<Vec<u8>> {
    with_state(world, |state| {
        if let Some((at, told)) = &state.told {
            if *at == state.changes {
                return told.clone();
            }
        }
        let told = Told {
            set: state.set.clone(),
            answered: state.answered.clone(),
        };
        let some = !told.set.is_empty() || !told.answered.is_empty();
        let told = some.then(|| serde_json::to_vec(&told).ok()).flatten();
        state.told = Some((state.changes, told.clone()));
        told
    })
}

/// How often something changed that this server tells others.
pub fn changes(world: &World) -> u64 {
    with_state(world, |state| state.changes)
}

/// Take what another server [`told`]. Only one decides, so this is what that one
/// said, or what a server had in its store. What was set last holds, so all come
/// to the same, whoever was away; of what is as old, that a layer is on, and then
/// that it is ready.
///
/// Whatever holds, a layer that has a higher number of unloads there than here is
/// forgotten here too.
pub fn hear(world: &World, told: &[u8]) -> Result<(), String> {
    let told: Told = serde_json::from_slice(told).map_err(|error| error.to_string())?;
    with_state(world, |state| {
        for (layer, heard) in told.set {
            if !state.known.contains(&layer) {
                continue;
            }
            let here = state.set.get(&layer).copied();
            let is_last = |set: &Setting| (set.count, set.state) >= (heard.count, heard.state);
            let last = here.filter(is_last).unwrap_or(heard);
            let setting = Setting {
                unloads: heard.unloads.max(state.unloads(&layer)),
                ..last
            };
            if here != Some(setting) {
                state.make(&layer, setting);
            }
        }
        state.remember(told.answered);
    });
    Ok(())
}

/// For a server that does not decide: what it tells the one that does.
pub fn here(world: &World) -> Here {
    with_state(world, |state| Here {
        asks: state.asks.clone(),
        done: state.done(|_| true),
    })
}

/// For the server that decides: the server `from` is there. It counts as one of
/// all from now on, with nothing done yet, until it is [`lost`].
pub fn met(world: &World, from: u16) {
    with_state(world, |state| {
        state.others.entry(from).or_default();
        state.changes += 1;
    });
}

/// For the server that decides: the server `from` told what it has [`here`].
pub fn hear_asks(world: &World, from: u16, here: Here) {
    with_state(world, |state| {
        for (layer, ask) in here.asks {
            state.answer(&layer, ask);
        }
        state.others.insert(from, here.done);
        state.changes += 1;
    });
}

/// For the server that decides: the server `from` is not there any more, and
/// nobody waits for it.
pub fn lost(world: &World, from: u16) {
    with_state(world, |state| {
        state.others.remove(&from);
        state.changes += 1;
    });
}

/// For the server that decides: what is done on every server.
pub fn done_by_all(world: &World) -> Done {
    with_state(world, |state| state.done(|layer| state.is_ready(layer)))
}

/// For the others: the server that decides said that this is done on all.
pub fn hear_done_by_all(world: &World, done: Done) {
    with_state(world, |state| state.done_by_all = done);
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

/// The layer of an object by what the head of its file says besides, which is
/// from [`heads`](super::heads). `None` too when an older version wrote the file.
pub fn named_in_head(more: &serde_json::Map<String, Value>) -> Option<&str> {
    let layer = more.get("props")?.get(LAYER_PROP)?.as_str()?.trim();
    (!layer.is_empty()).then_some(layer)
}

/// The layers that objects of `world` name, in the order of their names. It
/// looks at every object: for a menu that opens, not a frame.
pub fn named_by_objects(world: &World) -> BTreeSet<String> {
    let mut layers = BTreeSet::new();
    for (_, it) in world.query::<&RenderProps>() {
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
        if state.decides == Decides::Another {
            state.ask(layer, to, false);
        } else if !state.is_decided(layer, to) {
            state.decide(layer, to, state.unloads(layer));
        }
        true
    })
}

/// Turn `layer` off and forget what play changed in it: when it is turned on
/// again, also in the same tick, its objects are as the level has them. `false`
/// when the level has no such layer.
///
/// That is so for every object of the layer that comes and goes with it, also
/// one that play moved or put under something else, as what a player carries.
/// Turning the layer off leaves what is under something else in the world. An
/// object under which play put something the level does not have there stays as it
/// is, and so does one that never streams: no layer takes it out.
pub fn unload(world: &World, layer: &str) -> bool {
    with_state(world, |state| {
        if !state.known.contains(layer) {
            return false;
        }
        if state.decides == Decides::Another {
            state.ask(layer, LayerState::Off, true);
        } else {
            let unloads = state.unloads_after(state.unloads(layer));
            state.decide(layer, LayerState::Off, unloads);
        }
        true
    })
}

/// What `layer` was last set to. What still [waits](is_waiting) does not count.
/// `None` for one the level does not have.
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
/// the log says which. When servers share the world, it has to be so on every
/// one that is there, which the one that decides has to say.
pub fn is_ready(world: &World, layer: &str) -> bool {
    with_state(world, |state| state.is_ready(layer))
}

/// Whether something was asked of `layer` here that the server that decides has
/// not answered. Until then the layer is as it was.
pub fn is_waiting(world: &World, layer: &str) -> bool {
    with_state(world, |state| state.asks.contains_key(layer))
}

/// Whether any layer [waits](is_waiting).
pub fn is_any_waiting(world: &World) -> bool {
    with_state(world, |state| !state.asks.is_empty())
}

/// What a kept world is to have besides what play [set](set_by_play).
pub fn shared(world: &World) -> LayersShared {
    with_state(world, |state| LayersShared {
        waiting: state.asks.clone(),
        answered: state.answered.clone(),
    })
}

/// The layers of the level, in the order of their names.
pub fn all(world: &World) -> Vec<String> {
    with_state(world, |state| state.known.iter().cloned().collect())
}

/// What play set, for a save.
pub fn set_by_play(world: &World) -> BTreeMap<String, LayerSetting> {
    with_state(world, |state| {
        let set = state.set.iter();
        let of = |set: &Setting| LayerSetting {
            state: set.state,
            unloads: set.unloads,
        };
        set.map(|(layer, set)| (layer.clone(), of(set))).collect()
    })
}

/// For the game, when a level begins: the layers it has, with what a save says
/// of them.
pub fn begin(
    world: &World,
    layers: &[String],
    world_settings: &Value,
    saved: BTreeMap<String, LayerSetting>,
) {
    let off = world_settings.get(OFF_AT_START_KEY).and_then(Value::as_str);
    let off = names_in(off.unwrap_or_default());
    with_state(world, |state| {
        *state = State {
            known: layers.iter().cloned().collect(),
            off_at_start: off.map(str::to_owned).collect(),
            set: saved
                .into_iter()
                .map(|(layer, saved)| {
                    let LayerSetting { state, unloads } = saved;
                    let count = 0;
                    let setting = Setting {
                        count,
                        state,
                        unloads,
                    };
                    (layer, setting)
                })
                .collect(),
            ..state.anew()
        };
        // One the level has no more is nothing a later save should speak of.
        let State { known, set, .. } = state;
        set.retain(|layer, _| known.contains(layer));
    });
}

/// For the game, right after [`begin`], when servers share the world: whether this
/// one decides about the layers, and what its store has ([`shared`]).
pub fn begin_shared(world: &World, decides: bool, kept: LayersShared) {
    with_state(world, |state| {
        state.changes += 1;
        if decides {
            state.decides = Decides::ForAll;
            state.set.values_mut().for_each(|set| set.count = STORED);
        } else {
            state.decides = Decides::Another;
            state.asks = kept.waiting;
            let State { known, asks, .. } = state;
            asks.retain(|layer, _| known.contains(layer));
        }
        state.remember(kept.answered);
    });
}

/// For the game, when a level ends.
pub fn clear(world: &World) {
    with_state(world, |state| *state = state.anew());
}

/// What was last asked of each of `layers`.
pub(super) fn asked(world: &World, layers: &[String]) -> Vec<Asked> {
    with_state(world, |state| {
        // Without `begin` (a tool that streams a level), all of them are on.
        let of = |layer: &String| Asked {
            state: state.of(layer),
            forgets: state.forgets.get(layer).copied().unwrap_or(0),
        };
        layers.iter().map(of).collect()
    })
}

/// For the game: what was asked of every layer is done. The level's streaming
/// says so itself; a level that has none has nothing to take in or out.
pub fn settled(world: &World) {
    with_state(world, |state| {
        if state.settled.len() != state.known.len() {
            state.settled = state.known.clone();
            state.changes += 1;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A save from before there was a third state is read as it was meant.
    #[test]
    fn a_save_spells_on_and_off_as_it_always_did() {
        let json = r#"{"a":true,"b":false,"c":"ready"}"#;
        let layers: BTreeMap<String, LayerState> = serde_json::from_str(json).unwrap();
        let states: Vec<LayerState> = layers.values().copied().collect();
        assert_eq!(states, [LayerState::On, LayerState::Off, LayerState::Ready]);
        assert_eq!(serde_json::to_string(&layers).unwrap(), json);
        assert!(serde_json::from_str::<LayerState>("\"loud\"").is_err());

        // One that was unloaded says so, and the others are spelled as before.
        let json = r#"{"a":true,"b":{"state":"ready","unloads":2}}"#;
        let layers: BTreeMap<String, LayerSetting> = serde_json::from_str(json).unwrap();
        let of = |state, unloads| LayerSetting { state, unloads };
        assert_eq!(layers["a"], of(LayerState::On, 0));
        assert_eq!(layers["b"], of(LayerState::Ready, 2));
        assert_eq!(serde_json::to_string(&layers).unwrap(), json);
    }

    /// Whoever hears late that a layer was unloaded, and is on again, forgets it
    /// once; what a save says of it was done before.
    #[test]
    fn a_layer_is_forgotten_once_for_each_time_it_was_unloaded() {
        let world = World::new();
        let names = ["east".to_owned()];
        let of = |state, unloads| LayerSetting { state, unloads };
        let saved = BTreeMap::from([("east".to_owned(), of(LayerState::Off, 3))]);
        begin(&world, &names, &Value::Null, saved);
        let now = || {
            let asked = asked(&world, &names)[0];
            (asked.state, asked.forgets)
        };
        assert_eq!(now(), (LayerState::Off, 0));
        let hears = |count: u64, on: bool, unloads: u32| {
            let east = json!({ "count": count, "state": on, "unloads": unloads });
            let told = json!({ "set": { "east": east } });
            hear(&world, told.to_string().as_bytes()).unwrap();
        };
        // What a save says of the count is not compared with it.
        hears(1, true, 3);
        assert_eq!(now(), (LayerState::On, 0));
        hears(2, true, 4);
        assert_eq!(now(), (LayerState::On, 1));
        // A newer setting of one that unloaded it less often.
        hears(3, false, 2);
        assert_eq!(now(), (LayerState::Off, 1));
        // An older one of one that did more often: it stays as it is set.
        hears(1, true, 5);
        assert_eq!(now(), (LayerState::Off, 2));
        hears(1, true, 5);
        assert_eq!(now(), (LayerState::Off, 2));
        assert!(unload(&world, "east") && set_on(&world, "east", true));
        assert_eq!(now(), (LayerState::On, 3));
        assert_eq!(set_by_play(&world)["east"], of(LayerState::On, 6));
        assert!(!unload(&world, "west"), "there is none");
    }

    /// Whoever is heard first, all servers come to the same.
    #[test]
    fn of_what_is_set_at_once_on_wins_and_then_ready() {
        let says = |state: &str| format!(r#"{{"set":{{"quest":{{"count":1,"state":{state}}}}}}}"#);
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
