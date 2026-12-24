//! Which part of the world each zone has.
//!
//! The ground (x and z) is cut in two, and each part again, until every part
//! is a zone's. So every place is in exactly one zone, however far out, and
//! no list of areas can overlap or leave a gap.
//!
//! As a file (`--zones FILE`), here with three zones:
//!
//! ```json
//! {
//!   "zones": {
//!     "west": "10.0.0.1:7790",
//!     "north": "10.0.0.2:7790",
//!     "south": "10.0.0.2:7791"
//!   },
//!   "ground": { "x": 0, "below": "west",
//!               "above": { "z": 500, "below": "north", "above": "south" } }
//! }
//! ```
//!
//! Each zone is named with the address its server listens on for the other
//! servers. `"x": 0` cuts at x = 0 m: `below` has what is less.
//!
//! `"border": 80` beside them says how far across its edge each zone knows what
//! stands there, in metres; 50 if it is left out.
//!
//! A map of this kind stays as it is while the world is played. One whose
//! borders change is made anew by the world's director
//! ([`super::directory`]).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Most zones of one world: a zone's number is in the ids of what it makes.
pub const MAX_ZONES: usize = 1024;

/// How deep the ground may be cut.
pub(super) const DEEPEST: usize = 64;

/// A zone of a [`ZoneMap`], by its place in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Zone(pub(crate) u16);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum Ground {
    Zone(String),
    Cut(Box<Cut>),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Cut {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub z: Option<f64>,
    pub below: Ground,
    pub above: Ground,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    zones: BTreeMap<String, String>,
    ground: Ground,
    #[serde(default = "usual_border")]
    border: f64,
}

/// [`ZoneMap::border`] of a map that does not say.
pub(super) fn usual_border() -> f64 {
    50.0
}

/// Why a map is none.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum MapError {
    #[error("not a map of zones: {0}")]
    Unreadable(String),
    #[error("a cut is at `x` or at `z`, and at a number")]
    Cut,
    #[error("the border is a number of metres, 0 or more")]
    Border,
    #[error("the zone `{0}` is not among `zones`")]
    Unknown(String),
    #[error("the zone `{0}` has more than one part of the ground")]
    Twice(String),
    #[error("the zone `{0}` has no part of the ground")]
    Nowhere(String),
    #[error("a zone's name is letters, digits, `-` and `_`, not `{0}`")]
    Name(String),
    #[error("a world has at most {MAX_ZONES} zones")]
    TooMany,
}

/// A part of the ground, x and z, in metres. It has its least and not its
/// greatest.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub least: [f64; 2],
    pub greatest: [f64; 2],
}

impl Area {
    /// The area of a zone that has no ground: every place is outside.
    const NOWHERE: Self = Self {
        least: [f64::INFINITY; 2],
        greatest: [f64::NEG_INFINITY; 2],
    };

    /// How far apart the two are.
    pub fn gap(&self, other: &Self) -> f64 {
        let [x, z] = [0, 1].map(|axis| {
            let before = other.least[axis] - self.greatest[axis];
            before.max(self.least[axis] - other.greatest[axis]).max(0.0)
        });
        x.hypot(z)
    }

    pub(super) const EVERYWHERE: Self = Self {
        least: [f64::NEG_INFINITY; 2],
        greatest: [f64::INFINITY; 2],
    };

    /// How far `place` is outside; 0 in it.
    pub fn distance(&self, place: [f64; 3]) -> f64 {
        let [x, z] = [(0, place[0]), (1, place[2])].map(|(axis, at)| {
            (self.least[axis] - at)
                .max(at - self.greatest[axis])
                .max(0.0)
        });
        x.hypot(z)
    }
}

/// The zones of a world; see the module doc.
#[derive(Clone, Debug, PartialEq)]
pub struct ZoneMap {
    /// By the zones' numbers.
    names: Vec<String>,
    /// Empty where there is no server.
    addresses: Vec<String>,
    areas: Vec<Area>,
    ground: Ground,
    /// The same as `ground`, to look a place up; the last is the whole.
    cuts: Vec<Division>,
    border: f64,
    /// Of a world whose borders change.
    changing: Option<Changing>,
}

