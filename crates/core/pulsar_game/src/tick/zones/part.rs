//! What of a level a zone begins with.

use std::collections::{HashMap, HashSet};

use engine_backend::scene::hierarchy_transform::to_matrix;
use engine_backend::scene::{is_one_servers, ComponentInstance, PreparedLevelFile, TransformValue};
use glam::DMat4;
use pulsar_scenedb::World;
use pulsar_world_registry::pulsar_scene_model::frames::{marks_frame, FRAME_PROP};
use pulsar_world_registry::pulsar_scene_model::partitions::CONTENT_SPACE_PROP;

use crate::zones::folders::Folders;
use crate::zones::grounds::Grounds;
use crate::zones::map::{in_frame, FrameZones, Ground};
use crate::zones::{MapError, Zone, ZoneMap};

/// The class of the component that says of an object that players have it.
const REPLICATION: &str = "ReplicationComponent";

/// Objects are not under more than this many others.
const MOST_ABOVE: usize = 256;

/// How a level is divided. It is the same in every zone.
#[derive(Default)]
pub(in crate::tick) struct Part {
    /// The ids of all objects that one zone has and not every one.
    pub shared_out: HashSet<String>,
    /// The folders those are in.
    pub folders: Folders,
    /// Who moves each of [`ZoneMap::frames`].
    pub leads: Vec<Zone>,
}

/// Where an object of the level is.
struct Placed<'l> {
    /// The topmost object it is under that is no folder, or itself.
    top: &'l str,
    /// The folder `top` is in.
    folder: Option<&'l str>,
    /// Of a folder or a frame of the map: from its axes to those of `ground`.
    axes: Option<DMat4>,
    ground: Ground,
    /// The zone `top` begins in.
    zone: Zone,
}

/// Leave out of `level` what another zone than `me` has.
///
/// An object goes with what it is under, but not with its folder: each thing in
/// one begins in the zone it stands in, and the scenery in it is in all of them.
/// The same goes for a frame that has zones of its own, and the places in it are
/// those in the frame. What only stands near one begins by the level's ground, and
/// goes on from there.
pub(in crate::tick) fn take_part(
    level: &mut PreparedLevelFile,
    map: &ZoneMap,
    me: Zone,
) -> Result<Part, MapError> {
    settle(level, map)?;
    let records = level.component_records(&|_| true);
    let mut leads = vec![None; map.frames().len()];
    let frame_of = |id: &str| map.frames().iter().position(|frame| frame.id() == id);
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
        let frame = frame_of(id);
        let here = match above {
            Some((_, above)) if above.axes.is_none() && frame.is_none() => Placed {
                top: above.top,
                folder: None,
                axes: None,
                ground: above.ground,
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
                let ground = above.map_or(Ground::Level, |(_, above)| above.ground);
                let place = at.w_axis.truncate().to_array();
                let zone = match ground {
                    Ground::Level => map.begins_with(place),
                    // All of them are settled.
                    Ground::Frame(_) => map.on(ground, place).unwrap_or(me),
                };
                let mut here = Placed {
                    top: id,
                    folder: above.map(|(folder, _)| *folder),
                    axes: is_folder.then_some(at),
                    ground,
                    zone,
                };
                if let Some(frame) = frame {
                    leads[frame] = Some(map.frames()[frame].pose().unwrap_or(zone));
                    // The place of what is right under it is the one in it.
                    here.axes = Some(DMat4::IDENTITY);
                    here.ground = Ground::Frame(frame);
                }
                here
            }
        };
        placed.insert(id, here);
    }

    check_frames(level, map, &decided, &records_of, &|id| placed[id].top)?;
    let ids = level.objects().iter().map(|object| object.id.as_str());
    let tops: HashSet<&str> = ids
        .filter(|id| frame_of(id).is_none() && decided(id))
        .map(|id| placed[id].top)
        .collect();
    let mut part = Part::default();
    // One without anything on it too: things may come.
    for frame in map.frames() {
        part.folders.insert(frame.id());
    }
    let frames = map.frames().iter().map(|frame| frame.id());
    for top in tops.iter().copied().chain(frames) {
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
    part.leads = leads.into_iter().flatten().collect();
    let led: HashSet<&str> = (map.frames().iter().zip(&part.leads))
        .filter(|(_, lead)| **lead != me)
        .map(|(frame, _)| frame.id())
        .collect();
    drop(placed);
    // Players hear of a frame from the server that moves it.
    level.drop_components(&|id, class| class == REPLICATION && led.contains(id));
    level.patch_objects(&|object| gone.contains(&object.id), Vec::new());
    Ok(part)
}

