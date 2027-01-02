//! The file of a world whose borders change (`--zones`): where its director
//! is, and what that goes by.
//!
//! ```json
//! { "director": "10.0.0.1:7100",
//!   "border": 50,
//!   "rules": { "split_above": 0.7, "merge_below": 0.45, "spares": 2 } }
//! ```

use serde::{Deserialize, Serialize};

use super::map::usual_border;
use super::MapError;

/// When borders change. In the world's file as `"rules"`.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub(crate) struct Rules {
    /// A zone whose server needs more than this share of its time is split.
    pub split_above: f32,
    /// A zone gives its ground to those beside it when it and any of them need
    /// less than this together.
    pub merge_below: f32,
    /// How long a zone has to need that much before it is split, in seconds.
    pub split_after_s: f64,
    /// How long zones have to need that little before they become one, in
    /// seconds.
    pub merge_after_s: f64,
    /// So many servers are left waiting, for zones whose server ends.
    pub spares: usize,
    /// Most zones at once.
    pub most_zones: usize,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            split_above: 0.7,
            merge_below: 0.45,
            split_after_s: 5.0,
            merge_after_s: 60.0,
            spares: 1,
            most_zones: super::MAX_ZONES,
        }
    }
}

/// See the module doc.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub(crate) struct WorldFile {
    /// Where the other servers find the director.
    pub director: String,
    /// How far servers see across an edge, in metres.
    #[serde(default = "usual_border")]
    #[cfg_attr(feature = "schema", schemars(range(min = 0)))]
    pub border: f64,
    /// When borders change.
    #[serde(default)]
    pub rules: Rules,
    #[serde(rename = "$schema", skip_serializing)]
    pub _schema: Option<String>,
}

impl WorldFile {
    /// `None`: `text` is of a world whose borders stay (`super::map`).
    pub fn read(text: &str) -> Result<Option<Self>, MapError> {
        let unreadable = |error: serde_json::Error| MapError::Unreadable(error.to_string());
        let any: serde_json::Value = serde_json::from_str(text).map_err(unreadable)?;
        if any.get("director").is_none() {
            return Ok(None);
        }
        let file: Self = serde_json::from_value(any).map_err(unreadable)?;
        let Rules {
            split_above,
            merge_below,
            ..
        } = file.rules;
        // A zone that was split would become one again at once.
        if merge_below >= split_above {
            let why = "rules: merge_below must be less than split_above";
            return Err(MapError::Unreadable(why.into()));
        }
        if !(0.0..f64::INFINITY).contains(&file.border) {
            return Err(MapError::Unreadable("border: it is no distance".into()));
        }
        Ok(Some(file))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_worlds_file_is_read() {
        let read = |text: &str| WorldFile::read(text);
        let world = read(r#"{ "director": "d:1", "rules": { "spares": 3 } }"#);
        let world = world.unwrap().unwrap();
        assert_eq!((world.director.as_str(), world.border), ("d:1", 50.0));
        assert_eq!((world.rules.spares, world.rules.split_above), (3, 0.7));
        assert_eq!(read(r#"{ "zones": {}, "ground": "a" }"#), Ok(None));
        assert!(read(r#"{ "$schema": "s", "director": "d:1" }"#).is_ok());
        let map = r#"{ "$schema": "s", "zones": { "a": "h:1" }, "ground": "a" }"#;
        assert!(crate::zones::ZoneMap::read(map).is_ok());
        for wrong in [
            r#"{ "director": 1 }"#,
            r#"{ "director": "d:1", "boarder": 3 }"#,
            r#"{ "director": "d:1", "border": -3 }"#,
            r#"{ "director": "d:1", "rules": { "merge_below": 0.7 } }"#,
        ] {
            assert!(read(wrong).is_err(), "{wrong}");
        }
    }
}