/// One cut of the ground, or none of it: the whole is one zone's.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Division {
    axis: usize,
    at: f64,
    below: Side,
    above: Side,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Side {
    Zone(Zone),
    Cut(usize),
}

/// What a map has besides that is one of many, one after the other.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Changing {
    /// Which world it is.
    pub world: String,
    /// Counts the maps of this world.
    pub version: u64,
}

/// The zone that a world with borders that change begins with. It has all that
/// the level begins with, and takes in who is new.
pub(crate) const FIRST: Zone = Zone(0);

impl ZoneMap {
    /// Read a map from the text of its file.
    pub fn read(text: &str) -> Result<Self, MapError> {
        let File {
            zones,
            ground,
            border,
        } = serde_json::from_str(text).map_err(|error| MapError::Unreadable(error.to_string()))?;
        if !border.is_finite() || border < 0.0 {
            return Err(MapError::Border);
        }
        if zones.len() > MAX_ZONES {
            return Err(MapError::TooMany);
        }
        let usual = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
        if let Some(name) = zones
            .keys()
            .find(|name| name.is_empty() || !name.chars().all(usual))
        {
            return Err(MapError::Name(name.clone()));
        }
        let mut areas: BTreeMap<&str, Area> = BTreeMap::new();
        share_out(&ground, Area::EVERYWHERE, DEEPEST, &mut areas)?;
        if let Some(name) = areas.keys().find(|name| !zones.contains_key(**name)) {
            return Err(MapError::Unknown((*name).to_owned()));
        }
        if let Some(name) = zones.keys().find(|name| !areas.contains_key(name.as_str())) {
            return Err(MapError::Nowhere(name.clone()));
        }
        Self::of(zones.into_iter().collect(), ground, border, None)
    }

    /// The map of `zones`, each with its name and its server's address, in the
    /// order of their numbers. One that has no part of `ground` has none.
    pub(super) fn of(
        zones: Vec<(String, String)>,
        ground: Ground,
        border: f64,
        changing: Option<Changing>,
    ) -> Result<Self, MapError> {
        let mut parts: BTreeMap<&str, Area> = BTreeMap::new();
        share_out(&ground, Area::EVERYWHERE, DEEPEST, &mut parts)?;
        let numbers: BTreeMap<&str, Zone> = (zones.iter().enumerate())
            .map(|(number, (name, _))| (name.as_str(), Zone(number as u16)))
            .collect();
        let area = |(name, _): &(String, String)| parts.get(name.as_str()).copied();
        let areas = zones.iter().map(|zone| area(zone).unwrap_or(Area::NOWHERE));
        let areas = areas.collect();
        let mut cuts = Vec::new();
        divide(&ground, &numbers, &mut cuts)?;
        let (names, addresses) = zones.into_iter().unzip();
        Ok(Self {
            names,
            addresses,
            areas,
            ground,
            cuts,
            border,
            changing,
        })
    }

    /// What two servers must agree on, as text: who has which ground, or whose
    /// borders these are if they change. Where their servers are may change.
    pub(crate) fn identity(&self) -> String {
        match &self.changing {
            Some(changing) => format!("world {}", changing.world),
            None => serde_json::to_string(&self.ground).unwrap_or_default(),
        }
    }

    /// Which of the maps of a world with borders that change; 0 if they do not.
    pub(crate) fn version(&self) -> u64 {
        self.changing
            .as_ref()
            .map_or(0, |changing| changing.version)
    }

    /// The zone that has what the level has at `place` when the world begins.
    /// It is the same however the borders change. The one of the level's start
    /// takes in who is new.
    pub(crate) fn begins_with(&self, place: [f64; 3]) -> Zone {
        match self.changing {
            Some(_) => FIRST,
            None => self.at(place),
        }
    }

