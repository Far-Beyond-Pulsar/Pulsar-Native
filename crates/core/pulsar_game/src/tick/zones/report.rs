//! How a zone does, for the director (`crate::zones::director`), and where it
//! could be split.

use engine_backend::scene::hierarchy_transform::world_transform_of;
use engine_backend::scene::lock::SceneLockExt as _;
use pulsar_scenedb::{Entity, World};

use crate::tick::TickLoop;
use crate::zones::directory::may_cut;
use crate::zones::says::Report;
use crate::zones::Area;

/// What a player costs a server, in objects.
const OF_A_PLAYER: u32 = 10;
/// A half with less than this share of the work is not worth a server.
const LEAST: f64 = 0.2;

/// Something that costs time, and where it is.
type Costs = ([f64; 3], u32);

impl TickLoop {
    /// How this zone does. `load`: how much of its time the server needs.
    pub(crate) fn zone_report(&self, load: f32) -> Option<Report> {
        let zoned = self.zoned.as_ref()?;
        profiling::profile_scope!("TickLoop::zone_report");
        let driver = self.scripts.as_ref();
        let driver = driver.map(|driver| driver.lock().unwrap_or_else(|p| p.into_inner()));
        let store = self.scene_store.read_traced();
        let world = &store.world;
        let mut costs: Vec<Costs> = Vec::new();
        let mut add = |object: Entity, cost: u32| {
            let place = place_of(world, object);
            costs.extend(place.map(|place| (place, cost)));
        };
        let mut players = 0;
        for (_, character) in driver.iter().flat_map(|driver| driver.characters()) {
            players += 1;
            add(character, OF_A_PLAYER);
        }
        // What it runs, and what it tells players of.
        let scripts = driver.iter().flat_map(|driver| driver.bound_instances());
        scripts.for_each(|(object, _)| add(object, 1));
        let mut objects = 0;
        for object in self.net.iter().flat_map(|net| net.told_of()) {
            objects += 1;
            add(object, 1);
        }
        drop(driver);
        let area = zoned.map.area(zoned.me);
        let line = line(&area, zoned.map.border(), &mut costs);
        let waits_for = zoned.moves.waits_for();
        let backlog = zoned.moves.backlog();
        drop(store);
        let has_only_logs = self.zone_has_only_logs() == Some(true);
        let empty = has_only_logs && self.first_has_logs();
        Some(Report {
            zone: zoned.me.0,
            version: zoned.map.version(),
            load,
            players,
            objects,
            waits_for: waits_for.into_iter().map(|zone| zone.0).collect(),
            parcels: u32::try_from(backlog.parcels).unwrap_or(u32::MAX),
            parcel_bytes: backlog.bytes as u64,
            full: u32::try_from(zoned.full.len()).unwrap_or(u32::MAX),
            unread: u32::try_from(backlog.unread).unwrap_or(u32::MAX),
            lost: backlog.lost,
            refused: zoned.wire.refused(),
            empty,
            logs_wait: has_only_logs && !empty,
            line,
        })
    }
}

fn place_of(world: &World, object: Entity) -> Option<[f64; 3]> {
    Some(world_transform_of(world, object)?.position)
}

/// Where to split `area` so that both halves have the most alike to do: across
/// x, where, and whether what is above goes. The half with less to do goes.
fn line(area: &Area, border: f64, costs: &mut [Costs]) -> Option<(bool, f64, bool)> {
    let whole: u32 = costs.iter().map(|(_, cost)| cost).sum();
    let mut best: Option<(f64, (bool, f64, bool))> = None;
    for (axis, x) in [(0, true), (2, false)] {
        let may = may_cut(area, x, border);
        if may.is_empty() {
            continue;
        }
        costs.sort_unstable_by(|(a, _), (b, _)| a[axis].total_cmp(&b[axis]));
        let mut below = 0;
        let middle = costs.iter().find(|(_, cost)| {
            below += cost;
            below * 2 >= whole
        });
        let Some((middle, _)) = middle else {
            continue;
        };
        let at = middle[axis].clamp(may.start, may.end.next_down());
        let below = costs.iter().filter(|(place, _)| place[axis] < at);
        let below: u32 = below.map(|(_, cost)| cost).sum();
        let share = f64::from(below) / f64::from(whole);
        let less = share.min(1.0 - share);
        if less >= LEAST && best.is_none_or(|(most, _)| less > most) {
            best = Some((less, (x, at, share >= 0.5)));
        }
    }
    best.map(|(_, line)| line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::zones::directory::{Directory, Half, Line};
    use crate::zones::map::FIRST;

    #[test]
    fn a_crowd_is_cut_in_two() {
        let mut directory = Directory::new("w".into(), 10.0);
        let everywhere = directory.area(FIRST).unwrap();
        // A crowd along z, and one far away.
        let mut costs: Vec<Costs> = (0..100).map(|n| ([5.0, 0.0, f64::from(n)], 1)).collect();
        costs.push(([4000.0, 0.0, 0.0], 5));
        let line_of = |area: &Area, costs: &mut [Costs]| line(area, 10.0, costs);
        let (x, at, above) = line_of(&everywhere, &mut costs).unwrap();
        // Below is what is far away too, and still a little less.
        assert!(!x && (45.0..55.0).contains(&at) && !above, "{at}");

        // Not so near an edge that a part would be all copies of the other.
        let other = directory.wake().unwrap();
        let goes = Half::Above;
        assert!(directory.split(FIRST, Line { x, at, goes }, other));
        let half = directory.area(FIRST).unwrap();
        let mut corner: Vec<Costs> = vec![([0.0, 0.0, at - 5.0], 1); 50];
        assert_eq!(line_of(&half, &mut corner), None);
        // Nobody is anywhere.
        assert_eq!(line_of(&half, &mut []), None);
        // All stand in one place: no line helps.
        let mut one = vec![([0.0, 0.0, -500.0], 1); 50];
        assert_eq!(line_of(&half, &mut one), None);
    }
}