/// Whether each frame of `map` can be on every server. `top_of` is what an
/// object goes from zone to zone with.
fn check_frames<'l>(
    level: &'l PreparedLevelFile,
    map: &ZoneMap,
    decided: &dyn Fn(&str) -> bool,
    records_of: &dyn Fn(&str) -> &'l [ComponentInstance],
    top_of: &dyn Fn(&str) -> &'l str,
) -> Result<(), MapError> {
    if map.frames().is_empty() {
        return Ok(());
    }
    let objects: HashMap<&str, _> = level.objects().iter().map(|it| (&*it.id, it)).collect();
    let is_frame = |id: &str| map.frames().iter().any(|frame| frame.id() == id);
    let goes: HashSet<&str> = (objects.keys().copied())
        .filter(|id| !is_frame(id) && decided(id))
        .map(top_of)
        .collect();
    for frame in map.frames() {
        let refuse = |why| Err(in_frame(frame.id(), why));
        let Some(object) = objects.get(frame.id()) else {
            return refuse(MapError::NoObject);
        };
        if !marks_frame(&object.props) {
            return refuse(MapError::NoFrame);
        }
        let mut classes = records_of(frame.id()).iter().map(|it| &it.class_name);
        let acts = classes.find(|it| *it == pulsar_class::CLASS_INSTANCE || is_one_servers(it));
        if let Some(class) = acts {
            return refuse(MapError::Acts(class.clone()));
        }
        // What an ordinary object is under may be replicated itself.
        let above = object.parent.as_deref().filter(|parent| !is_frame(parent));
        let top = above
            .filter(|parent| objects.contains_key(parent))
            .map(top_of);
        if let Some(top) = top.filter(|top| goes.contains(top) && !is_frame(top)) {
            return refuse(MapError::Under(top.to_owned()));
        }
    }
    Ok(())
}

/// Find out how large those frames of `map` are that zones share, and divide them.
///
/// What pulls in them is asked for in a world of its own, in which there is nothing
/// but the frames, what they are in and what is in them without acting by itself.
fn settle(level: &PreparedLevelFile, map: &ZoneMap) -> Result<(), MapError> {
    if !map.frames().iter().any(FrameZones::is_shared) {
        return Ok(());
    }
    let parents: HashMap<&str, Option<&str>> = (level.objects().iter())
        .map(|object| (&*object.id, object.parent.as_deref()))
        .collect();
    let above = |id: &str| {
        let parent = |id: &&str| parents.get(id).copied().flatten();
        let first = parents.get_key_value(id).map(|(id, _)| *id);
        let all = std::iter::successors(first, parent);
        // A level in which something is under itself is refused later.
        all.take(MOST_ABOVE).collect::<Vec<_>>()
    };
    let shared = || map.frames().iter().filter(|frame| frame.is_shared());
    let over: HashSet<&str> = shared().flat_map(|frame| above(frame.id())).collect();
    let records = level.component_records(&|_| true);
    let acts = |id: &str| {
        let mut records = records.get(id).into_iter().flatten();
        records.any(|it| it.class_name == pulsar_class::CLASS_INSTANCE)
    };
    let mut wanted: HashSet<String> = over.iter().map(|id| (*id).to_owned()).collect();
    for object in level.objects() {
        let above = above(&object.id);
        if above
            .iter()
            .any(|id| shared().any(|frame| frame.id() == *id))
            && !above.iter().any(|id| !over.contains(id) && acts(id))
        {
            wanted.insert(object.id.clone());
        }
    }
    let mut alone = level.clone();
    alone.patch_objects(&|object| !wanted.contains(&object.id), Vec::new());
    let mut world = World::new();
    if let Err(error) = alone.add_to(&mut world) {
        return Err(MapError::Unreadable(error.to_string()));
    }
    let grounds = Grounds::new(&world, map);
    let round = |id: &str| grounds.round(id);
    map.settle(&round)?;
    for frame in shared() {
        let Some(round) = round(frame.id()) else {
            continue;
        };
        for (axis, at) in frame.flat_cuts(&round) {
            tracing::warn!(
                frame = frame.id(),
                "The cut at {axis} = {at} m meets the ground at a flat angle: who walks there \
                 changes servers often"
            );
        }
    }
    Ok(())
}

/// A class that is renamed must be renamed here.
#[cfg(test)]
#[test]
fn the_replication_component_has_this_name() {
    let classes = pulsar_world_registry::registered_world_component_classes();
    assert!(classes.into_iter().any(|class| class == REPLICATION));
}