    /// Whether `zone` gave its ground away, or waits for some: it is to have
    /// nothing then.
    pub(crate) fn is_bare(&self, zone: Zone) -> bool {
        self.changing.is_some() && !self.has_ground(zone)
    }

    /// Whether there is nothing of `zone`: it has no ground and no server.
    pub(crate) fn rests(&self, zone: Zone) -> bool {
        self.is_bare(zone) && self.address(zone).is_empty()
    }

    /// Whether `zone` has a part of the ground.
    pub(crate) fn has_ground(&self, zone: Zone) -> bool {
        self.area(zone) != Area::NOWHERE
    }

    pub fn zones(&self) -> impl Iterator<Item = Zone> + '_ {
        (0..self.names.len()).map(|at| Zone(at as u16))
    }

    pub fn named(&self, name: &str) -> Option<Zone> {
        let at = self.names.iter().position(|known| known == name);
        at.map(|at| Zone(at as u16))
    }

    pub fn name(&self, zone: Zone) -> &str {
        &self.names[usize::from(zone.0)]
    }

    /// Where the server of `zone` listens for the other servers.
    pub fn address(&self, zone: Zone) -> &str {
        &self.addresses[usize::from(zone.0)]
    }

    /// How far across its edge a zone knows what stands there, in metres.
    pub fn border(&self) -> f64 {
        self.border
    }

    /// The ground of `zone`; one that has none is outside of everything.
    pub fn area(&self, zone: Zone) -> Area {
        let area = self.areas.get(usize::from(zone.0));
        area.copied().unwrap_or(Area::NOWHERE)
    }

    /// Whose `place` is.
    pub fn at(&self, place: [f64; 3]) -> Zone {
        let mut side = Side::Cut(self.cuts.len() - 1);
        loop {
            match side {
                Side::Zone(zone) => return zone,
                Side::Cut(cut) => {
                    let cut = &self.cuts[cut];
                    let below = place[cut.axis] < cut.at;
                    side = if below { cut.below } else { cut.above };
                }
            }
        }
    }
}

/// Put `ground` into `cuts`, its parts first.
fn divide(
    ground: &Ground,
    numbers: &BTreeMap<&str, Zone>,
    cuts: &mut Vec<Division>,
) -> Result<Side, MapError> {
    let (axis, at, below, above) = match ground {
        Ground::Zone(name) => {
            let zone = numbers.get(name.as_str()).copied();
            let zone = Side::Zone(zone.ok_or_else(|| MapError::Unknown(name.clone()))?);
            (0, 0.0, zone, zone)
        }
        Ground::Cut(cut) => {
            let below = divide(&cut.below, numbers, cuts)?;
            let above = divide(&cut.above, numbers, cuts)?;
            match (cut.x, cut.z) {
                (Some(x), None) => (0, x, below, above),
                (None, Some(z)) => (2, z, below, above),
                _ => return Err(MapError::Cut),
            }
        }
    };
    cuts.push(Division {
        axis,
        at,
        below,
        above,
    });
    Ok(Side::Cut(cuts.len() - 1))
}

