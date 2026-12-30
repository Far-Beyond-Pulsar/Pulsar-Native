//! The zones of a world whose borders change while it is played: which part of
//! the ground each has now, and where its server is.
//!
//! One server, the **director**, decides about it and tells the others; it
//! alone changes it, and keeps it (`super::director`). The others make a
//! [`ZoneMap`] of what they were told last. Nothing breaks when two of them
//! have different ones for a while: a thing that is sent to the wrong zone is
//! in that one, and goes on from there.
//!
//! A zone is known by its **number**, for good. It has a store of its own,
//! which knows of every other zone how far they are with each other
//! (`super::moves`), so a zone is never deleted. One that is not needed gives
//! its ground away, sends off all it has, and rests until the next split.
//!
//! The first zone, [`FIRST`], begins with all the level has. It takes in who is
//! new, whatever its ground, and always has some.

use serde::{Deserialize, Serialize};

use super::map::{usual_border, Area, Changing, Tree, DEEPEST, FIRST};
use super::{MapError, Zone, ZoneMap, MAX_ZONES};

/// How a zone is called in the ground of a directory, and in the stores.
pub(crate) fn name_of(zone: Zone) -> String {
    format!("zone-{}", zone.0)
}

fn number_of(name: &str) -> Option<Zone> {
    name.strip_prefix("zone-")?.parse().ok().map(Zone)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum State {
    /// It has a part of the ground.
    Has,
    /// It has a server and no ground: it waits for some, or gave it away and
    /// may have things yet.
    Bare,
    /// It has nothing, and needs no server.
    #[default]
    Rests,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Slot {
    state: State,
    /// Where its server listens for the others; empty when it has none.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    address: String,
}

/// See the module doc.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Directory {
    /// Which world it is.
    world: String,
    /// Counts the changes.
    version: u64,
    #[serde(default = "usual_border")]
    border: f64,
    ground: Tree,
    /// By their numbers.
    zones: Vec<Slot>,
}

/// Which side of a cut, along the axis it is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Half {
    Below,
    Above,
}

/// A line through a zone, along which it could be split.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Line {
    /// Across x, and not across z.
    pub x: bool,
    pub at: f64,
    /// The half that goes to the other zone.
    pub goes: Half,
}

/// The axis of a [`Line`]. Ground is wide along x and z, so a zone is never split
/// by height.
fn axis_of(x: bool) -> usize {
    if x {
        0
    } else {
        2
    }
}

/// Where a zone that has `area` may be split across x, or z: a part that is less
/// wide than two borders is all copies.
pub(crate) fn may_cut(area: &Area, x: bool, border: f64) -> std::ops::Range<f64> {
    let (axis, wide) = (axis_of(x), (2.0 * border).max(1.0));
    area.least[axis] + wide..area.greatest[axis] - wide
}

impl Directory {
    /// A new world, called `world`: one zone has it all.
    pub fn new(world: String, border: f64) -> Self {
        Self {
            world,
            version: 1,
            border,
            ground: Tree::Zone(name_of(FIRST)),
            zones: vec![Slot {
                state: State::Has,
                address: String::new(),
            }],
        }
    }

    pub fn read(text: &str) -> Result<Self, MapError> {
        let read: Self =
            serde_json::from_str(text).map_err(|error| MapError::Unreadable(error.to_string()))?;
        if read.zones.len() > MAX_ZONES {
            return Err(MapError::TooMany);
        }
        // Whatever is wrong with it.
        read.map()?;
        Ok(read)
    }

    pub fn write(&self) -> String {
        // It has only text and numbers.
        serde_json::to_string(self).unwrap_or_default()
    }

    pub fn map(&self) -> Result<ZoneMap, MapError> {
        let zones = self.zones.iter().enumerate();
        let zones =
            zones.map(|(number, slot)| (name_of(Zone(number as u16)), slot.address.clone()));
        let changing = Changing {
            world: self.world.clone(),
            version: self.version,
        };
        ZoneMap::of(
            zones.collect(),
            self.ground.clone(),
            self.border,
            Some(changing),
        )
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    /// Servers see `border` metres across an edge.
    pub fn set_border(&mut self, border: f64) {
        if self.border != border {
            self.border = border;
            self.version += 1;
        }
    }

    /// Every zone there ever was, by its number.
    pub fn zones(&self) -> impl Iterator<Item = (Zone, State)> + '_ {
        let zones = self.zones.iter().enumerate();
        zones.map(|(number, slot)| (Zone(number as u16), slot.state))
    }

    pub fn state(&self, zone: Zone) -> State {
        let slot = self.zones.get(usize::from(zone.0));
        slot.map_or(State::Rests, |slot| slot.state)
    }

