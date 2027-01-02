//! A running level as rows of text: the cells it streams and the coordinate
//! frames in it, for the editor's Game tab and its viewport overlays.

use std::cmp::Reverse;
use std::fmt::Write as _;
use std::time::Duration;

use glam::DVec3;
use pulsar_events::DebugTable;
use pulsar_scene_model::components::Name;
use pulsar_scene_model::frames::{self, LEVEL_FRAME};
use pulsar_scene_model::SceneWorldExt as _;
use pulsar_scenedb::{Entity, World};

use super::level_streaming::{CellReason, CellReport, CellStage, LevelStreaming};

/// The most rows of a table. Its summary counts all of them.
const ROWS: usize = 64;

/// The cells that are in, that come and that go. What waits is first.
pub fn cells(streaming: &LevelStreaming) -> DebugTable {
    let reports = streaming.cell_reports();
    let count = |stages: &[CellStage]| {
        let are = reports.iter().filter(|it| stages.contains(&it.stage));
        are.count()
    };
    let waits = [
        CellStage::WaitsToRead,
        CellStage::Reading,
        CellStage::WaitsToEnter,
        CellStage::Entering,
    ];
    let waited = reports.iter().filter(|it| waits.contains(&it.stage));
    let longest = waited.map(|it| it.since).max().unwrap_or_default();
    let bytes: u64 = reports.iter().filter_map(|it| it.bytes).sum();
    let mut summary = format!(
        "{} loaded, {} on the way (longest wait {}), {} leaving, {} read",
        count(&[CellStage::Loaded]),
        count(&waits),
        seconds(longest),
        count(&[CellStage::Leaving]),
        size(bytes),
    );
    let failed = count(&[CellStage::Failed]);
    if failed > 0 {
        let _ = write!(summary, ", {failed} failed");
    }
    DebugTable {
        title: "Streaming cells".into(),
        summary,
        columns: strings([
            "Place", "State", "Kept for", "Time", "Objects", "Size", "Layer",
        ]),
        rows: reports.iter().take(ROWS).map(cell_row).collect(),
    }
}

fn cell_row(report: &CellReport) -> Vec<String> {
    let (min, max) = (report.cell.min, report.cell.max);
    let [x, y, z] = std::array::from_fn(|axis| format!("{:.0}..{:.0}", min[axis], max[axis]));
    let mut place = format!("{x}, {y}, {z}");
    if let Some(frame) = &report.cell.frame {
        let _ = write!(place, " in {frame}");
    }
    if report.scenery {
        place += " (scenery)";
    }
    let stage = match report.stage {
        CellStage::Failed => "Failed",
        CellStage::WaitsToRead => "Waits to be read",
        CellStage::Reading => "Reading",
        CellStage::WaitsToEnter => "Waits to enter",
        CellStage::HeldByLayer => "Waits for its layer",
        CellStage::Entering => "Entering",
        CellStage::Loaded => "Loaded",
        CellStage::Leaving => "Leaving",
    };
    let reason = match report.reason {
        CellReason::Body => "A moving object".into(),
        CellReason::Source(0) => "The viewer".into(),
        CellReason::Source(number) => format!("Source {number}"),
        CellReason::Asked => "A script or plugin".into(),
        CellReason::Nothing => "Nothing".into(),
    };
    vec![
        place,
        stage.into(),
        reason,
        seconds(report.since),
        report.objects.to_string(),
        report.bytes.map_or_else(|| "-".into(), size),
        report.layer.clone().unwrap_or_else(|| "-".into()),
    ]
}

/// A coordinate frame of a level, as a debug view shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameView {
    pub owner: Entity,
    pub name: String,
    /// What it is called on every machine; `None` for a space that is no rigid
    /// frame, as a placed sublevel.
    pub key: Option<frames::FrameKey>,
    /// Its number in the renderer's table of spaces, where 0 is the level. `None`
    /// when the table was full.
    pub space: Option<u32>,
    /// The space it is in, by the same number.
    pub within: u32,
    /// In the level.
    pub origin: DVec3,
    /// Its axes in the level, of length 1.
    pub axes: [DVec3; 3],
    /// Metres per second, in the level.
    pub speed: f64,
}

/// Every object that has its own coordinate space, by its number.
pub fn frame_views(world: &World) -> Vec<FrameView> {
    let mut views: Vec<_> = frames::defining_entities(world)
        .into_iter()
        .filter_map(|owner| {
            let there = frames::world_pose_of(world, owner)?;
            let turn = there.pose.rotation;
            Some(FrameView {
                owner,
                name: name_of(world, owner),
                key: frames::frame_key_of(world, owner),
                space: world.get::<frames::SpaceSlot>(owner).map(|it| it.slot),
                within: frames::space_of(world, owner),
                origin: there.pose.position,
                axes: [turn * DVec3::X, turn * DVec3::Y, turn * DVec3::Z],
                speed: there.pose.velocity.length(),
            })
        })
        .collect();
    views.sort_by_key(|view| (Reverse(view.space.is_some()), view.space));
    views
}

