//! What the editor asks a running game (`level_editor_play_inspect`,
//! `level_editor_play_call`). `pulsar_game` answers it; it is here so that the
//! level editor can ask without depending on the game runtime.

use serde::{Deserialize, Serialize};
use serde_json::Value as Json;

/// Objects of one listing, and the most a caller may ask for.
pub const DEFAULT_LISTED: usize = 100;
pub const MAX_LISTED: usize = 200;
/// The most objects read in detail in one answer.
pub const MAX_DETAILED: usize = 16;
/// What the editor asks of the running game.
#[derive(Serialize, Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Request {
    Inspect(Inspect),
    Call(Call),
}

#[derive(Serialize, Deserialize, Debug, Clone, Default)]
#[serde(default)]
pub struct Inspect {
    /// Ids or names of the objects whose variables and fields are wanted.
    pub objects: Vec<String>,
    /// List only objects whose name contains this, case ignored.
    pub name_contains: Option<String>,
    /// List only objects of this class.
    pub class: Option<String>,
    pub offset: usize,
    /// 0 for [`DEFAULT_LISTED`].
    pub limit: usize,
    pub condition: Option<Condition>,
    /// Answer with the condition alone while it does not hold.
    pub only_when_met: bool,
}

/// A variable or a component field of one object, against a value.
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(deny_unknown_fields)]
pub struct Condition {
    /// The object's id or name.
    pub object: String,
    #[serde(default)]
    pub variable: Option<String>,
    #[serde(default)]
    pub component: Option<String>,
    /// A dotted path into the component's fields.
    #[serde(default)]
    pub field: Option<String>,
    pub op: Op,
    pub value: Json,
    /// The id the object had at the last look, so a wait need not search
    /// every object again each frame.
    #[serde(default)]
    pub pinned: Option<String>,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Equals,
    NotEquals,
    Greater,
    GreaterOrEqual,
    Less,
    LessOrEqual,
}

impl Condition {
    /// What is wrong with it whatever the game holds.
    pub fn check(&self) -> Result<(), String> {
        match (&self.variable, &self.component, &self.field) {
            (Some(_), None, None) | (None, Some(_), Some(_)) => {}
            _ => {
                return Err(
                    "a condition names either `variable`, or `component` and `field`".into(),
                )
            }
        }
        if !matches!(self.op, Op::Equals | Op::NotEquals) && !self.value.is_number() {
            return Err("`greater` and `less` compare numbers: `value` must be a number".into());
        }
        Ok(())
    }
}

/// Without `method`: list what can be called. With it: call it.
#[derive(Serialize, Deserialize, Debug, Clone, Default)]
#[serde(deny_unknown_fields)]
pub struct Call {
    /// The object's id or name.
    pub object: String,
    /// A component class of the object.
    #[serde(default)]
    pub component: Option<String>,
    /// Which of the object's components of that class, from 0.
    #[serde(default)]
    pub index: Option<u32>,
    #[serde(default)]
    pub method: Option<String>,
    /// In the order of the method's parameters.
    #[serde(default)]
    pub args: Vec<Json>,
}

impl Call {
    /// What is wrong with it whatever the game holds.
    pub fn check(&self) -> Result<(), String> {
        if self.method.is_some() && self.component.is_none() {
            return Err("`method` needs the `component` it belongs to".into());
        }
        if self.index.is_some() && self.component.is_none() {
            return Err("`index` counts the components of the class `component` names".into());
        }
        if self.method.is_none() && !self.args.is_empty() {
            return Err("`args` are for a `method`, which is not given".into());
        }
        Ok(())
    }
}