    /// The server of `zone` is at `address` now; empty: it has none.
    pub fn set_address(&mut self, zone: Zone, address: &str) {
        if let Some(slot) = self.zones.get_mut(usize::from(zone.0)) {
            if slot.address != address {
                slot.address = address.to_owned();
                self.version += 1;
            }
        }
    }

    /// Wake one that rests, or a new one. `None`: there are too many.
    pub fn wake(&mut self) -> Option<Zone> {
        let rests = self.zones().find(|(_, state)| *state == State::Rests);
        let other = match rests {
            Some((other, _)) => other,
            None if self.zones.len() < MAX_ZONES => Zone(self.zones.len() as u16),
            None => return None,
        };
        let number = usize::from(other.0);
        self.zones
            .resize(self.zones.len().max(number + 1), Slot::default());
        self.zones[number].state = State::Bare;
        self.version += 1;
        Some(other)
    }

    /// Give one half of `zone` to `other`, which is [awake](Self::wake) and has
    /// no ground. Not when `zone` has none there, or there are too many cuts.
    pub fn split(&mut self, zone: Zone, line: Line, other: Zone) -> bool {
        let Some(area) = self.area(zone).filter(|_| self.state(other) == State::Bare) else {
            return false;
        };
        if !may_cut(&area, line.x, self.border).contains(&line.at) {
            return false;
        }
        let name = name_of(zone);
        let (below, above) = match line.goes {
            Half::Below => (name_of(other), name.clone()),
            Half::Above => (name.clone(), name_of(other)),
        };
        let axis = axis_of(line.x);
        let cut = Tree::cut(axis, line.at, Tree::Zone(below), Tree::Zone(above));
        if !self.ground.put(&name, cut, DEEPEST - 1) {
            return false;
        }
        self.zones[usize::from(other.0)].state = State::Has;
        self.version += 1;
        true
    }

    /// Who gets the ground of each zone if it gives it away: the ones on the
    /// other side of its last cut that touch it, which reach as far as it did
    /// then. The first zone never does.
    pub fn takers(&self) -> Vec<(Zone, Vec<Zone>)> {
        let mut takers = Vec::new();
        let Ok(map) = self.map() else {
            return takers;
        };
        self.ground.each(&mut |zone, others| {
            let area = map.area(zone);
            let mut touch = Vec::new();
            others.each_zone(&mut |other| {
                if map.area(other).gap(&area) == 0.0 {
                    touch.push(other);
                }
            });
            takers.push((zone, touch));
        });
        takers.retain(|(zone, _)| *zone != FIRST);
        takers
    }

    /// `zone` gives its ground to its [takers](Self::takers). It has what it
    /// has until it is [let rest](Self::let_rest).
    pub fn give_away(&mut self, zone: Zone) -> bool {
        if zone == FIRST || !self.ground.take_out(&name_of(zone)) {
            return false;
        }
        self.zones[usize::from(zone.0)].state = State::Bare;
        self.version += 1;
        true
    }

    /// `zone` has nothing any more, and nothing is on its way to it.
    pub fn let_rest(&mut self, zone: Zone) {
        if self.state(zone) == State::Bare {
            self.zones[usize::from(zone.0)] = Slot::default();
            self.version += 1;
        }
    }

    pub fn area(&self, zone: Zone) -> Option<Area> {
        let map = self.map().ok()?;
        map.has_ground(zone).then(|| map.area(zone))
    }
}

impl Tree {
    /// Put `new` where the zone `name` is, no deeper than `deeper` cuts.
    fn put(&mut self, name: &str, new: Self, deeper: usize) -> bool {
        match self {
            Self::Zone(zone) if zone == name && deeper > 0 => {
                *self = new;
                true
            }
            Self::Cut(cut) if deeper > 0 => {
                let cut = &mut **cut;
                cut.below.put(name, new.clone(), deeper - 1) || cut.above.put(name, new, deeper - 1)
            }
            _ => false,
        }
    }

    /// Every zone that a cut divides from others, and those.
    fn each(&self, on: &mut impl FnMut(Zone, &Self)) {
        let Self::Cut(cut) = self else {
            return;
        };
        for (one, others) in [(&cut.below, &cut.above), (&cut.above, &cut.below)] {
            match one {
                Self::Zone(name) => number_of(name).into_iter().for_each(|it| on(it, others)),
                Self::Cut(_) => one.each(on),
            }
        }
    }

    fn each_zone(&self, on: &mut impl FnMut(Zone)) {
        match self {
            Self::Zone(name) => number_of(name).into_iter().for_each(on),
            Self::Cut(cut) => {
                cut.below.each_zone(on);
                cut.above.each_zone(on);
            }
        }
    }

