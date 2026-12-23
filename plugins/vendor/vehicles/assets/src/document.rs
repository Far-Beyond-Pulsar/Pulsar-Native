//! What the three files share: how they are read and written, references,
//! words this build may not know, and what repair and validation say.

use std::fmt::Write as _;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Number, Value};

/// The version of all three formats this build writes. A newer file is
/// refused, never overwritten.
pub const VERSION: u32 = 1;

/// Fields this build does not know, written back as they were.
pub type Extra = Map<String, Value>;

#[derive(Debug, thiserror::Error)]
pub enum LoadError {
    #[error("not a {0}: {1}")]
    Json(&'static str, serde_json::Error),
    #[error(
        "this {0} was saved by a newer version of the engine (file version {1}, this one knows {VERSION}); update the engine to open it"
    )]
    Newer(&'static str, u64),
}

/// One of the three files.
pub trait Document: Serialize + DeserializeOwned {
    /// What it is called in messages.
    const WHAT: &'static str;

    fn load(text: &str) -> Result<Self, LoadError> {
        #[derive(Deserialize)]
        struct Header {
            version: u64,
        }
        // Read first and alone: a newer file may not parse as this version.
        let json = |error| LoadError::Json(Self::WHAT, error);
        let header: Header = serde_json::from_str(text).map_err(json)?;
        if header.version > u64::from(VERSION) {
            return Err(LoadError::Newer(Self::WHAT, header.version));
        }
        serde_json::from_str(text).map_err(json)
    }

    /// Keys in one order and short lists on one line, so a save changes only
    /// what an author changed.
    fn save(&self) -> String {
        let value = serde_json::to_value(self).expect("a vehicle file is plain data");
        let mut text = String::new();
        write_value(&mut text, &whole(value), 0);
        text.push('\n');
        text
    }
}

/// Numbers without a fraction written without one.
fn whole(value: Value) -> Value {
    match value {
        Value::Number(number) => match number.as_f64() {
            Some(v) if number.is_f64() && v.fract() == 0.0 && v.abs() < 1.0e15 => {
                Value::Number(Number::from(v as i64))
            }
            _ => Value::Number(number),
        },
        Value::Array(items) => Value::Array(items.into_iter().map(whole).collect()),
        Value::Object(map) => Value::Object(map.into_iter().map(|(k, v)| (k, whole(v))).collect()),
        other => other,
    }
}

fn write_value(out: &mut String, value: &Value, depth: usize) {
    const LINE: usize = 90;
    let inline = inline(value);
    if inline.len() + depth * 2 <= LINE {
        out.push_str(&inline);
        return;
    }
    let pad = |out: &mut String, depth: usize| {
        out.push('\n');
        out.extend(std::iter::repeat_n("  ", depth));
    };
    let (open, close, items): (char, char, Vec<(Option<&String>, &Value)>) = match value {
        Value::Array(items) => ('[', ']', items.iter().map(|v| (None, v)).collect()),
        Value::Object(map) => ('{', '}', map.iter().map(|(k, v)| (Some(k), v)).collect()),
        _ => return out.push_str(&inline),
    };
    out.push(open);
    for (index, (key, item)) in items.into_iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        pad(out, depth + 1);
        if let Some(key) = key {
            let _ = write!(out, "{}: ", Value::String(key.clone()));
        }
        write_value(out, item, depth + 1);
    }
    pad(out, depth);
    out.push(close);
}

fn inline(value: &Value) -> String {
    match value {
        Value::Array(items) => {
            let items: Vec<_> = items.iter().map(inline).collect();
            format!("[{}]", items.join(", "))
        }
        Value::Object(map) if !map.is_empty() => {
            let entry =
                |(k, v): (&String, &Value)| format!("{}: {}", Value::String(k.clone()), inline(v));
            let entries: Vec<_> = map.iter().map(entry).collect();
            format!("{{ {} }}", entries.join(", "))
        }
        other => other.to_string(),
    }
}

/// Another asset, by the id it carries. `hint` is where its file was, for a
/// person reading this one and for a project that has not been scanned.
///
/// A bare string (the engine's asset reference form: the id alone, or a path)
/// is read too, and written back as it was.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reference {
    pub id: String,
    pub hint: String,
    pub extra: Extra,
    bare: bool,
}

#[derive(Serialize, Deserialize)]
struct Named {
    #[serde(default)]
    id: String,
    #[serde(default)]
    hint: String,
    #[serde(flatten)]
    extra: Extra,
}

impl Reference {
    pub fn new(id: impl Into<String>, hint: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            hint: hint.into(),
            ..Self::default()
        }
    }

    /// Names nothing: an empty slot.
    pub fn is_empty(&self) -> bool {
        self.id.is_empty() && self.hint.is_empty()
    }

    /// The ways it names its asset, as a cook asks for them.
    pub fn names(&self) -> Vec<String> {
        let names = [&self.id, &self.hint];
        names
            .into_iter()
            .filter(|s| !s.is_empty())
            .cloned()
            .collect()
    }
}

