//! The script debugger between the editor and a running game.
//!
//! It goes over the [game line](crate::services::game_line) as the question
//! [`QUESTION`], so a game playing in the editor and one in a process of its
//! own are debugged the same way. The editor keeps the breakpoints here
//! ([`set_class`]) and asks each game with a [`Request`]; the game answers
//! with a [`Reply`]. A starting game is told the breakpoints first
//! ([`greeting`]).

use std::collections::{BTreeMap, BTreeSet};

use engine_state::{EngineContext, ResourceHandle};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The question a game answers about its scripts.
pub const QUESTION: &str = "script.debug";

/// Where to stop in one class.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassNodes {
    /// The class name, without `.class`.
    pub class: String,
    /// Graph node ids with a breakpoint.
    pub nodes: Vec<String>,
    /// The object being debugged; `None` for every object of the class.
    pub object: Option<String>,
    /// Report which of its nodes run ([`Reply::ran`]).
    #[serde(default)]
    pub watch: bool,
}

/// How a stopped call goes on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Step {
    Continue,
    Into,
    Over,
    Out,
}

/// Go on from the stop with this [`Stop::serial`]; ignored for another.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Command {
    pub serial: u64,
    pub step: Step,
}

/// What the editor tells and asks a game.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// Every breakpoint, replacing what the game had.
    pub classes: Vec<ClassNodes>,
    pub command: Option<Command>,
}

/// A running script object.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Object {
    pub id: String,
    /// Its class name, without `.class`.
    pub class: String,
}

/// One function of a stopped call.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Frame {
    pub function: String,
    pub node: Option<String>,
}

/// The value of one node output where the call stopped. A node that has not
/// run yet in this call shows its type's default.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pin {
    pub node: String,
    pub pin: String,
    pub value: String,
}

/// The call the game is stopped in.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stop {
    /// New for every stop.
    pub serial: u64,
    pub object: Object,
    /// Outermost first.
    pub frames: Vec<Frame>,
    /// Of the innermost frame.
    pub pins: Vec<Pin>,
    pub variables: Vec<(String, String)>,
}

/// What a game answers.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reply {
    /// The objects of the classes the request names.
    pub objects: Vec<Object>,
    pub stop: Option<Stop>,
    /// Nodes of watched classes that ran since the last reply.
    #[serde(default)]
    pub ran: Vec<Ran>,
}

/// The nodes of one class that ran.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ran {
    /// The class name, without `.class`.
    pub class: String,
    /// Graph node ids.
    pub nodes: Vec<String>,
}

/// The editor's breakpoints, also seen from a plugin library.
#[derive(Default)]
struct Wanted(BTreeMap<String, ClassNodes>);

/// Nodes a game said ran, by class, until the class's editor takes them: a
/// reply to one editor also carries the other editors' classes.
#[derive(Default)]
struct Heard(BTreeMap<String, BTreeSet<String>>);

fn heard() -> ResourceHandle<Heard> {
    EngineContext::shared()
}

/// Keep what a reply said ran, for the classes that are still wanted.
pub fn record_ran(ran: Vec<Ran>) {
    if ran.is_empty() {
        return;
    }
    let wanted = wanted();
    heard().update(|heard| {
        for ran in ran {
            if wanted.read().0.contains_key(&ran.class) {
                heard.0.entry(ran.class).or_default().extend(ran.nodes);
            }
        }
    });
}

/// The nodes of `class` that ran since this was last asked.
pub fn take_ran(class: &str) -> BTreeSet<String> {
    let mut taken = BTreeSet::new();
    heard().update(|heard| taken = heard.0.remove(class).unwrap_or_default());
    taken
}

fn wanted() -> ResourceHandle<Wanted> {
    EngineContext::shared()
}

/// Replace what is wanted of one class.
pub fn set_class(class: ClassNodes) {
    wanted().update(|wanted| {
        wanted.0.insert(class.class.clone(), class);
    });
}

/// Forget a class, when its editor closes.
pub fn forget_class(class: &str) {
    wanted().update(|wanted| {
        wanted.0.remove(class);
    });
    take_ran(class);
}

/// Every class's breakpoints.
pub fn classes() -> Vec<ClassNodes> {
    wanted().read().0.values().cloned().collect()
}

/// What the line says first to a game that connects.
pub(crate) fn greeting() -> Value {
    let request = Request {
        classes: classes(),
        command: None,
    };
    serde_json::to_value(request).unwrap_or(Value::Null)
}
