//! Spaces: groups whose contents are never rewritten when they move.
//!
//! Several things define a **space** the renderer draws a group of objects
//! through, with one matrix in the coordinate-space table instead of one row per
//! member (see `docs/public/docs/engine-dev/scene-data/frames.md`): a **rigid frame** an author makes of a
//! folder ([`RigidFrame`]), a placed sublevel, a ship or room. They are
//! different authored things with one runtime need, so none of them knows about
//! the others and none numbers the table itself:
//!
//! * Anything that defines a space **registers** a [`SpaceDefiner`] saying
//!   which objects it applies to. Registrations live in the crate that owns the
//!   component (this crate registers [`RigidFrame`]; the engine registers
//!   sublevel placements), so the scene model needs no knowledge of them.
//! * [`sync_spaces`] is the one allocator. It gives every defining object a
//!   [`SpaceSlot`] (`1..=255`; 0 is the world), takes it away when the object
//!   stops defining one, and runs each definer's normalizer. When the slots run
//!   out, they go to the frames that gain most: a rigid frame that moves takes
//!   one from a rigid frame that is still, or from a much smaller one.
//! * [`SpaceSlot`] is mirrored to the GPU as the derived
//!   [`ObjectFrame`](crate::ObjectFrame) row, so the hierarchy resolve can find
//!   the nearest space above each object.
//! * [`frame_table`] builds the table's matrices: each space's matrix in the
//!   world, composed in f64 (spaces nest, and may sit anywhere on a planet) and
//!   handed over relative to the frame's world origin as f32.
//!
//! A rigid frame is also something to be in: it has a [`FrameKey`], the same
//! everywhere ([`keys`]), and a [`FramePose`] in f64 ([`pose`]). [`record`] is
//! what saves and other machines are told of it, and [`waiting`] what they say.
//!
//! A rigid frame is authored with a prop on its object ([`FRAME_PROP`]) so it
//! survives save and load with no file-format change.

use glam::{DMat4, DVec3, Mat4};
use pulsar_scenedb::{Entity, World};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};

use crate::components::{Parent, RenderProps};
use crate::hierarchy_transform::{world_matrix_of, MAX_DEPTH};

pub mod keys;
mod members;
pub mod pose;
pub mod record;
pub mod waiting;

pub use keys::{frame_key, frame_key_of, frame_of, FrameKey, FramesRead, LEVEL_FRAME};
pub use pose::{
    convert, convert_pose, follow, frame_time, pass_time, pass_time_at_rest, pass_time_to,
    pass_time_to_at_rest, place_of, pose_at, pose_in_frame, pose_of, restart_time, set_pose,
    set_pose_in_frame, set_time, set_time_for, world_pose_of, FramePose, FrameTime, ObjectPose,
    Place,
};
pub use record::{frame_records, keep_frames, FrameRecord, KeptFrames, KeptPose};
pub use waiting::{
    forget_kept, hold_poses, let_poses_in, put_back_again, put_back_frames, set_led_pose, PoseOrder,
};

/// Spaces the table can hold. A space id travels in 8 bits of an instance's
/// flags (`helio_mesh_api::INSTANCE_COORDINATE_SPACE_*`), and slot 0 is
/// the world.
pub const MAX_SPACES: u32 = 255;

/// The object prop that marks a rigid frame in a saved scene.
pub const FRAME_PROP: &str = "rigid_frame";

/// An author made this object a rigid frame: its contents are drawn through one
/// matrix. The component is derived from the saved prop ([`FRAME_PROP`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RigidFrame;

/// The object's slot in the coordinate-space table. Assigned and removed by
/// [`sync_spaces`] for objects a [`SpaceDefiner`] claims; never authored and not
/// saved (slots are reassigned on load).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpaceSlot {
    pub slot: u32,
}