impl Serialize for Reference {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.bare && self.extra.is_empty() && (self.id.is_empty() || self.hint.is_empty()) {
            let only = if self.id.is_empty() {
                &self.hint
            } else {
                &self.id
            };
            return serializer.serialize_str(only);
        }
        Named {
            id: self.id.clone(),
            hint: self.hint.clone(),
            extra: self.extra.clone(),
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Reference {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = Value::deserialize(deserializer)?;
        if let Value::String(text) = value {
            let is_path = text.contains(['/', '\\', '.']);
            let (id, hint) = if is_path {
                (String::new(), text)
            } else {
                (text, String::new())
            };
            return Ok(Self {
                id,
                hint,
                extra: Extra::new(),
                bare: true,
            });
        }
        let named = Named::deserialize(value).map_err(serde::de::Error::custom)?;
        Ok(Self {
            id: named.id,
            hint: named.hint,
            extra: named.extra,
            bare: false,
        })
    }
}

/// A word of a file with a known set of values. Another one is kept as it was
/// written; what is made of it, validation says.
macro_rules! words {
    ($(#[$doc:meta])* $name:ident { $($variant:ident = $word:literal),+ $(,)? }) => {
        $(#[$doc])*
        #[derive(Clone, Debug, Default, PartialEq, Eq)]
        pub enum $name {
            #[default]
            $($variant,)+
            Other(String),
        }

        impl $name {
            pub const WORDS: &'static [&'static str] = &[$($word),+];

            pub fn word(&self) -> &str {
                match self {
                    $(Self::$variant => $word,)+
                    Self::Other(other) => other,
                }
            }
        }

        impl serde::Serialize for $name {
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.word())
            }
        }

        impl<'de> serde::Deserialize<'de> for $name {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let word = String::deserialize(d)?;
                Ok(match word.as_str() {
                    $($word => Self::$variant,)+
                    _ => Self::Other(word),
                })
            }
        }
    };
}
pub(crate) use words;

/// A value repair changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repair {
    /// Where in the file: `axles[0].wheels[1].mount`.
    pub at: String,
    pub was: String,
    pub now: String,
    /// What a value there must be.
    pub needs: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// It will not work as written.
    Error,
    /// It works, and not as anyone would want.
    Warning,
}

/// Something wrong: what, where, and what to do about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    pub severity: Severity,
    pub at: String,
    pub what: String,
    pub fix: String,
}

impl Finding {
    pub(crate) fn error(
        at: impl Into<String>,
        what: impl Into<String>,
        fix: impl Into<String>,
    ) -> Self {
        Self {
            severity: Severity::Error,
            at: at.into(),
            what: what.into(),
            fix: fix.into(),
        }
    }

    pub(crate) fn warning(
        at: impl Into<String>,
        what: impl Into<String>,
        fix: impl Into<String>,
    ) -> Self {
        Self {
            severity: Severity::Warning,
            ..Self::error(at, what, fix)
        }
    }

    pub(crate) fn unknown_word(
        at: impl Into<String>,
        word: &str,
        known: &[&str],
        as_: &str,
    ) -> Self {
        let known = known.join(", ");
        Self::warning(
            at,
            format!("\"{word}\" is not known to this engine; it counts as {as_}"),
            format!("choose one of: {known}"),
        )
    }
}

/// What repair would change is wrong as it stands.
pub(crate) fn broken(repairs: Vec<Repair>) -> impl Iterator<Item = Finding> {
    repairs.into_iter().map(|r| {
        let fix = format!("set it to {} (repair uses {})", r.needs, r.now);
        Finding::error(r.at, format!("{} cannot be used", r.was), fix)
    })
}

/// Collects what repair changes.
#[derive(Default)]
pub(crate) struct Fixes(pub Vec<Repair>);

impl Fixes {
    pub fn note(
        &mut self,
        at: impl Into<String>,
        was: impl ToString,
        now: impl ToString,
        needs: &'static str,
    ) {
        self.0.push(Repair {
            at: at.into(),
            was: was.to_string(),
            now: now.to_string(),
            needs,
        });
    }

    /// `value` must be a number above 0.
    pub fn positive(&mut self, at: impl Into<String>, value: &mut f64, instead: f64) {
        let fine = (*value as f32).is_finite() && (*value as f32) > 0.0;
        if !fine {
            self.note(at, *value, instead, "a number above 0");
            *value = instead;
        }
    }

    /// `value` must be a number from `low` to `high`.
    pub fn within(
        &mut self,
        at: impl Into<String>,
        value: &mut f64,
        low: f64,
        high: f64,
        needs: &'static str,
    ) {
        let finite = (*value as f32).is_finite();
        if finite && *value >= low && *value <= high {
            return;
        }
        let now = if finite {
            value.clamp(low, high)
        } else {
            low.max(0.0).min(high)
        };
        self.note(at, *value, now, needs);
        *value = now;
    }

    pub fn number(&mut self, at: impl Into<String>, value: &mut f64) {
        self.within(at, value, -1.0e9, 1.0e9, "a number");
    }

    pub fn not_negative(&mut self, at: impl Into<String>, value: &mut f64) {
        self.within(at, value, 0.0, 1.0e12, "0 or more");
    }

    pub fn share(&mut self, at: impl Into<String>, value: &mut f64) {
        self.within(at, value, 0.0, 1.0, "from 0 to 1");
    }

    /// `[at, value]` points in rising order of `at`.
    pub fn curve(
        &mut self,
        at: &str,
        points: &mut Vec<[f64; 2]>,
        low: f64,
        high: f64,
        needs: &'static str,
    ) {
        for (i, point) in points.iter_mut().enumerate() {
            self.number(format!("{at}[{i}][0]"), &mut point[0]);
            self.within(format!("{at}[{i}][1]"), &mut point[1], low, high, needs);
        }
        if points.windows(2).all(|p| (p[0][0] as f32) < p[1][0] as f32) {
            return;
        }
        let was = format!("{points:?}");
        points.sort_by(|a, b| a[0].total_cmp(&b[0]));
        // Of two points at one place the first stays.
        points.dedup_by(|next, kept| next[0] as f32 == kept[0] as f32);
        let now = format!("{points:?}");
        self.note(at, was, now, "points in rising order, one at each place");
    }
}
