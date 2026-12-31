//! A saved game as data. JSON inside the file ([`super::store`]); every field
//! that says nothing is left out, and unknown fields are ignored, so a newer
//! game reads an older save.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use engine_backend::scene::frames::KeptFrames;
use engine_backend::scene::level_streaming::layers::{LayerSetting, LayersShared};
use engine_backend::scene::TransformValue;
use pulsar_script_runtime::SavedState;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::logs::SavedLog;

/// What a saved game holds of the level that was played.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SaveData {
    /// The level, content-relative.
    pub level: String,
    /// Where the level was seen from, the viewer first: the parts of a
    /// streaming level the game goes on in.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub viewed_from: Vec<[f64; 3]>,
    /// StableIds of the level's objects that are gone.
    pub destroyed: BTreeSet<String>,
    /// What differs, by StableId: objects of the level, objects a class
    /// generated, and objects spawned in play.
    pub objects: BTreeMap<String, ObjectState>,
    /// Script variables, by script instance id.
    pub scripts: BTreeMap<String, SavedState>,
    /// The sublevels it speaks of: the level each display showed, by the id of
    /// the display's object.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub sublevels: BTreeMap<String, String>,
    /// The other levels of the game that the player left, each as it was then.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub left: Vec<SaveData>,
    /// The players on other machines, here or not, by who they are
    /// (`pulsar_net::player`): the objects of each, all of them spawned, and
    /// their scripts.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub players: BTreeMap<String, SaveData>,
    /// How many objects play spawned: an id is not given twice, also when its
    /// object is a player's who is away.
    #[serde(skip_serializing_if = "is_none")]
    pub spawn_serial: u64,
    /// The layers of the level that play set.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub layers: BTreeMap<String, LayerSetting>,
    /// Of a server that shares its world: what it asked the first one for and
    /// waits, and what that one answered.
    #[serde(skip_serializing_if = "LayersShared::is_empty")]
    pub layers_shared: LayersShared,
    /// The game time, and the way of the frames that go by themselves; of a
    /// level without frames, none.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frames: Option<KeptFrames>,
    /// How the level's rules stood.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rules: Option<RulesState>,
    /// What could not be saved, and why, for people to read.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub not_saved: Vec<String>,
}

/// What a level's rules hold that no object does: the checkpoint and the
/// match.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RulesState {
    /// Where the player's character spawns (`game::set_spawn_point`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub checkpoint: Option<[f64; 3]>,
    /// The same for the player at this machine alone
    /// (`game::set_player_spawn_point`). Other players' are not saved: their
    /// numbers are a session's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub own_checkpoint: Option<[f64; 3]>,
    /// How long the match had run, seconds; `None` without a game mode.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub match_seconds: Option<f64>,
    /// The match's result, once one was decided.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub won: Option<bool>,
    /// The match's phase (`game::set_match_phase`); `None` without a game mode.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    /// How long that phase had lasted, seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase_seconds: Option<f64>,
}

/// The object whose script `script` is
/// ([`instance_id_for`](crate::scripting::instance_id_for)).
pub(crate) fn object_of(script: &str) -> &str {
    script.split_once("::").map_or(script, |(object, _)| object)
}

impl SaveData {
    /// Every text in it: whatever object it speaks of, by id, is among them,
    /// wherever a component or a variable holds the id.
    pub fn strings(&self) -> HashSet<String> {
        fn read(value: Value, found: &mut HashSet<String>) {
            match value {
                Value::String(text) => {
                    found.insert(text);
                }
                Value::Array(items) => items.into_iter().for_each(|item| read(item, found)),
                Value::Object(fields) => {
                    for (key, field) in fields {
                        found.insert(key);
                        read(field, found);
                    }
                }
                Value::Null | Value::Bool(_) | Value::Number(_) => {}
            }
        }
        // A script is named by its object, which may be all a save says of it.
        let scripts = self.scripts.keys().map(|script| object_of(script));
        let mut found: HashSet<String> = scripts.map(str::to_owned).collect();
        match serde_json::to_value(self) {
            Ok(value) => read(value, &mut found),
            // It was read from JSON.
            Err(error) => tracing::error!("Saved game not searched for objects: {error}"),
        }
        found
    }
}

/// What differs on one object. `None` and empty: as the level has it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ObjectState {
    /// The object was made in play, from this.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub spawned: Option<Spawned>,
    /// It hangs under something else.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<ParentState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transform: Option<TransformState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visible: Option<bool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub components: Vec<ComponentState>,
}

impl ObjectState {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

/// What an object spawned in play is made from.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Spawned {
    pub name: String,
    pub kind: SpawnedKind,
    /// Its `ClassInstance`, when it is one of a class: the class builds the
    /// rest again.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class: Option<Value>,
    /// The object of the level it is a copy of
    /// ([`CopyOf`](pulsar_class::replication::CopyOf)).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub copy_of: Option<String>,
    /// A player's controller or character spawned it as it began: it goes with
    /// the player.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub players: bool,
    /// The session role it plays (`pulsar.player_character`, ...).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    pub props: HashMap<String, Value>,
}

/// The structural kind of a spawned object.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SpawnedKind {
    #[default]
    Empty,
    Folder,
    Camera,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ParentState {
    /// A top-level object.
    None,
    /// Under the object with this StableId.
    Object(String),
}

/// A parent-relative transform.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TransformState {
    pub position: [f64; 3],
    pub rotation: [f32; 3],
    pub scale: [f32; 3],
}

impl TransformState {
    /// `None` for a transform with a value JSON has no number for: one such
    /// object must not make the whole save unreadable.
    pub fn of(value: &TransformValue) -> Option<Self> {
        let finite = value.position.iter().all(|v| v.is_finite())
            && value
                .rotation
                .iter()
                .chain(&value.scale)
                .all(|v| v.is_finite());
        finite.then_some(Self {
            position: value.position,
            rotation: value.rotation,
            scale: value.scale,
        })
    }

    pub fn value(&self) -> TransformValue {
        TransformValue {
            position: self.position,
            rotation: self.rotation,
            scale: self.scale,
        }
    }
}

/// Which component of an object: its class slot, else its instance id, else
/// how many of its class come before it (a level whose records have no ids).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ComponentKey {
    pub class: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slot: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    #[serde(skip_serializing_if = "is_zero")]
    pub nth: usize,
}

fn is_none(n: &u64) -> bool {
    *n == 0
}

fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// What differs on one component.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ComponentState {
    #[serde(flatten)]
    pub key: ComponentKey,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub change: Option<ComponentChange>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    /// The fields that differ, each a whole value: `field`, or
    /// `group.field` for a property inside a group.
    #[serde(skip_serializing_if = "Map::is_empty")]
    pub fields: Map<String, Value>,
    /// Fields the level sets and the component no longer has a value for
    /// (an option set back to none).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cleared: Vec<String>,
    /// The entries of its log, which its fields do not have. `None`: they do,
    /// or the log is as the level has it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub log: Option<SavedLog>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ComponentChange {
    /// Added in play: all of its data.
    Added(Value),
    /// The level's, taken off in play.
    Removed,
}