/// Something that defines spaces. Register one with `inventory::submit!` from
/// the crate that owns the component.
pub struct SpaceDefiner {
    /// For diagnostics.
    pub name: &'static str,
    /// Every object this definer makes a space of.
    pub entities: fn(&World) -> Vec<Entity>,
    /// Whether an object is already in the form the allocator expects (a
    /// read-only check, so a frame can ask whether a sync is needed without
    /// taking a write lock). `None`: always.
    pub is_normalized: Option<fn(&World, Entity) -> bool>,
    /// Put an object into that form (for example fold a sublevel placement's
    /// matrix into the object's own transform, so a space has exactly one
    /// placement). `None`: nothing to do.
    pub normalize: Option<fn(&mut World, Entity)>,
}

inventory::collect!(SpaceDefiner);

fn rigid_frames(world: &World) -> Vec<Entity> {
    world
        .query::<&RigidFrame>()
        .map(|(entity, _)| entity)
        .collect()
}

inventory::submit! {
    SpaceDefiner {
        name: "rigid frame",
        entities: rigid_frames,
        is_normalized: None,
        normalize: None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FrameError {
    #[error("the object does not exist")]
    NoSuchObject,
    #[error("the object is not a rigid frame")]
    NotAFrame,
    #[error("the frame {frame} cannot be put there: its pose has to be finite")]
    NotFinite { frame: String },
    #[error("the rigid frames {first} and {second} have the same key: give one another id")]
    SameKey { first: String, second: String },
    #[error("the pose of the frame {frame} is for another place: here it is in {above}")]
    UnderAnother { frame: String, above: String },
    #[error("the frame {frame} is led by another machine: what moved it here is undone")]
    LedElsewhere { frame: String },
    #[error("the shared clock is {behind:?} behind this game: its frames wait for it")]
    ClockBehind { behind: std::time::Duration },
    #[error("the level has no frame with the id '{id}': the pose it was kept with waits for it")]
    NotHere { id: String },
}

/// Every object any definer makes a space of, in a stable order.
pub fn defining_entities(world: &World) -> Vec<Entity> {
    let mut found: Vec<Entity> = inventory::iter::<SpaceDefiner>()
        .flat_map(|definer| (definer.entities)(world))
        .filter(|entity| world.is_alive(*entity))
        .collect();
    found.sort_by_key(|entity| entity.bits());
    found.dedup();
    found
}

/// Rigid frames that move and have no slot. Moving one without a slot rewrites
/// every member's row, so these gain most from a slot.
fn moving_without_slot<'a>(
    world: &'a World,
    defining: &'a [Entity],
) -> impl Iterator<Item = Entity> + 'a {
    defining.iter().copied().filter(|&entity| {
        world.get::<SpaceSlot>(entity).is_none() && pose::is_moving(world, entity)
    })
}

/// A moving rigid frame takes the slot of another moving one only when it has
/// more than this many times its size. Each change rewrites the members of both
/// once, so frames of like size keep what they have.
const TAKES_FROM_SMALLER: u32 = 2;

/// A slot that goes from one frame to another.
struct Takeover {
    to: Entity,
    from: Entity,
    slot: u32,
}

/// Which slots the moving rigid frames without one take, when none is free.
/// Without a slot, moving a frame rewrites every member's row, so the largest
/// ([`members`]) come first. A still frame costs nothing without its slot, so
/// those give theirs up before any moving one, the smallest first.
fn takeovers(world: &World, defining: &[Entity]) -> Vec<Takeover> {
    let mut movers: Vec<Entity> = moving_without_slot(world, defining).collect();
    if movers.is_empty() {
        return Vec::new();
    }
    let holders: Vec<(bool, Entity, u32)> = world
        .query::<&SpaceSlot>()
        .filter(|(entity, _)| world.get::<RigidFrame>(*entity).is_some())
        .map(|(entity, space)| (pose::is_moving(world, entity), entity, space.slot))
        .collect();
    let mut sizes = members::Sizes::of(world);
    movers.sort_by_cached_key(|mover| Reverse(sizes.get(*mover)));
    let mut holders: Vec<(bool, u32, Reverse<u32>, Entity)> = holders
        .into_iter()
        .map(|(moving, entity, slot)| (moving, sizes.get(entity), Reverse(slot), entity))
        .collect();
    holders.sort_unstable_by_key(|&(moving, size, slot, _)| (moving, size, slot));
    movers
        .into_iter()
        .zip(holders)
        // The movers get smaller and the holders dearer, so the first that
        // does not pay ends it.
        .map_while(|(to, (moving, size, Reverse(slot), from))| {
            let pays = !moving || sizes.get(to) > size.saturating_mul(TAKES_FROM_SMALLER);
            pays.then_some(Takeover { to, from, slot })
        })
        .collect()
}