/// Give every zone in `ground` its part of `area`.
pub(super) fn share_out<'g>(
    ground: &'g Ground,
    area: Area,
    deeper: usize,
    areas: &mut BTreeMap<&'g str, Area>,
) -> Result<(), MapError> {
    match ground {
        Ground::Zone(name) => match areas.insert(name, area) {
            Some(_) => Err(MapError::Twice(name.clone())),
            None => Ok(()),
        },
        Ground::Cut(cut) => {
            let (axis, at) = match (cut.x, cut.z) {
                (Some(x), None) => (0, x),
                (None, Some(z)) => (1, z),
                _ => return Err(MapError::Cut),
            };
            if !at.is_finite() || deeper == 0 {
                return Err(MapError::Cut);
            }
            let (mut below, mut above) = (area, area);
            below.greatest[axis] = below.greatest[axis].min(at);
            above.least[axis] = above.least[axis].max(at);
            share_out(&cut.below, below, deeper - 1, areas)?;
            share_out(&cut.above, above, deeper - 1, areas)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const THREE: &str = r#"{
        "zones": { "west": "a:1", "north": "b:1", "south": "b:2" },
        "ground": { "x": 0, "below": "west",
                    "above": { "z": 500, "below": "north", "above": "south" } }
    }"#;

    fn at(map: &ZoneMap, x: f64, z: f64) -> &str {
        map.name(map.at([x, 7.0, z]))
    }

    #[test]
    fn every_place_is_in_one_zone() {
        let map = ZoneMap::read(THREE).unwrap();
        assert_eq!(at(&map, -0.01, 900.0), "west");
        assert_eq!(at(&map, 0.0, 499.0), "north");
        assert_eq!(at(&map, 1e12, 500.0), "south");
        for x in -20..20 {
            for z in -20..20 {
                let place = [f64::from(x) * 100.0, 0.0, f64::from(z) * 100.0];
                let zone = map.at(place);
                assert_eq!(map.area(zone).distance(place), 0.0);
                let near = map.zones().filter(|z| map.area(*z).distance(place) == 0.0);
                assert!(near.count() <= 1 || place[0] == 0.0 || place[2] == 500.0);
            }
        }
        let west = map.area(map.named("west").unwrap());
        assert_eq!(west.distance([3.0, 0.0, 0.0]), 3.0);
        let south = map.area(map.named("south").unwrap());
        assert_eq!(south.distance([-3.0, 0.0, 496.0]), 5.0);
        assert_eq!(map.address(map.named("south").unwrap()), "b:2");
        // Which zones are near each other.
        assert_eq!(west.gap(&south), 0.0);
        let part = |least, greatest| Area { least, greatest };
        let here = part([0.0; 2], [10.0; 2]);
        let there = part([13.0, 14.0], [20.0, f64::INFINITY]);
        assert_eq!((here.gap(&there), there.gap(&here)), (5.0, 5.0));
        assert_eq!(map.border(), 50.0);
        let wide = THREE.replacen('{', r#"{ "border": 80,"#, 1);
        assert_eq!(ZoneMap::read(&wide).unwrap().border(), 80.0);
        let none = THREE.replacen('{', r#"{ "border": -1,"#, 1);
        assert_eq!(ZoneMap::read(&none), Err(MapError::Border));
    }

    #[test]
    fn a_map_with_a_mistake_is_refused() {
        let read = |zones: &str, ground: &str| {
            ZoneMap::read(&format!(r#"{{"zones":{zones},"ground":{ground}}}"#)).unwrap_err()
        };
        let two = r#"{"a":"","b":""}"#;
        assert_eq!(read(two, r#""a""#), MapError::Nowhere("b".into()));
        let twice = r#"{"x":1,"below":"a","above":"a"}"#;
        assert_eq!(read(two, twice), MapError::Twice("a".into()));
        let unknown = r#"{"x":1,"below":"a","above":"c"}"#;
        assert_eq!(read(two, unknown), MapError::Unknown("c".into()));
        let both = r#"{"x":1,"z":1,"below":"a","above":"b"}"#;
        assert_eq!(read(two, both), MapError::Cut);
        assert_eq!(
            read(r#"{"a/b":""}"#, r#""a/b""#),
            MapError::Name("a/b".into())
        );
        assert!(matches!(read(two, "3"), MapError::Unreadable(_)));
    }

    #[test]
    fn only_the_ground_is_what_servers_agree_on() {
        let map = ZoneMap::read(THREE).unwrap();
        let moved = ZoneMap::read(&THREE.replace("b:2", "c:2")).unwrap();
        assert_eq!(map.identity(), moved.identity());
        let other = ZoneMap::read(&THREE.replace("500", "501")).unwrap();
        assert_ne!(map.identity(), other.identity());
    }
}
