//! The shape of a class's saved data, its version, and the steps that bring
//! older data up to it.
//!
//! `#[derive(EngineClass)]` writes a [`Schema`] for every class from the
//! history marked on it (`#[engine_class(version = 2)]`,
//! `#[removed("name", in = 2)]`, `#[was("old", until = 1)]`,
//! `#[added(in = 2)]`, `#[upgrade(from = 1, with = path)]`). A saved component
//! carries its version in [`VERSION_KEY`]; data without one is version 1.
//! Level and prefab loading upgrade it ([`Schema::upgrade`]), saving writes it
//! ([`Schema::stamp`]) and decoding refuses data from a newer build
//! ([`Schema::refuse_newer`]). How to use it:
//! `docs/public/docs/engine-dev/scene-data/file-formats.md`.

use serde_json::{Map, Value};

/// The key of a component's data that says which version of its class wrote
/// it. Written only for classes past version 1.
pub const VERSION_KEY: &str = "__version";

/// The saved shape of one class.
#[derive(Debug)]
pub struct Schema {
    /// The version this build writes, from 1.
    pub version: u32,
    /// The changes since version 1, oldest first.
    pub steps: &'static [Step],
    /// The fields the class saves.
    pub fields: &'static [Field],
}

/// One saved field.
#[derive(Debug)]
pub struct Field {
    /// Its name in the data.
    pub name: &'static str,
    /// Its Rust type, as written on the field.
    pub ty: &'static str,
    /// The fields of a `#[sub_props]` group.
    pub nested: &'static [Field],
}

/// A change made in version [`Self::to`]: applied to data older than it.
#[derive(Debug)]
pub struct Step {
    pub to: u32,
    pub change: Change,
}

/// What a version changed.
#[derive(Debug)]
pub enum Change {
    /// A new field. Its serde default fills it, so nothing to rewrite.
    Added(&'static str),
    /// A field that is gone: dropped from older data.
    Removed(&'static str),
    /// A field under a new name: older data's value moves to it.
    Renamed {
        from: &'static str,
        to: &'static str,
    },
    /// Anything else, such as a change of unit. It gets the data's object.
    Upgrade(fn(&mut Map<String, Value>)),
}

/// A class whose saved shape is known (`#[derive(EngineClass)]`).
pub trait Versioned {
    const SCHEMA: Schema;
}

/// Data written by a build with a later version of the class.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error(
    "saved by a newer version (component data version {found}, this build reads up to {supported})"
)]
pub struct NewerData {
    pub found: u64,
    pub supported: u32,
}

/// The version `data` was written with.
pub fn version_of(data: &Value) -> u64 {
    data.get(VERSION_KEY).and_then(Value::as_u64).unwrap_or(1)
}

impl Schema {
    /// The schema of a class written by hand: version 1, nothing tracked.
    pub const NONE: Schema = Schema {
        version: 1,
        steps: &[],
        fields: &[],
    };

    /// `Err` if `data` is from a later version than this build's.
    pub fn refuse_newer(&self, data: &Value) -> Result<(), NewerData> {
        let found = version_of(data);
        if found > u64::from(self.version) {
            return Err(NewerData {
                found,
                supported: self.version,
            });
        }
        Ok(())
    }

    /// Bring `data` up to [`Self::version`] and mark it so. Returns the
    /// version it came from if that was an older one.
    pub fn upgrade(&self, data: &mut Value) -> Result<Option<u32>, NewerData> {
        self.refuse_newer(data)?;
        // Fits: it is not above `self.version`.
        let found = version_of(data) as u32;
        let Some(map) = data.as_object_mut() else {
            return Ok(None);
        };
        if found >= self.version {
            return Ok(None);
        }
        for step in self.steps.iter().filter(|step| step.to > found) {
            match step.change {
                Change::Added(_) => {}
                Change::Removed(name) => {
                    map.remove(name);
                }
                Change::Renamed { from, to } => rename(map, from, to),
                Change::Upgrade(upgrade) => upgrade(map),
            }
        }
        map.insert(VERSION_KEY.into(), self.version.into());
        Ok(Some(found))
    }

