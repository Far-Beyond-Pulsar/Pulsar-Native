//! What the plan needs to know of an object, for the head of its file
//! (`level_files`), so that who plans need not decode its components.

use std::any::Any;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use engine_fs::virtual_fs;
use level_files::Heads;
use serde_json::{Map, Value};

use super::placeless::placeless_with;
use super::{decoded, own_reaches, reach_of, Declared, Reaches};
use super::{ALWAYS_LOADED_PROP, CONTENT_SPACE_PROP, FRAME_PROP};
use crate::clock::UNIX_EPOCH;
use crate::scene::level_streaming::layers::LAYER_PROP;
use crate::scene::level_streaming::measured::reach_assets;
use crate::scene::level_streaming::{HowFar, ReachAssets, LOAD_RANGE_PROP};
use crate::scene::runtime_level::records_in;

/// The props the plan reads.
const PROPS: [&str; 5] = [
    ALWAYS_LOADED_PROP,
    CONTENT_SPACE_PROP,
    LAYER_PROP,
    FRAME_PROP,
    LOAD_RANGE_PROP,
];

/// What the files of `level` (as a level in one file, saved by this version)
/// say at their heads. Of each object, where there is something to say:
///
/// - `props`: those the plan reads, as the object has them;
/// - `reach`: how far each class of its components matters, in the unit the
///   class is registered with; the furthest of several. A class of `classes`
///   that has a reach but none here is not known without its component;
/// - `assets`: for a class of `reach`, the assets that was read from
///   ([`ClassSpec::reach_assets`](crate::scene::ClassSpec::reach_assets)), and
///   which version of them. When one has another now, that reach may be old.
///
/// What a class says of all its objects, its role, is not in it: that changes
/// with the plugin.
///
/// It decodes components: for a worker.
pub fn heads(level: &Value) -> Heads<'_> {
    profiling::profile_scope!("level_streaming::heads");
    let reaches = own_reaches();
    let placeless = placeless_with(level, &reaches);
    let of = Of {
        level,
        reaches,
        assets: reach_assets(),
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
    assets: HashMap<&'static str, ReachAssets>,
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
        let mut assets: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
        // `None`: one of the class does not say it.
        let mut reach: BTreeMap<String, Option<f32>> = BTreeMap::new();
        for record in records_in(entries.map_or(&[][..], Vec::as_slice)) {
            let declared = self.reaches.get(record.class_name.as_str()).copied();
            let Some(declared) = declared.filter(|it| !matches!(it, Declared::Role(_))) else {
                continue;
            };
            let own = decoded(&record).and_then(|value| {
                // Before the reach: of an asset that changes in between, the
                // head then has the version before, and looks old.
                let stamps = self.stamps_for(&record.class_name, value.as_ref())?;
                let own = match (reach_of(value.as_ref(), declared)?, declared) {
                    // One number says it only for what is in one unit.
                    (HowFar::Shown, _) | (HowFar::Scaled(_), Declared::Solid(_)) => return None,
                    (HowFar::Metres(own) | HowFar::Scaled(own), _) => own,
                };
                if !stamps.is_empty() {
                    let of_class = assets.entry(record.class_name.clone()).or_default();
                    of_class.extend(stamps);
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
        let assets = assets.into_iter();
        let assets = assets.filter(|(class, _)| reach.contains_key(class));
        let assets = assets.map(|(class, stamps)| (class, stamps.into()));
        let assets: Map<String, Value> = assets.collect();

        let all = [("assets", assets), ("props", props), ("reach", reach)];
        let all = all.into_iter().filter(|(_, values)| !values.is_empty());
        all.map(|(key, values)| (key.to_owned(), Value::Object(values)))
            .collect()
    }

    /// The assets that the reach of `value`, a component of `class`, is read
    /// from, and which versions there are. `None` when one cannot be read: no one
    /// could tell later that the reach is old.
    fn stamps_for(&self, class: &str, value: &dyn Any) -> Option<Map<String, Value>> {
        let Some(assets) = self.assets.get(class) else {
            return Some(Map::new());
        };
        let assets = assets(value).into_iter();
        let stamps = assets.map(|asset| {
            let stamp = self.stamp(&asset)?;
            Some((asset, stamp.into()))
        });
        stamps.collect()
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
            stamp_of_file(&file)
        };
        stamp.get_or_init(read).clone()
    }
}

/// Which version of `file` there is, reading it only when it changed since the
/// last save. One entry per asset.
fn stamp_of_file(file: &Path) -> Option<String> {
    type Known = HashMap<PathBuf, ((u64, u128), String)>;
    static KNOWN: Mutex<Option<Known>> = Mutex::new(None);
    /// A file may be written again within one tick of its disk's clock.
    const SETTLED: Duration = Duration::from_secs(2);

    let found = virtual_fs::metadata(file).ok()?;
    let version = found.modified_nanos().map(|at| (found.size, at));
    let held = || KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    let known = held().get_or_insert_default().get(file).cloned();
    if let Some((of, stamp)) = known {
        if version == Some(of) {
            return Some(stamp);
        }
    }
    let stamp = level_files::stamp_of(&virtual_fs::read_file(file).ok()?);
    let now = UNIX_EPOCH.elapsed().unwrap_or_default();
    let settled = |(_, at): &(u64, u128)| *at + SETTLED.as_nanos() <= now.as_nanos();
    if let Some(version) = version.filter(settled) {
        let known = (version, stamp.clone());
        held()
            .get_or_insert_default()
            .insert(file.to_owned(), known);
    }
    Some(stamp)
}

/// `reach` with no more digits than it takes to read the same one again.
fn number(reach: f32) -> Option<Value> {
    let shortest: f64 = reach.to_string().parse().ok()?;
    Some(shortest.into())
}