/// Whether [`sync_spaces`] has anything to do: a defining object that can get a
/// slot, a slot on an object that no longer defines one, or a definer's object not yet
/// normalized. Read-only and cheap, so a renderer can check every frame.
pub fn needs_space_sync(world: &World) -> bool {
    let defining = defining_entities(world);
    let wanted: HashSet<Entity> = defining.iter().copied().collect();
    let has_free = world.query::<&SpaceSlot>().count() < MAX_SPACES as usize;
    if has_free
        && defining
            .iter()
            .any(|entity| world.get::<SpaceSlot>(*entity).is_none())
    {
        return true;
    }
    if !has_free && !takeovers(world, &defining).is_empty() {
        return true;
    }
    if world
        .query::<&SpaceSlot>()
        .any(|(entity, _)| !wanted.contains(&entity))
    {
        return true;
    }
    inventory::iter::<SpaceDefiner>().any(|definer| {
        definer.is_normalized.is_some_and(|is_normalized| {
            (definer.entities)(world)
                .into_iter()
                .any(|entity| world.is_alive(entity) && !is_normalized(world, entity))
        })
    })
}

/// The allocator: bring every object's [`SpaceSlot`] in line with what the
/// registered definers claim. Returns whether anything changed. Idempotent.
pub fn sync_spaces(world: &mut World) -> bool {
    let mut changed = false;
    for definer in inventory::iter::<SpaceDefiner>() {
        let Some(normalize) = definer.normalize else {
            continue;
        };
        for entity in (definer.entities)(world) {
            let normalized = definer
                .is_normalized
                .is_some_and(|is_normalized| is_normalized(world, entity));
            if world.is_alive(entity) && !normalized {
                normalize(world, entity);
                changed = true;
            }
        }
    }
    let defining = defining_entities(world);
    let wanted: HashSet<Entity> = defining.iter().copied().collect();
    let stale: Vec<Entity> = world
        .query::<&SpaceSlot>()
        .map(|(entity, _)| entity)
        .filter(|entity| !wanted.contains(entity))
        .collect();
    for entity in stale {
        world.remove::<SpaceSlot>(entity);
        changed = true;
    }
    let used: HashSet<u32> = world.query::<&SpaceSlot>().map(|(_, s)| s.slot).collect();
    let free: Vec<u32> = (1..=MAX_SPACES)
        .filter(|slot| !used.contains(slot))
        .collect();
    let mut waiting: Vec<Entity> = defining
        .iter()
        .copied()
        .filter(|entity| world.get::<SpaceSlot>(*entity).is_none())
        .collect();
    // Moving frames first; where not all get one, the largest of each first.
    if waiting.len() > free.len() && !free.is_empty() {
        let mut sizes = members::Sizes::of(world);
        waiting.sort_by_cached_key(|entity| {
            (
                !pose::is_moving(world, *entity),
                Reverse(sizes.get(*entity)),
            )
        });
    } else {
        waiting.sort_by_key(|entity| !pose::is_moving(world, *entity));
    }
    // Out of slots: the rest are drawn as ordinary groups.
    for (entity, slot) in waiting.into_iter().zip(free) {
        world.insert(entity, SpaceSlot { slot });
        changed = true;
    }
    for takeover in takeovers(world, &defining) {
        world.remove::<SpaceSlot>(takeover.from);
        world.insert(
            takeover.to,
            SpaceSlot {
                slot: takeover.slot,
            },
        );
        changed = true;
    }
    changed
}

