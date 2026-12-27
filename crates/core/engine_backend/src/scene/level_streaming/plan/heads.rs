//! What the plan needs to know of an object, for the head of its file
//! (`level_files`), so that who plans need not decode its components.

use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use engine_fs::virtual_fs;
use level_files::Heads;
use serde_json::{Map, Value};

use super::placeless::placeless_with;
use super::{decoded, own_reaches, reach_of, Declared, Reaches};
use super::{ALWAYS_LOADED_PROP, CONTENT_SPACE_PROP, FRAME_PROP, LAYER_PROP};
use crate::scene::level_streaming::{ReachAsset, StreamingClassRegistration};
use crate::scene::runtime_level::records_in;

/// The props the plan reads.
const PROPS: [&str; 4] = [
    ALWAYS_LOADED_PROP,
    CONTENT_SPACE_PROP,
    LAYER_PROP,
    FRAME_PROP,
];

/// What the files of `level` (as a level in one file, saved by this version)
/// say at their heads. Of each object, where there is something to say:
///
/// - `props`: those the plan reads, as the object has them;
/// - `reach`: how far each class of its components matters, in the unit the
///   class is registered with; the furthest of several. A class of `classes`
///   that has a reach but none here is not known without its component;
/// - `assets`: the assets a reach was read from
///   ([`ClassSpec::reach_asset`](crate::scene::ClassSpec::reach_asset)), and
///   which version of them. When one has another now, `reach` may be old.
///
/// What a class says of all its objects, its role, is not in it: that changes
/// with the plugin.
///
/// It decodes components: for a worker.
pub fn heads(level: &Value) -> Heads<'_> {
    profiling::profile_scope!("level_streaming::heads");
    let reaches = own_reaches();
    let placeless = placeless_with(level, &reaches);
    let assets = pulsar_plugins::registered::<StreamingClassRegistration>();
    let assets = assets.filter_map(|class| Some((class.class_name, class.reach_asset?)));
    let of = Of {
        level,
        reaches,
        assets: assets.collect(),
        stamps: Mutex::default(),
    };
    Heads {
        placeless,
        more: Box::new(move |object| of.more(object)),
    }
}

struct Of<'a> {
    level: &'a Value,
    reaches: Reaches<'static>,
    assets: HashMap<&'static str, ReachAsset>,
    /// By asset: many objects have the same.
    stamps: Mutex<HashMap<String, Arc<OnceLock<Option<String>>>>>,
}

impl Of<'_> {
    fn more(&self, object: &Value) -> Map<String, Value> {
        let props = PROPS.iter().filter_map(|key| {
            let value = object["props"].get(*key)?;
            Some(((*key).to_owned(), value.clone()))
        });
        let props: Map<String, Value> = props.collect();

        let id = object["id"].as_str().unwrap_or_default();
        let entries = self.level["components"][id].as_array();
        let mut assets = Map::new();
        // `None`: one of the class does not say it.
        let mut reach: BTreeMap<String, Option<f32>> = BTreeMap::new();
        for record in records_in(entries.map_or(&[][..], Vec::as_slice)) {
            let declared = self.reaches.get(record.class_name.as_str()).copied();
            let Some(declared) = declared.filter(|it| !matches!(it, Declared::Role(_))) else {
                continue;
            };
            let own = decoded(&record).and_then(|value| {
                let own = reach_of(value.as_ref(), declared)?;
                let asset = self.assets.get(record.class_name.as_str());
                if let Some(asset) = asset.and_then(|asset| asset(value.as_ref())) {
                    // Without it no one could tell that the reach is old.
                    let stamp = self.stamp(&asset)?;
                    assets.insert(asset, stamp.into());
                }
                Some(own)
            });
            reach
                .entry(record.class_name)
                .and_modify(|all| *all = all.zip(own).map(|(all, own)| all.max(own)))
                .or_insert(own);
        }
        let reach = reach.into_iter();
        let reach = reach.filter_map(|(class, reach)| Some((class, number(reach?)?)));
        let reach: Map<String, Value> = reach.collect();

        let all = [("assets", assets), ("props", props), ("reach", reach)];
        let all = all.into_iter().filter(|(_, values)| !values.is_empty());
        all.map(|(key, values)| (key.to_owned(), Value::Object(values)))
            .collect()
    }

    /// Which version of `asset` there is now; `None` when it cannot be read.
    fn stamp(&self, asset: &str) -> Option<String> {
        let mut stamps = self.stamps.lock().unwrap_or_else(PoisonError::into_inner);
        let stamp = Arc::clone(stamps.entry(asset.to_owned()).or_default());
        // Others look for other assets while this one is read.
        drop(stamps);
        let read = || {
            let project = engine_state::get_project_path().unwrap_or_default();
            let file = helio_component::subsystems::resolve_asset_path(Path::new(&project), asset);
            let bytes = virtual_fs::read_file(&file).ok()?;
            Some(level_files::stamp_of(&bytes))
        };
        stamp.get_or_init(read).clone()
    }
}

/// `reach` with no more digits than it takes to read the same one again.
fn number(reach: f32) -> Option<Value> {
    let shortest: f64 = reach.to_string().parse().ok()?;
    Some(shortest.into())
}
