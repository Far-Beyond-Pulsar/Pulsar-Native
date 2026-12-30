use serde::{Deserialize, Serialize};

/// A keyed value. Numbers blend; the rest hold until the next key.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Value {
    Number(f64),
    /// Two to four numbers: a vector or a colour.
    Vector(Vec<f64>),
    Bool(bool),
    /// An enum variant, an asset path or other text.
    Text(String),
}

impl Value {
    /// The value in the shape a component property saves as.
    pub fn to_json(&self) -> serde_json::Value {
        match self {
            Self::Number(n) => serde_json::json!(n),
            Self::Vector(v) => serde_json::json!(v),
            Self::Bool(b) => serde_json::json!(b),
            Self::Text(s) => serde_json::json!(s),
        }
    }

    pub fn from_json(json: &serde_json::Value) -> Option<Self> {
        match json {
            serde_json::Value::Number(n) => n.as_f64().map(Self::Number),
            serde_json::Value::Bool(b) => Some(Self::Bool(*b)),
            serde_json::Value::String(s) => Some(Self::Text(s.clone())),
            serde_json::Value::Array(items) if (2..=4).contains(&items.len()) => items
                .iter()
                .map(serde_json::Value::as_f64)
                .collect::<Option<Vec<_>>>()
                .map(Self::Vector),
            _ => None,
        }
    }

    /// The numbers a curve draws; empty for values that cannot blend.
    pub fn channels(&self) -> &[f64] {
        match self {
            Self::Number(n) => std::slice::from_ref(n),
            Self::Vector(v) => v,
            _ => &[],
        }
    }

    /// This value with `delta` added to one channel; unchanged when it has
    /// no such channel.
    pub fn offset(&self, channel: usize, delta: f64) -> Self {
        self.with_channels(
            self.channels().iter().enumerate().map(
                |(i, v)| {
                    if i == channel { v + delta } else { *v }
                },
            ),
        )
    }

    /// This value with other numbers; one that holds none stays as it is.
    pub fn with_channels(&self, channels: impl Iterator<Item = f64>) -> Self {
        match self {
            Self::Number(_) => Self::Number(channels.into_iter().next().unwrap_or_default()),
            Self::Vector(_) => Self::Vector(channels.collect()),
            other => other.clone(),
        }
    }
}