/// The rigid frame whose pull reaches `place`, by its object: a planet a camera
/// is at. Of several, the one that is nearest for its size, as zones choose.
pub fn frame_at_place(world: &World, place: DVec3) -> Option<Entity> {
    let near = pulsar_gravity::wells(world).into_iter().filter_map(|well| {
        let far = well.centre.distance(place) / well.reach;
        let of = if frames::frame_key_of(world, well.object).is_some() {
            Some(well.object)
        } else {
            frames::frame_above(world, well.object)
        };
        (far < 1.0).then_some((of?, far))
    });
    near.min_by(|(_, one), (_, other)| one.total_cmp(other))
        .map(|(frame, _)| frame)
}

/// [`frame_views`] as a table; `None` for a level that has only itself.
pub fn frames_of(world: &World) -> Option<DebugTable> {
    let views = frame_views(world);
    if views.is_empty() {
        return None;
    }
    let without = views.iter().filter(|view| view.space.is_none()).count();
    let mut summary = format!("{} besides the level", views.len());
    if without > 0 {
        let _ = write!(
            summary,
            ", {without} without a space: the renderer's table is full"
        );
    }
    let row = |view: &FrameView| {
        let [x, y, z] = view.origin.to_array();
        vec![
            view.name.clone(),
            view.space.map_or_else(|| "-".into(), |it| it.to_string()),
            view.within.to_string(),
            format!("{x:.2}, {y:.2}, {z:.2}"),
            format!("{:.2} m/s", view.speed),
            view.key.map_or_else(|| "-".into(), key_text),
        ]
    };
    Some(DebugTable {
        title: "Coordinate spaces".into(),
        summary,
        columns: strings(["Name", "Space", "Inside", "Origin", "Speed", "Key"]),
        rows: views.iter().take(ROWS).map(row).collect(),
    })
}

/// A frame's key as text.
pub fn key_text(key: frames::FrameKey) -> String {
    if key == LEVEL_FRAME {
        "level".into()
    } else {
        format!("{:016x}", key.0)
    }
}

fn name_of(world: &World, object: Entity) -> String {
    let name = world.get::<Name>(object).map(|name| name.0.clone());
    name.or_else(|| world.stable_id_of(object).map(str::to_owned))
        .unwrap_or_else(|| "Unnamed".into())
}

fn strings<const N: usize>(texts: [&str; N]) -> Vec<String> {
    texts.map(String::from).to_vec()
}

fn seconds(time: Duration) -> String {
    format!("{:.1} s", time.as_secs_f64())
}

fn size(bytes: u64) -> String {
    let kib = bytes as f64 / 1024.0;
    if kib < 1024.0 {
        format!("{kib:.0} KiB")
    } else {
        format!("{:.1} MiB", kib / 1024.0)
    }
}

#[cfg(test)]
mod tests {
    use pulsar_scene_model::components::{Parent, TransformValue};
    use pulsar_scene_model::frames::{make_frame, sync_spaces};
    use pulsar_scene_model::SpawnObject;

    use super::*;

    #[test]
    fn a_frame_in_a_frame_shows_where_it_is_in_the_level() {
        let mut world = World::new();
        assert_eq!(frames_of(&world), None);
        let mut object = |name: &str, position, rotation, above| {
            let object = SpawnObject::new(name)
                .with_parent(above)
                .with_transform(TransformValue {
                    position,
                    rotation,
                    ..TransformValue::default()
                });
            let object = world.spawn_object(object).unwrap();
            make_frame(&mut world, object).unwrap();
            object
        };
        let ship = object("Ship", [100.0, 0.0, 0.0], [0.0, 90.0, 0.0], None);
        let lift = object("Lift", [0.0, 2.0, 5.0], [0.0; 3], Some(ship));
        sync_spaces(&mut world);
        assert_eq!(world.get::<Parent>(lift).unwrap().0, ship);

        let views = frame_views(&world);
        let view_of = |owner| views.iter().find(|view| view.owner == owner).unwrap();
        let (ship_view, lift_view) = (view_of(ship), view_of(lift));
        assert_eq!(ship_view.within, 0);
        assert_eq!(Some(lift_view.within), ship_view.space);
        assert_ne!(lift_view.key, ship_view.key);
        // Turned a quarter, its z is along the level's x.
        let expected = ship_view.origin + DVec3::Y * 2.0 + ship_view.axes[2] * 5.0;
        assert!(lift_view.origin.distance(expected) < 1e-5);
        assert!(ship_view.axes[2].dot(DVec3::X).abs() > 0.999);

        let table = frames_of(&world).unwrap();
        assert_eq!(table.rows.len(), 2);
        assert!(table
            .rows
            .iter()
            .all(|row| row.len() == table.columns.len()));
        assert!(table.rows[0][5] != table.rows[1][5]);
    }
}
