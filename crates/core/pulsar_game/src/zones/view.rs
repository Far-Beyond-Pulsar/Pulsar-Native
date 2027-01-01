//! A zone map laid over a level, for an editor to draw.

use engine_backend::scene::Transform;
use glam::{DMat4, DVec3};
use pulsar_scene_model::frames;
use pulsar_scenedb::World;

use super::grounds::Grounds;
use super::map::{Ground, ZoneMap};

/// How far a box goes on past the last thing that gives it a size, metres.
const PAST: f64 = 64.0;
/// Of an axis that nothing gives a size.
const UNSIZED: f64 = 256.0;

/// The part of one space that a zone has.
#[derive(Clone, Debug, PartialEq)]
pub struct ZoneBox {
    pub zone: String,
    /// The id of the rigid frame in whose axes `min` and `max` are; `None` for
    /// the level.
    pub frame: Option<String>,
    /// From the axes of `min` and `max` to the world's.
    pub to_world: DMat4,
    /// A zone's part has no end on some sides: it is cut off here a little past
    /// what the level and the cuts take up.
    pub min: [f64; 3],
    pub max: [f64; 3],
}

/// What [`view`] finds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ZoneView {
    /// The zones of the map, by name.
    pub zones: Vec<String>,
    pub boxes: Vec<ZoneBox>,
    /// Why some frames are left out, a line each.
    pub problems: Vec<String>,
}

/// Lay `map` over `world`, which holds the whole level.
pub fn view(map: &ZoneMap, world: &World) -> ZoneView {
    let grounds = Grounds::new(world, map);
    let mut seen = ZoneView {
        zones: map.zones().map(|zone| map.name(zone).to_owned()).collect(),
        ..ZoneView::default()
    };
    if let Err(error) = map.settle(&|id| grounds.round(id)) {
        seen.problems.push(error.to_string());
    }
    for ground in map.grounds() {
        let frame = match ground {
            Ground::Level => None,
            Ground::Frame(at) => Some(map.frames()[at].id().to_owned()),
        };
        let to_world = match &frame {
            None => DMat4::IDENTITY,
            Some(id) => {
                let pose = grounds
                    .object_of(ground)
                    .and_then(|object| frames::world_pose_of(world, object));
                let Some(pose) = pose else {
                    seen.problems
                        .push(format!("`{id}` is no rigid frame of this level"));
                    continue;
                };
                DMat4::from_rotation_translation(pose.pose.rotation, pose.pose.position)
            }
        };
        let areas: Vec<_> = map
            .zones()
            .map(|zone| (zone, map.area_on(ground, zone)))
            .filter(|(_, area)| (0..3).all(|axis| area.least[axis] < area.greatest[axis]))
            .collect();
        // What gives each axis its size: the cuts, and what is there.
        let mut reach = [(f64::INFINITY, f64::NEG_INFINITY); 3];
        let mut take = |axis: usize, at: f64| {
            if at.is_finite() {
                reach[axis] = (reach[axis].0.min(at), reach[axis].1.max(at));
            }
        };
        for (_, area) in &areas {
            for axis in 0..3 {
                take(axis, area.least[axis]);
                take(axis, area.greatest[axis]);
            }
        }
        match (&frame, frame.as_deref().and_then(|id| grounds.round(id))) {
            (None, _) => {
                for (_, transform) in world.query::<&Transform>() {
                    let at = transform.load().position;
                    (0..3).for_each(|axis| take(axis, at[axis]));
                }
            }
            (Some(_), Some(round)) => {
                let out = DVec3::splat(round.radius * 1.25);
                let middle = DVec3::from_array(round.middle);
                for corner in [middle - out, middle + out] {
                    (0..3).for_each(|axis| take(axis, corner[axis]));
                }
            }
            (Some(_), None) => {}
        }
        let reach = reach.map(|(low, high)| {
            if low <= high {
                (low - PAST, high + PAST)
            } else {
                (-UNSIZED, UNSIZED)
            }
        });
        for (zone, area) in areas {
            seen.boxes.push(ZoneBox {
                zone: map.name(zone).to_owned(),
                frame: frame.clone(),
                to_world,
                min: std::array::from_fn(|axis| area.least[axis].max(reach[axis].0)),
                max: std::array::from_fn(|axis| area.greatest[axis].min(reach[axis].1)),
            });
        }
    }
    seen
}

#[cfg(test)]
mod tests {
    use engine_backend::scene::{SceneWorldExt as _, SpawnObject, TransformValue};

    use super::*;

    fn boxes(map: &str) -> ZoneView {
        view(&ZoneMap::read(map).expect("a map"), &World::new())
    }

    #[test]
    fn cuts_across_two_axes_make_boxes_that_meet_at_them() {
        let seen = boxes(
            r#"{"zones": {"west": "a:1", "north": "a:2", "south": "a:3"},
                "ground": {"x": 0, "below": "west",
                           "above": {"z": 512, "below": "north", "above": "south"}}}"#,
        );
        assert_eq!(seen.zones, ["north", "south", "west"]);
        assert!(seen.problems.is_empty());
        let of = |zone: &str| seen.boxes.iter().find(|it| it.zone == zone).unwrap();
        assert_eq!(of("west").max[0], 0.0);
        assert_eq!(of("north").min[0], 0.0);
        assert_eq!(of("north").max[2], 512.0);
        assert_eq!(of("south").min[2], 512.0);
        // Ends where there is none: past the last cut, and at a guess on y.
        assert_eq!(of("west").min[0], -PAST);
        assert_eq!(of("south").max[2], 512.0 + PAST);
        assert_eq!((of("west").min[1], of("west").max[1]), (-UNSIZED, UNSIZED));
    }

    #[test]
    fn a_frame_that_the_level_has_not_is_said() {
        let seen = boxes(
            r#"{"zones": {"west": "a:1", "east": "a:2"},
                "ground": {"x": 0, "below": "west", "above": "east"},
                "frames": {"moon": {"ground": {"y": 0, "below": "west", "above": "east"}}}}"#,
        );
        assert_eq!(seen.boxes.len(), 2, "the level's");
        assert_eq!(seen.problems, ["`moon` is no rigid frame of this level"]);
    }

    #[test]
    fn a_frame_has_its_boxes_where_it_is() {
        let mut world = World::new();
        let ship = SpawnObject::new("Ship").with_transform(TransformValue {
            position: [10_000.0, 0.0, 0.0],
            ..TransformValue::default()
        });
        let ship = world.spawn_object(ship).expect("spawns");
        frames::make_frame(&mut world, ship).expect("a frame");
        let id = world.stable_id_of(ship).expect("an id").to_owned();
        let map = format!(
            r#"{{"zones": {{"west": "a:1", "east": "a:2"}},
                 "ground": {{"x": 0, "below": "west", "above": "east"}},
                 "frames": {{"{id}": {{"ground": {{"y": 0, "below": "west", "above": "east"}}}}}}}}"#
        );
        let seen = view(&ZoneMap::read(&map).expect("a map"), &world);
        assert!(seen.problems.is_empty(), "{:?}", seen.problems);
        let of_ship: Vec<_> = seen.boxes.iter().filter(|it| it.frame.is_some()).collect();
        assert_eq!(of_ship.len(), 2);
        // In the frame's own axes, cut across the other one than the level.
        // By name: `east` is above the cut and `west` below it.
        assert_eq!((of_ship[1].max[1], of_ship[0].min[1]), (0.0, 0.0));
        let moved = DVec3::new(10_000.0, 0.0, 0.0);
        assert_eq!(of_ship[0].to_world.transform_point3(DVec3::ZERO), moved);
    }
}
