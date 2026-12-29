//! What of a level a zone begins with.

use std::collections::{HashMap, HashSet};

use engine_backend::scene::hierarchy_transform::to_matrix;
use engine_backend::scene::{is_one_servers, PreparedLevelFile, TransformValue};
use glam::DMat4;
use pulsar_world_registry::pulsar_scene_model::frames::FRAME_PROP;
use pulsar_world_registry::pulsar_scene_model::partitions::CONTENT_SPACE_PROP;

use crate::zones::folders::Folders;
use crate::zones::{Zone, ZoneMap};

/// The class of the component that says of an object that players have it.
const REPLICATION: &str = "ReplicationComponent";

/// How a level is divided. It is the same in every zone.
#[derive(Default)]
pub(in crate::tick) struct Part {
    /// The ids of all objects that one zone has and not every one.
    pub shared_out: HashSet<String>,
    /// The folders those are in.
    pub folders: Folders,
}

/// Where an object of the level is.
struct Placed<'l> {
    /// The topmost object it is under that is no folder, or itself.
    top: &'l str,
    /// The folder `top` is in.
    folder: Option<&'l str>,
    /// Of a folder: from its axes to the world's.
    axes: Option<DMat4>,
    /// The zone `top` begins in.
    zone: Zone,
}

/// Leave out of `level` what another zone than `me` has.
///
/// An object goes with what it is under, but not with its folder: each thing in
/// one begins in the zone it stands in, and the scenery in it is in all of them.
pub(in crate::tick) fn take_part(level: &mut PreparedLevelFile, map: &ZoneMap, me: Zone) -> Part {
    let records = level.component_records(&|_| true);
    let records_of = |id: &str| records.get(id).map_or(&[][..], Vec::as_slice);
    let decided = |id: &str| {
        let mut classes = records_of(id).iter().map(|it| it.class_name.as_str());
        classes.any(|class| {
            class == pulsar_class::CLASS_INSTANCE || class == REPLICATION || is_one_servers(class)
        })
    };
    // Parents come before their children.
    let mut placed: HashMap<&str, Placed> = HashMap::new();
    for object in level.objects() {
        let id = object.id.as_str();
        // An id that is there twice is refused when the level is validated.
        if placed.contains_key(id) {
            continue;
        }
        let parent = object.parent.as_deref();
        let above = parent.and_then(|parent| placed.get_key_value(parent));
        let here = match above {
            Some((_, above)) if above.axes.is_none() => Placed {
                top: above.top,
                folder: None,
                axes: None,
                zone: above.zone,
            },
            _ => {
                let own = to_matrix(&TransformValue {
                    position: object.world_position(),
                    rotation: object.world_rotation(),
                    scale: object.world_scale(),
                });
                let folder = above.and_then(|(_, folder)| folder.axes);
                let at = match folder.filter(|_| level.has_local_transform(object)) {
                    Some(folder) => folder * own,
                    None => own,
                };
                // A space moves with all that is in it, so one zone has it whole.
                let is_space = [FRAME_PROP, CONTENT_SPACE_PROP]
                    .iter()
                    .any(|prop| object.props.contains_key(*prop));
                let is_folder = !is_space && records_of(id).is_empty();
                Placed {
                    top: id,
                    folder: above.map(|(folder, _)| *folder),
                    axes: is_folder.then_some(at),
                    zone: map.begins_with(at.w_axis.truncate().to_array()),
                }
            }
        };
        placed.insert(id, here);
    }

    let ids = level.objects().iter().map(|object| object.id.as_str());
    let tops: HashSet<&str> = ids
        .filter(|id| decided(id))
        .map(|id| placed[id].top)
        .collect();
    let mut part = Part::default();
    for top in &tops {
        let mut next = placed[top].folder;
        while let Some(folder) = next.filter(|folder| part.folders.insert(folder)) {
            next = placed[folder].folder;
        }
    }
    let mut gone = HashSet::new();
    for (id, here) in &placed {
        if !tops.contains(here.top) {
            continue;
        }
        part.shared_out.insert((*id).to_owned());
        if here.zone != me {
            gone.insert((*id).to_owned());
        }
    }
    level.patch_objects(&|object| gone.contains(&object.id), Vec::new());
    part
}

/// A class that is renamed must be renamed here.
#[cfg(test)]
#[test]
fn the_replication_component_has_this_name() {
    let classes = pulsar_world_registry::registered_world_component_classes();
    assert!(classes.into_iter().any(|class| class == REPLICATION));
}