    /// Mark `data`, written from a value of this build, with its version.
    /// Data that already names one keeps it: it was not written from a value.
    pub fn stamp(&self, data: &mut Value) {
        if self.version < 2 {
            return;
        }
        if let Some(map) = data.as_object_mut() {
            map.entry(VERSION_KEY)
                .or_insert_with(|| self.version.into());
        }
    }

    /// Apply the renames and removals to data that records no version, such
    /// as a placed class's property overrides: a name the class no longer has
    /// is from before the change. Returns whether anything changed.
    pub fn rename_fields(&self, data: &mut Value) -> bool {
        let Some(map) = data.as_object_mut() else {
            return false;
        };
        let current = |name: &str| self.fields.iter().any(|field| field.name == name);
        let mut changed = false;
        for step in self.steps {
            match step.change {
                Change::Renamed { from, to } if !current(from) && map.contains_key(from) => {
                    rename(map, from, to);
                    changed = true;
                }
                Change::Removed(name) if !current(name) => {
                    changed |= map.remove(name).is_some();
                }
                _ => {}
            }
        }
        changed
    }
}

/// Move `from`'s value to `to`, keeping a value `to` already has.
fn rename(map: &mut Map<String, Value>, from: &str, to: &str) {
    if let Some(value) = map.remove(from) {
        map.entry(to).or_insert(value);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn double_width(data: &mut Map<String, Value>) {
        if let Some(width) = data.get("width").and_then(Value::as_f64) {
            data.insert("width".into(), (width * 2.0).into());
        }
    }

    const FIELD: Field = Field {
        name: "width",
        ty: "f32",
        nested: &[],
    };

    const SCHEMA: Schema = Schema {
        version: 4,
        steps: &[
            Step {
                to: 2,
                change: Change::Renamed {
                    from: "w",
                    to: "span",
                },
            },
            Step {
                to: 3,
                change: Change::Renamed {
                    from: "span",
                    to: "width",
                },
            },
            Step {
                to: 3,
                change: Change::Removed("sun"),
            },
            Step {
                to: 4,
                change: Change::Upgrade(double_width),
            },
        ],
        fields: &[FIELD],
    };

    #[test]
    fn old_data_goes_through_every_step_after_its_version() {
        let mut data = json!({ "w": 1.5, "sun": [0, 1, 0], "__slot_id": "a" });
        assert_eq!(SCHEMA.upgrade(&mut data), Ok(Some(1)));
        assert_eq!(
            data,
            json!({ "width": 3.0, "__slot_id": "a", "__version": 4 })
        );

        let mut data = json!({ "width": 1.0, "__version": 3 });
        assert_eq!(SCHEMA.upgrade(&mut data), Ok(Some(3)));
        assert_eq!(data, json!({ "width": 2.0, "__version": 4 }));

        // Current data is left alone.
        assert_eq!(SCHEMA.upgrade(&mut data), Ok(None));
        assert_eq!(data["width"], 2.0);
    }

    #[test]
    fn newer_data_is_refused_and_not_touched() {
        let mut data = json!({ "w": 1.0, "__version": 5 });
        let error = SCHEMA.upgrade(&mut data).unwrap_err();
        assert_eq!((error.found, error.supported), (5, 4));
        assert_eq!(data, json!({ "w": 1.0, "__version": 5 }));
        SCHEMA.stamp(&mut data);
        assert_eq!(data["__version"], 5);
    }

    #[test]
    fn only_classes_past_version_one_are_stamped() {
        let mut data = json!({ "width": 1.0 });
        Schema::NONE.stamp(&mut data);
        assert_eq!(data, json!({ "width": 1.0 }));
        SCHEMA.stamp(&mut data);
        assert_eq!(data, json!({ "width": 1.0, "__version": 4 }));
    }

    #[test]
    fn unversioned_data_takes_renames_and_removals_only() {
        let mut data = json!({ "span": 1.0, "sun": 2 });
        assert!(SCHEMA.rename_fields(&mut data));
        assert_eq!(data, json!({ "width": 1.0 }));
        assert!(!SCHEMA.rename_fields(&mut data));
    }
}
