//! What of a level is not about a place.

use std::collections::{HashMap, HashSet};

use pulsar_scene_model::ComponentInstance;
use serde_json::Value;

use super::{own_reaches, Declared, Reaches};
use crate::scene::runtime_level::persisted_components;

/// The ids of the topmost objects of `level` (as a level in one file, saved by
/// this version) with components, none of which says how far around its object
/// it matters, in anything under them either: the sun, a sky, a camera, a
/// script. Wherever such an object stands, it is for the whole level.
///
/// It decodes components: for a worker.
pub fn placeless(level: &Value) -> HashSet<String> {
    profiling::profile_scope!("level_streaming::placeless");
    placeless_with(level, &own_reaches())
}

fn placeless_with(level: &Value, reaches: &Reaches) -> HashSet<String> {
    let components = persisted_components(&level["components"]);
    // The topmost object each object is under, and whether what was seen of it
    // has a place. Parents come before their children.
    let mut top_of: HashMap<&str, &str> = HashMap::new();
    let mut has_place: HashMap<&str, bool> = HashMap::new();
    for object in level["objects"].as_array().into_iter().flatten() {
        let Some(id) = object["id"].as_str() else {
            continue;
        };
        let above = object["parent"].as_str().and_then(|it| top_of.get(it));
        let top = above.copied().unwrap_or(id);
        top_of.insert(id, top);
        let records = components.get(id).map_or(&[][..], Vec::as_slice);
        if records.is_empty() || has_place.get(top) == Some(&true) {
            continue;
        }
        let has = records.iter().any(|record| {
            let Some(declared) = reaches.get(record.class_name.as_str()) else {
                return false;
            };
            let (Declared::Scaled(reach)
            | Declared::Scenery(reach)
            | Declared::Metres(reach)
            | Declared::Solid(reach)) = declared
            else {
                return false;
            };
            let instance = ComponentInstance {
                class_name: record.class_name.clone(),
                enabled: record.enabled,
                data: record.data.clone(),
            };
            let value = pulsar_world_registry::instances::decode_record(&instance);
            let value = value.ok().flatten();
            value.is_some_and(|value| reach(value.as_ref()).is_some_and(f32::is_finite))
        });
        has_place.insert(top, has);
    }
    let without = has_place.into_iter().filter(|(_, has)| !has);
    without.map(|(top, _)| top.to_owned()).collect()
}