/// Make `entity` a rigid frame. It gets a [`SpaceSlot`] while there is a free
/// one. Without, it is a frame as much as any other, and is drawn as an ordinary
/// group.
pub fn make_frame(world: &mut World, entity: Entity) -> Result<(), FrameError> {
    if !world.is_alive(entity) {
        return Err(FrameError::NoSuchObject);
    }
    if world.get::<RigidFrame>(entity).is_none() {
        world.insert(entity, RigidFrame);
    }
    sync_spaces(world);
    Ok(())
}

/// Make `entity` an ordinary object again (a sublevel placement stays a space:
/// that is its own definer's business).
pub fn clear_frame(world: &mut World, entity: Entity) {
    world.remove::<RigidFrame>(entity);
    pose::forget(world, entity);
    sync_spaces(world);
}

/// Make `entity` a rigid frame or not, keeping the saved prop in step.
pub fn set_rigid_frame(world: &mut World, entity: Entity, rigid: bool) -> Result<(), FrameError> {
    if let Some(mut props) = world.get_mut::<RenderProps>(entity) {
        if rigid {
            props
                .props
                .insert(FRAME_PROP.to_string(), serde_json::Value::Bool(true));
        } else {
            props.props.remove(FRAME_PROP);
        }
    }
    if rigid {
        make_frame(world, entity)
    } else {
        clear_frame(world, entity);
        Ok(())
    }
}

/// Whether an object with these saved props is a rigid frame.
pub fn marks_frame(props: &HashMap<String, serde_json::Value>) -> bool {
    props.get(FRAME_PROP).and_then(|v| v.as_bool()) == Some(true)
}

fn prop_marks_frame(world: &World, entity: Entity) -> bool {
    world
        .get::<RenderProps>(entity)
        .is_some_and(|props| marks_frame(&props.props))
}

/// Make `entity`'s [`RigidFrame`] match its saved prop (the prop is the
/// authored truth; the component is derived from it) and sync the slots.
pub fn apply_frame_prop(world: &mut World, entity: Entity) {
    let marked = prop_marks_frame(world, entity);
    let is = world.get::<RigidFrame>(entity).is_some();
    if marked && !is {
        world.insert(entity, RigidFrame);
    } else if !marked && is {
        world.remove::<RigidFrame>(entity);
        pose::forget(world, entity);
    }
    sync_spaces(world);
}

/// [`apply_frame_prop`] for each of `entities` (after a scene load), with one
/// slot sync at the end.
pub fn sync_frames_from_props(world: &mut World, entities: &[Entity]) {
    mark_frames_from_props(world, entities);
    sync_spaces(world);
}

/// The marking half of [`sync_frames_from_props`]: each of `entities` whose prop
/// says it is a rigid frame gets the component. No slot is allocated; a loader
/// that marks in chunks calls [`sync_spaces`] once at the end.
pub fn mark_frames_from_props(world: &mut World, entities: &[Entity]) {
    for &entity in entities {
        if prop_marks_frame(world, entity) && world.get::<RigidFrame>(entity).is_none() {
            world.insert(entity, RigidFrame);
        }
    }
}

/// The matrices of the spaces objects define: slot 0 is the identity, and each
/// space's slot holds the matrix taking its space to the world, **relative to
/// `origin`** (the frame's camera-relative world origin; `DVec3::ZERO` outside
/// such frames). Composed in f64 and rounded once. Slots with no space stay
/// identity. Spaces from other producers (portal projections) go after these
/// through the host's allocator.
pub fn frame_table(world: &World, origin: DVec3) -> Vec<Mat4> {
    let spaces: Vec<(Entity, u32)> = world
        .query::<&SpaceSlot>()
        .map(|(entity, space)| (entity, space.slot))
        .collect();
    let top = spaces.iter().map(|(_, slot)| *slot).max().unwrap_or(0) as usize;
    let mut table = vec![Mat4::IDENTITY; top + 1];
    for (entity, slot) in spaces {
        if let Some(matrix) = table_matrix(world, entity, origin) {
            table[slot as usize] = matrix.as_mat4();
        }
    }
    table
}

