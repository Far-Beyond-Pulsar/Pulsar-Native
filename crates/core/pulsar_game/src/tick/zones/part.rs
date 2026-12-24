//! What of a level a zone begins with.

use std::collections::HashSet;

use engine_backend::scene::{is_one_servers, PreparedLevelFile};

use crate::zones::{Zone, ZoneMap};

/// The class of the component that says of an object that players have it.
const REPLICATION: &str = "ReplicationComponent";

/// Leave out of `level` what another zone than `me` has. Returns the ids of all
/// that one zone has and not every one.
pub(in crate::tick) fn take_part(
    level: &mut PreparedLevelFile,
    map: &ZoneMap,
    me: Zone,
) -> HashSet<String> {
    let records = level.component_records(&|_| true);
    let decided = |id: &str| {
        let records = records.get(id).into_iter().flatten();
        let mut classes = records.map(|record| record.class_name.as_str());
        classes.any(|class| {
            class == pulsar_class::CLASS_INSTANCE || class == REPLICATION || is_one_servers(class)
        })
    };
    let parents: std::collections::HashMap<&str, Option<&str>> = level
        .objects()
        .iter()
        .map(|object| (object.id.as_str(), object.parent.as_deref()))
        .collect();
    let above_all = |id: &str| -> String {
        let mut top = id;
        // No longer than there are objects, whatever the file says.
        for _ in 0..parents.len() {
            match parents.get(top).copied().flatten() {
                Some(parent) if parents.contains_key(parent) => top = parent,
                _ => break,
            }
        }
        top.to_owned()
    };
    let elsewhere: HashSet<&str> = level
        .objects()
        .iter()
        .filter(|object| map.begins_with(object.transform.position) != me)
        .map(|object| object.id.as_str())
        .collect();
    let shared_out: HashSet<String> = level
        .objects()
        .iter()
        .filter(|object| decided(&object.id))
        .map(|object| above_all(&object.id))
        .collect();
    let (mut all, mut gone) = (HashSet::new(), HashSet::new());
    for object in level.objects() {
        let top = above_all(&object.id);
        if !shared_out.contains(&top) {
            continue;
        }
        all.insert(object.id.clone());
        if elsewhere.contains(top.as_str()) {
            gone.insert(object.id.clone());
        }
    }
    level.patch_objects(&|object| gone.contains(&object.id), Vec::new());
    all
}

/// A class that is renamed must be renamed here.
#[cfg(test)]
#[test]
fn the_replication_component_has_this_name() {
    let classes = pulsar_world_registry::registered_world_component_classes();
    assert!(classes.into_iter().any(|class| class == REPLICATION));
}