#[cfg(test)]
mod tests {
    use engine_backend::scene::RuntimeLevel;
    use serde_json::{json, Value};

    use super::*;

    fn object(id: &str, parent: Option<&str>, x: f64, props: Value) -> Value {
        json!({ "id": id, "name": id, "object_type": "Empty", "parent": parent,
                "visible": true, "locked": false, "props": props,
                "transform": { "position": [x, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0],
                               "scale": [1.0, 1.0, 1.0] } })
    }

    fn component(class: &str) -> Value {
        json!([{ "class_name": class, "enabled": true, "data": {} }])
    }

    fn level(objects: Vec<Value>, components: Value) -> PreparedLevelFile {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("test.level");
        let level = json!({ "version": "2.3", "metadata": {},
                            "objects": objects, "components": components });
        std::fs::write(&path, level.to_string()).unwrap();
        let registry = pulsar_class::ClassRegistry::scan(dir.path());
        RuntimeLevel::prepare(&path, &registry).unwrap()
    }

    /// `a` has what is below 0, on the level and on the frame `earth`.
    fn map() -> ZoneMap {
        let map = json!({ "zones": { "a": "", "b": "" },
            "ground": { "x": 0, "below": "a", "above": "b" },
            "frames": { "earth": { "ground": { "x": 0, "below": "a", "above": "b" } } } });
        ZoneMap::read(&map.to_string()).unwrap()
    }

    #[test]
    fn what_is_under_a_frame_is_shared_out_by_its_ground() {
        let frame = json!({ "rigid_frame": true });
        let whole = level(
            vec![
                object("sky", None, 1000.0, json!({})),
                object("earth", Some("sky"), 1000.0, frame.clone()),
                object("yard", Some("earth"), 30.0, json!({})),
                object("east", Some("earth"), 5.0, json!({})),
                object("west", Some("yard"), -40.0, json!({})),
                object("wheel", Some("west"), 100.0, json!({})),
                object("rock", Some("earth"), 7.0, json!({})),
            ],
            json!({ "earth": component(REPLICATION), "east": component(REPLICATION),
                    "west": component(REPLICATION) }),
        );
        let map = map();
        for (zone, has) in [(0, "west"), (1, "east")] {
            let mut level = whole.clone();
            let part = take_part(&mut level, &map, Zone(zone)).unwrap();
            // It begins where its object is.
            assert_eq!(part.leads, [Zone(1)]);
            let shared_out: HashSet<&str> = part.shared_out.iter().map(|id| &**id).collect();
            assert_eq!(shared_out, HashSet::from(["east", "west", "wheel"]));
            let folders: HashSet<&str> = part.folders.ids().map(|id| &**id).collect();
            assert_eq!(folders, HashSet::from(["sky", "earth", "yard"]));
            let mut ids: Vec<&str> = level.objects().iter().map(|it| &*it.id).collect();
            ids.retain(|id| ["east", "west", "wheel"].contains(id));
            let here: &[&str] = if has == "west" {
                &["west", "wheel"]
            } else {
                &["east"]
            };
            assert_eq!(ids, here);
            // Players hear of it from the server that moves it.
            let records = &level.component_records(&|id| id == "earth")["earth"];
            assert_eq!(records.len(), usize::from(zone == 1));
        }
    }

    #[test]
    fn a_frame_that_cannot_be_on_every_server_is_refused() {
        let frame = || json!({ "rigid_frame": true });
        let refused = |objects: Vec<Value>, components: Value| {
            let error = take_part(&mut level(objects, components), &map(), Zone(0));
            match error.err() {
                Some(MapError::Frame { frame, why }) => {
                    assert_eq!(frame, "earth");
                    *why
                }
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(refused(vec![], json!({})), MapError::NoObject);
        let plain = vec![object("earth", None, 0.0, json!({}))];
        assert_eq!(refused(plain, json!({})), MapError::NoFrame);
        let class = pulsar_class::CLASS_INSTANCE;
        let earth = vec![object("earth", None, 0.0, frame())];
        let why = refused(earth, json!({ "earth": component(class) }));
        assert_eq!(why, MapError::Acts(class.to_owned()));
        let towed = vec![
            object("ship", None, 0.0, json!({})),
            object("rope", Some("ship"), 0.0, json!({})),
            object("earth", Some("rope"), 0.0, frame()),
        ];
        let why = refused(towed, json!({ "ship": component(REPLICATION) }));
        assert_eq!(why, MapError::Under("ship".to_owned()));
    }
}