/// What [`frame_table`] rounds.
fn table_matrix(world: &World, space: Entity, origin: DVec3) -> Option<DMat4> {
    let mut matrix = world_matrix_of(world, space)?;
    matrix.w_axis -= origin.extend(0.0);
    Some(matrix)
}

/// The nearest space-defining object above `entity` (not `entity` itself).
pub fn frame_above(world: &World, entity: Entity) -> Option<Entity> {
    let mut at = world.get::<Parent>(entity).map(|p| p.0);
    for _ in 0..MAX_DEPTH {
        let parent = at?;
        if world.get::<SpaceSlot>(parent).is_some() {
            return Some(parent);
        }
        at = world.get::<Parent>(parent).map(|p| p.0);
    }
    None
}

/// The space id an object is drawn in: its nearest space-defining ancestor's
/// slot, or 0 (the world). The GPU resolve derives the same value.
pub fn space_of(world: &World, entity: Entity) -> u32 {
    frame_above(world, entity)
        .and_then(|frame| world.get::<SpaceSlot>(frame).map(|s| s.slot))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::{Transform, TransformValue};
    use crate::world_ext::{SceneWorldExt, SpawnObject};

    fn at(world: &mut World, parent: Option<Entity>, position: [f64; 3]) -> Entity {
        world
            .spawn_object(SpawnObject::new("o").with_parent(parent).with_transform(
                TransformValue {
                    position,
                    ..TransformValue::default()
                },
            ))
            .unwrap()
    }

    #[test]
    fn slots_are_distinct_and_reused() {
        let mut world = World::new();
        let (a, b) = (
            at(&mut world, None, [0.0; 3]),
            at(&mut world, None, [0.0; 3]),
        );
        let slot = |world: &World, owner| world.get::<SpaceSlot>(owner).unwrap().slot;
        make_frame(&mut world, a).unwrap();
        make_frame(&mut world, b).unwrap();
        assert_eq!((slot(&world, a), slot(&world, b)), (1, 2));
        make_frame(&mut world, a).unwrap();
        assert_eq!(slot(&world, a), 1, "idempotent");
        clear_frame(&mut world, a);
        let c = at(&mut world, None, [0.0; 3]);
        make_frame(&mut world, c).unwrap();
        assert_eq!(slot(&world, c), 1, "the freed slot is reused");
    }

    /// Two rooms made from one file, at one place in the world: every number of
    /// their lamps is the same, and still each question about one is answered for
    /// that one.
    #[test]
    fn the_same_numbers_in_two_spaces_are_two_places() {
        use super::pose::{convert, place_of, set_pose, FramePose, Place};
        use crate::partitions;

        let mut world = World::new();
        let rooms = ["left", "right"].map(|id| {
            let room = SpawnObject::new("room").with_id(id);
            let room = world.spawn_object(room).unwrap();
            make_frame(&mut world, room).unwrap();
            room
        });
        let lamps = rooms.map(|room| at(&mut world, Some(room), [1.0, 2.0, 3.0]));
        for (number, room) in (1..).zip(rooms) {
            partitions::assign_space(&mut world, room, number);
        }

        let places = lamps.map(|lamp| place_of(&world, lamp).unwrap());
        assert_eq!(places[0].at, places[1].at);
        assert_ne!(places[0], places[1], "in the frames they are in");
        assert_ne!(space_of(&world, lamps[0]), space_of(&world, lamps[1]));
        for (n, number) in (0..2).zip(1..) {
            assert_eq!(frame_above(&world, lamps[n]), Some(rooms[n]));
            assert_eq!(frame_of(&world, places[n].frame), Some(rooms[n]));
            assert_eq!(partitions::space_roots(&world, number), [rooms[n]]);
            let mut inside = partitions::objects_in_space(&world, number);
            inside.sort_unstable_by_key(|entity| entity.index());
            let mut expected = [rooms[n], lamps[n]];
            expected.sort_unstable_by_key(|entity| entity.index());
            assert_eq!(inside, expected);
        }

        // One goes away, and only what is in it goes along.
        let time = frame_time(&world);
        let mut there = FramePose::still_at(time);
        there.position = DVec3::new(100.0, 0.0, 0.0);
        set_pose(&mut world, rooms[1], there).unwrap();
        let same = lamps.map(|lamp| place_of(&world, lamp).unwrap());
        assert_eq!(same, places, "nothing moved in its own room");
        let seen_from_left = places.map(|place| {
            let there = convert(&world, place, places[0].frame, time).unwrap();
            assert_eq!(there.frame, places[0].frame);
            there.at
        });
        assert_eq!(seen_from_left[0], places[0].at);
        assert_eq!(seen_from_left[1], places[1].at + there.position);
        let back = Place {
            at: seen_from_left[1],
            ..places[0]
        };
        assert_eq!(
            convert(&world, back, places[1].frame, time),
            Some(places[1])
        );

        partitions::unload_space(&mut world, 1);
        assert!(!world.is_alive(lamps[0]) && world.is_alive(lamps[1]));
    }

    #[test]
    fn more_frames_than_slots_are_all_frames() {
        let mut world = World::new();
        let owners: Vec<Entity> = (0..MAX_SPACES + 5)
            .map(|_| at(&mut world, None, [1.0, 0.0, 0.0]))
            .collect();
        for &owner in &owners {
            set_rigid_frame(&mut world, owner, true).unwrap();
        }
        let has_slot = |world: &World, owner| world.get::<SpaceSlot>(owner).is_some();
        let without = |world: &World| {
            let owners = owners.iter().copied();
            owners
                .filter(|owner| !has_slot(world, *owner))
                .collect::<Vec<_>>()
        };
        let left_out = without(&world);
        assert_eq!(left_out.len(), 5);
        assert!(pose_of(&world, left_out[0]).is_some(), "still a frame");
        // The renderer asks this every frame.
        assert!(!needs_space_sync(&world));
        assert!(!sync_spaces(&mut world));

        // One is free again: the next has it, and nothing is left to do.
        let first = owners.iter().find(|owner| has_slot(&world, **owner));
        world.despawn_tree(*first.unwrap());
        assert!(needs_space_sync(&world));
        assert!(sync_spaces(&mut world));
        assert_eq!(without(&world).len(), 5, "four, and the one that is gone");
        assert!(!needs_space_sync(&world));
    }

    #[test]
    fn a_moving_frame_takes_the_slot_of_a_still_one() {
        let mut world = World::new();
        let owners: Vec<Entity> = (0..=MAX_SPACES)
            .map(|_| at(&mut world, None, [1.0, 0.0, 0.0]))
            .collect();
        for &owner in &owners {
            make_frame(&mut world, owner).unwrap();
        }
        let slot = |world: &World, owner| world.get::<SpaceSlot>(owner).map(|it| it.slot);
        let left_out = *owners
            .iter()
            .find(|owner| slot(&world, **owner).is_none())
            .unwrap();
        assert!(!needs_space_sync(&world));

        let mut pose = FramePose::still_at(frame_time(&world));
        pose.velocity = DVec3::X;
        set_pose(&mut world, left_out, pose).unwrap();
        assert!(needs_space_sync(&world));
        assert!(sync_spaces(&mut world));
        assert_eq!(slot(&world, left_out), Some(MAX_SPACES));
        let without = owners
            .iter()
            .filter(|owner| slot(&world, **owner).is_none());
        assert_eq!(without.count(), 1, "one still frame gave its slot up");
        // The one that gave it up is still, so it does not take it back.
        assert!(!needs_space_sync(&world));
        assert!(!sync_spaces(&mut world));
    }

    /// As many frames as slots, each with `parts` members, and moving if
    /// `moving`.
    fn full_table(world: &mut World, parts: usize, moving: bool) -> Vec<Entity> {
        (0..MAX_SPACES)
            .map(|_| {
                let frame = frame_with(world, parts);
                if moving {
                    start(world, frame);
                }
                frame
            })
            .collect()
    }

    fn frame_with(world: &mut World, parts: usize) -> Entity {
        let frame = at(world, None, [1.0, 0.0, 0.0]);
        for _ in 0..parts {
            at(world, Some(frame), [0.0; 3]);
        }
        make_frame(world, frame).unwrap();
        frame
    }

    fn start(world: &mut World, frame: Entity) {
        let mut pose = FramePose::still_at(frame_time(world));
        pose.velocity = DVec3::X;
        set_pose(world, frame, pose).unwrap();
        sync_spaces(world);
    }

    #[test]
    fn the_smallest_still_frame_gives_its_slot_up() {
        let mut world = World::new();
        let frames = full_table(&mut world, 1, false);
        let empty = frames[7];
        for part in world.descendants_of(Some(empty)) {
            world.despawn_tree(part);
        }
        let mover = frame_with(&mut world, 0);
        assert!(world.get::<SpaceSlot>(mover).is_none());
        start(&mut world, mover);
        assert!(world.get::<SpaceSlot>(mover).is_some());
        assert!(world.get::<SpaceSlot>(empty).is_none());
        assert!(!needs_space_sync(&world));
    }

    #[test]
    fn a_much_larger_moving_frame_takes_the_slot_of_a_moving_one() {
        let mut world = World::new();
        let frames = full_table(&mut world, 1, true);
        // Twice the size of the others: not worth changing.
        let ship = frame_with(&mut world, 3);
        start(&mut world, ship);
        assert!(world.get::<SpaceSlot>(ship).is_none());
        assert!(!needs_space_sync(&world));

        // It grows, and now it is.
        let part = at(&mut world, Some(ship), [0.0; 3]);
        assert!(needs_space_sync(&world));
        assert!(sync_spaces(&mut world));
        assert!(world.get::<SpaceSlot>(ship).is_some());
        let without = |world: &World| {
            let frames = frames.iter().copied();
            frames
                .filter(|frame| world.get::<SpaceSlot>(*frame).is_none())
                .count()
        };
        assert_eq!(without(&world), 1);
        // The one that lost its slot is too small to take another.
        assert!(!needs_space_sync(&world));
        assert!(!sync_spaces(&mut world));

        // Shrinking does not move the slot back.
        world.despawn_tree(part);
        assert!(!needs_space_sync(&world));
    }

    #[test]
    fn the_members_of_a_nested_frame_are_its_own() {
        let mut world = World::new();
        full_table(&mut world, 1, true);
        // Its many objects are all in a room that is a frame itself.
        let ship = frame_with(&mut world, 0);
        let room = at(&mut world, Some(ship), [0.0; 3]);
        for _ in 0..8 {
            at(&mut world, Some(room), [0.0; 3]);
        }
        make_frame(&mut world, room).unwrap();
        start(&mut world, ship);
        assert!(world.get::<SpaceSlot>(ship).is_none());
    }

    #[test]
    fn the_largest_waiting_frame_gets_the_freed_slot() {
        let mut world = World::new();
        let frames = full_table(&mut world, 0, false);
        let small = frame_with(&mut world, 1);
        let large = frame_with(&mut world, 5);
        world.despawn_tree(frames[0]);
        assert!(sync_spaces(&mut world));
        assert!(world.get::<SpaceSlot>(large).is_some());
        assert!(world.get::<SpaceSlot>(small).is_none());
    }

    #[test]
    fn the_table_places_spaces_relative_to_the_origin_in_f64() {
        let mut world = World::new();
        let ship = at(&mut world, None, [6_400_000.0, 0.0, 0.0]);
        let room = at(&mut world, Some(ship), [0.25, 0.0, 0.0]);
        make_frame(&mut world, ship).unwrap();
        make_frame(&mut world, room).unwrap();
        let table = frame_table(&world, DVec3::new(6_400_000.0, 0.0, 0.0));
        assert_eq!(table[0], Mat4::IDENTITY);
        assert_eq!(table[1].w_axis.truncate().to_array(), [0.0, 0.0, 0.0]);
        // A nested space composes with its parent space, still exact.
        assert_eq!(table[2].w_axis.truncate().to_array(), [0.25, 0.0, 0.0]);
    }

    #[test]
    fn an_object_is_in_the_space_of_its_nearest_definer() {
        let mut world = World::new();
        let ship = at(&mut world, None, [0.0; 3]);
        let deck = at(&mut world, Some(ship), [0.0; 3]);
        let crate_ = at(&mut world, Some(deck), [0.0; 3]);
        let loose = at(&mut world, None, [0.0; 3]);
        make_frame(&mut world, ship).unwrap();
        assert_eq!(space_of(&world, crate_), 1);
        assert_eq!(
            space_of(&world, ship),
            0,
            "a space is itself placed in its parent's space"
        );
        assert_eq!(space_of(&world, loose), 0);
        make_frame(&mut world, deck).unwrap();
        assert_eq!(space_of(&world, crate_), 2, "the nearest one wins");
    }

    #[test]
    fn the_saved_prop_round_trips() {
        let mut world = World::new();
        let ship = at(&mut world, None, [0.0; 3]);
        set_rigid_frame(&mut world, ship, true).unwrap();
        assert!(prop_marks_frame(&world, ship));
        world.remove::<RigidFrame>(ship);
        sync_frames_from_props(&mut world, &[ship]);
        assert!(
            world.get::<SpaceSlot>(ship).is_some(),
            "the prop makes it a space again"
        );
        set_rigid_frame(&mut world, ship, false).unwrap();
        assert!(!prop_marks_frame(&world, ship));
        assert!(world.get::<SpaceSlot>(ship).is_none());
    }

    // A second kind of space, registered from outside the module the way the
    // engine registers sublevel placements: it needs no knowledge of frames and
    // frames need none of it.
    #[derive(Clone, Copy)]
    struct TestPlacement {
        offset: f64,
    }

    fn placements(world: &World) -> Vec<Entity> {
        world.query::<&TestPlacement>().map(|(e, _)| e).collect()
    }

    fn placement_is_folded(world: &World, entity: Entity) -> bool {
        world
            .get::<TestPlacement>(entity)
            .is_none_or(|p| p.offset == 0.0)
    }

    fn fold_placement(world: &mut World, entity: Entity) {
        let Some(placement) = world.get::<TestPlacement>(entity).copied() else {
            return;
        };
        if let Some(mut t) = world.get_mut::<Transform>(entity) {
            t.get_mut().position[0] += placement.offset;
        }
        world.insert(entity, TestPlacement { offset: 0.0 });
    }

    inventory::submit! {
        SpaceDefiner {
            name: "test placement",
            entities: placements,
            is_normalized: Some(placement_is_folded),
            normalize: Some(fold_placement),
        }
    }

    #[test]
    fn independent_definers_share_one_allocator() {
        let mut world = World::new();
        let folder = at(&mut world, None, [0.0; 3]);
        let placed = at(&mut world, None, [10.0, 0.0, 0.0]);
        world.insert(placed, TestPlacement { offset: 5.0 });
        assert!(needs_space_sync(&world), "a placement without a slot");
        make_frame(&mut world, folder).unwrap();

        // Both got distinct slots from the one allocator; the placement was
        // normalized once (its offset folded into the object's transform).
        let slots = (
            world.get::<SpaceSlot>(folder).unwrap().slot,
            world.get::<SpaceSlot>(placed).unwrap().slot,
        );
        assert_ne!(slots.0, slots.1);
        assert_eq!(
            world.get::<Transform>(placed).unwrap().load().position[0],
            15.0
        );
        assert!(!needs_space_sync(&world));
        assert!(!sync_spaces(&mut world), "idempotent");
        assert_eq!(
            world.get::<Transform>(placed).unwrap().load().position[0],
            15.0
        );

        // Removing a definer's component takes its slot away.
        world.remove::<TestPlacement>(placed);
        assert!(needs_space_sync(&world));
        sync_spaces(&mut world);
        assert!(world.get::<SpaceSlot>(placed).is_none());
        assert!(world.get::<SpaceSlot>(folder).is_some());
    }
}
