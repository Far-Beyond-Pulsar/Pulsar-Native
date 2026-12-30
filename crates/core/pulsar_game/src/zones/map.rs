//! Which part of the world each zone has.
//!
//! The world is cut in two, and each part again, until every part is a zone's.
//! So every place is in exactly one zone, however far out, and no list of areas
//! can overlap or leave a gap.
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
//! servers. `"x": 0` cuts at x = 0 m: `below` has what is less. A cut is across
//! x, y or z; one across y divides the world by height.
//!
//! `"border": 80` beside them says how far across its edge each zone knows what
//! stands there, in metres; 50 if it is left out.
//!
//! A map of this kind stays as it is while the world is played. One whose
//! borders change is made anew by the world's director
//! ([`super::directory`]).

use std::array::from_fn;
use std::collections::BTreeMap;

use serde::Deserialize;

#[cfg(test)]
mod tests;
mod tree;

use tree::Divided;
pub(super) use tree::Tree;

/// Most zones of one world: a zone's number is in the ids of what it makes.
pub const MAX_ZONES: usize = 1024;

/// How deep the ground may be cut.
pub(super) const DEEPEST: usize = 64;

/// A zone of a [`ZoneMap`], by its place in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Zone(pub(crate) u16);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    zones: BTreeMap<String, String>,
    ground: Tree,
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
    #[error("a cut is at `x`, at `y` or at `z`, at one of them, and at a number")]
    Cut,
    #[error("there are more than {DEEPEST} cuts one in the other")]
    Deep,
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

/// A part of the world along x, y and z, in metres. It has its least and not its
/// greatest.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    pub least: [f64; 3],
    pub greatest: [f64; 3],
}

impl Area {
    /// The area of a zone that has no ground: every place is outside.
    const NOWHERE: Self = Self {
        least: [f64::INFINITY; 3],
        greatest: [f64::NEG_INFINITY; 3],
    };

    const EVERYWHERE: Self = Self {
        least: [f64::NEG_INFINITY; 3],
        greatest: [f64::INFINITY; 3],
    };

    /// What of it is below and above `at` along `axis`.
    fn cut(self, axis: usize, at: f64) -> (Self, Self) {
        let (mut below, mut above) = (self, self);
        below.greatest[axis] = below.greatest[axis].min(at);
        above.least[axis] = above.least[axis].max(at);
        (below, above)
    }

    /// How far apart the two are.
    pub fn gap(&self, other: &Self) -> f64 {
        let [x, y, z] = from_fn(|axis| {
            let before = other.least[axis] - self.greatest[axis];
            before.max(self.least[axis] - other.greatest[axis]).max(0.0)
        });
        x.hypot(z).hypot(y)
    }

    /// How far `place` is outside; 0 in it.
    pub fn distance(&self, place: [f64; 3]) -> f64 {
        let [x, y, z] = from_fn(|axis| {
            let at = place[axis];
            (self.least[axis] - at)
                .max(at - self.greatest[axis])
                .max(0.0)
        });
        x.hypot(z).hypot(y)
    }
}

/// The zones of a world; see the module doc.
#[derive(Clone, Debug, PartialEq)]
pub struct ZoneMap {
    /// By the zones' numbers.
    names: Vec<String>,
    /// Empty where there is no server.
    addresses: Vec<String>,
    ground: Divided,
    border: f64,
    /// Of a world whose borders change.
    changing: Option<Changing>,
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
        let map = Self::of(zones.into_iter().collect(), ground, border, None)?;
        let nowhere = map.zones().find(|zone| !map.has_ground(*zone));
        if let Some(zone) = nowhere {
            return Err(MapError::Nowhere(map.name(zone).to_owned()));
        }
        Ok(map)
    }

    /// The map of `zones`, each with its name and its server's address, in the
    /// order of their numbers. One that has no part of `ground` has none.
    pub(super) fn of(
        zones: Vec<(String, String)>,
        ground: Tree,
        border: f64,
        changing: Option<Changing>,
    ) -> Result<Self, MapError> {
        let names = zones.iter().map(|(name, _)| name.as_str()).enumerate();
        let numbers = names.map(|(at, name)| (name, Zone(at as u16))).collect();
        let ground = Divided::of(ground, &numbers)?;
        let (names, addresses) = zones.into_iter().unzip();
        Ok(Self {
            names,
            addresses,
            ground,
            border,
            changing,
        })
    }

    /// What two servers must agree on, as text: who has which ground, or whose
    /// borders these are if they change. Where their servers are may change.
    pub(crate) fn identity(&self) -> String {
        match &self.changing {
            Some(changing) => format!("world {}", changing.world),
            None => serde_json::to_string(&self.ground.tree).unwrap_or_default(),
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
        self.ground.has(zone)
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
        self.ground.area(zone)
    }

    /// Whose `place` is.
    pub fn at(&self, place: [f64; 3]) -> Zone {
        self.ground.at(place)
    }
}