    /// Give the ground of the zone `name` to what is on the other side of the
    /// cut that made it.
    fn take_out(&mut self, name: &str) -> bool {
        let Self::Cut(cut) = self else {
            return false;
        };
        let cut = &mut **cut;
        let is = |ground: &Self| matches!(ground, Self::Zone(zone) if zone == name);
        let left = match (is(&cut.below), is(&cut.above)) {
            (true, _) => &cut.above,
            (_, true) => &cut.below,
            _ => return cut.below.take_out(name) || cut.above.take_out(name),
        };
        *self = left.clone();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn across(x: bool, at: f64, goes: Half) -> Line {
        Line { x, at, goes }
    }

    fn split(directory: &mut Directory, zone: Zone, line: Line) -> Option<Zone> {
        let other = directory.wake()?;
        let split = directory.split(zone, line, other);
        if !split {
            directory.let_rest(other);
        }
        split.then_some(other)
    }

    #[test]
    fn the_ground_is_split_and_joined() {
        let mut directory = Directory::new("w".into(), 2.0);
        let at = |directory: &Directory, x: f64, z: f64| directory.map().unwrap().at([x, 0.0, z]).0;
        assert_eq!(at(&directory, 1e9, -3.0), 0);
        let east = split(&mut directory, FIRST, across(true, 10.0, Half::Above));
        assert_eq!(east, Some(Zone(1)));
        let south = split(&mut directory, Zone(1), across(false, 0.0, Half::Below));
        assert_eq!(south, Some(Zone(2)));
        assert_eq!(
            [(9.0, 0.0), (10.0, 0.0), (10.0, -1.0)].map(|(x, z)| at(&directory, x, z)),
            [0, 1, 2]
        );
        // Outside of it, or on its edge.
        assert_eq!(
            split(&mut directory, FIRST, across(true, 10.0, Half::Above)),
            None
        );
        assert_eq!(
            split(&mut directory, FIRST, across(true, f64::NAN, Half::Above)),
            None
        );
        // One gives its ground to those that a cut divided from it.
        let one = |zone, takers: &[Zone]| (zone, takers.to_vec());
        assert_eq!(
            directory.takers(),
            [one(Zone(2), &[Zone(1)]), one(Zone(1), &[Zone(2)])]
        );
        assert!(!directory.give_away(FIRST), "it always has ground");
        let mut other = directory.clone();
        let west = split(&mut other, FIRST, across(false, 9.0, Half::Above));
        assert_eq!(west, Some(Zone(3)));
        let north = split(&mut other, Zone(1), across(false, 20.0, Half::Above));
        assert_eq!(north, Some(Zone(4)));
        assert!(other.give_away(Zone(3)));
        assert_eq!(at(&other, 0.0, 10.0), 0);
        assert!(directory.give_away(Zone(2)));
        assert_eq!(at(&directory, 10.0, -1.0), 1);
        assert_eq!(directory.takers(), [one(Zone(1), &[FIRST])]);

        // It is no other's until it has nothing.
        let map = directory.map().unwrap();
        assert!(!map.has_ground(Zone(2)));
        assert!(map.area(Zone(2)).distance([0.0; 3]) > 1e300);
        assert!(map.area(Zone(2)).gap(&map.area(FIRST)) > 1e300);
        let line = across(true, 0.0, Half::Below);
        assert_eq!(split(&mut directory.clone(), FIRST, line), Some(Zone(3)));
        directory.let_rest(Zone(2));
        assert_eq!(split(&mut directory, FIRST, line), Some(Zone(2)));
        assert_eq!(at(&directory, -1.0, 0.0), 2);

        let read = Directory::read(&directory.write()).unwrap();
        assert_eq!(read, directory);
        assert_eq!(read.map().unwrap().version(), directory.version());
    }

    /// As the store of a world has it that was split before cuts could be across y.
    #[test]
    fn a_stored_world_is_read_and_written_as_it_was() {
        let stored = r#"{"world":"w","version":7,"border":50.0,"ground":{"x":-120.5,"below":{"z":300.0,"below":"zone-2","above":"zone-1"},"above":"zone-0"},"zones":[{"state":"has","address":"10.0.0.1:7790"},{"state":"has"},{"state":"has"},{"state":"rests"}]}"#;
        let directory = Directory::read(stored).unwrap();
        assert_eq!(directory.write(), stored);
        let map = directory.map().unwrap();
        let at = |x, z| map.at([x, 5000.0, z]).0;
        assert_eq!(
            [at(-120.5, 0.0), at(-121.0, 300.0), at(-121.0, 0.0)],
            [0, 1, 2]
        );
    }

    #[test]
    fn there_is_an_end_to_splitting() {
        let mut directory = Directory::new("w".into(), 0.0);
        let mut at = 1e9;
        // Always the same corner: as deep as a map may be.
        while split(&mut directory, FIRST, across(true, at, Half::Above)).is_some() {
            at /= 1.1;
        }
        let has = directory.zones().filter(|(_, state)| *state == State::Has);
        assert_eq!(has.count(), DEEPEST);
        assert!(Directory::read(&directory.write()).is_ok());
    }
}
