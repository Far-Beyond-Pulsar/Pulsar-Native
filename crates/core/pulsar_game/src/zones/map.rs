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
//! x, y or z.
//!
//! `"border": 80` beside them says how far across its edge each zone knows what
//! stands there, in metres; 50 if it is left out.
//!
//! A planet that moves can have cuts of its own, in its own coordinates, that
//! turn and fly with it:
//!
//! ```json
//! "frames": {
//!   "earth": { "share": ["west", "north"] },
//!   "moon": { "pose": "west",
//!             "ground": { "y": 0, "below": "north", "above": "south" } }
//! }
//! ```
//!
//! They are called by the ids of their objects. `share` divides one as
//! evenly as cuts at multiples of 512 m allow; `ground` is as above, at such
//! multiples too. `pose` is the zone that moves it, if that is not the one its
//! object begins in. A zone may have a part of each. No server plays
//! such a map yet, so [`ZoneMap::read`] refuses it.
//!
//! A map of this kind stays as it is while the world is played. One whose
//! borders change is made anew by the world's director
//! ([`super::directory`]).

use std::array::from_fn;
use std::collections::BTreeMap;
use std::fmt;

use serde::de::{Error as _, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

mod share;
#[cfg(test)]
mod tests;
mod tree;

use share::{FARTHEST_CUT, GRID, MOST_UNEVEN};
use tree::{Divided, Tree, AXES};

/// Most zones of one world: a zone's number is in the ids of what it makes.
pub const MAX_ZONES: usize = 1024;

/// How deep the ground may be cut.
pub(super) const DEEPEST: usize = 64;

/// A zone of a [`ZoneMap`], by its place in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Zone(pub(crate) u16);

/// The ground of a world whose borders change.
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    zones: BTreeMap<String, String>,
    ground: Tree,
    #[serde(default = "usual_border")]
    border: f64,
    #[serde(default, deserialize_with = "each_once")]
    frames: BTreeMap<String, FrameFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FrameFile {
    pose: Option<String>,
    ground: Option<Tree>,
    share: Option<Vec<String>>,
}

/// The frames of a map. One that is there twice is a mistake: the first would be
/// forgotten.
fn each_once<'de, D: Deserializer<'de>>(from: D) -> Result<BTreeMap<String, FrameFile>, D::Error> {
    struct Frames;

    impl<'de> Visitor<'de> for Frames {
        type Value = BTreeMap<String, FrameFile>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("the frames by the ids of their objects")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut frames = BTreeMap::new();
            while let Some(id) = map.next_key::<String>()? {
                if frames.contains_key(&id) {
                    let twice = format!("`{id}` is in `frames` twice");
                    return Err(A::Error::custom(twice));
                }
                frames.insert(id, map.next_value()?);
            }
            Ok(frames)
        }
    }

    from.deserialize_map(Frames)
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
    #[error("the zone `{zone}` moves `{frame}` but has no ground of its own")]
    OnlyMoves { zone: String, frame: String },
    #[error("a zone's name is letters, digits, `-` and `_`, not `{0}`")]
    Name(String),
    #[error("a world has at most {MAX_ZONES} zones")]
    TooMany,
    #[error("`{frame}` in `frames`: {why}")]
    Frame { frame: String, why: Box<MapError> },
    #[error("it needs `ground` or `share`, and not both")]
    GroundOrShare,
    #[error("a cut here is at a multiple of {GRID} m, not at {0}")]
    OffGrid(String),
    #[error(
        "{0} zones cannot share it evenly, only 1 to {most}: say with `ground` who has what",
        most = share::most()
    )]
    Share(usize),
    #[error(
        "{0} zones can share it only when its object has a `ground_radius`; 1, 2, 4 or 8 \
         need none"
    )]
    NoRadius(usize),
    #[error(
        "it is too small for {0} zones to share: a part would be narrower than {GRID} m or \
         than two borders"
    )]
    TooSmall(usize),
    #[error(
        "{0} zones cannot share it evenly enough: with cuts at multiples of {GRID} m the \
         largest part would be more than {MOST_UNEVEN} times the smallest. Take another number \
         of zones, or say with `ground` who has what"
    )]
    Uneven(usize),
    #[error("nothing is left for the zone `{0}`: a cut is outside of what it cuts")]
    Empty(String),
    #[error(
        "servers cannot share a planet yet: leave out `frames`, which names `{0}`, and the \
         planet is played by the zone it is in"
    )]
    NotYet(String),
}

/// A part of the level's space or of a frame's, in metres. It has its least and
/// not its greatest.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Area {
    /// Along x and z.
    pub least: [f64; 2],
    pub greatest: [f64; 2],
    /// The same along y.
    pub lowest: f64,
    pub highest: f64,
}

impl Area {
    /// The area of a zone that has no ground: every place is outside.
    const NOWHERE: Self = Self {
        least: [f64::INFINITY; 2],
        greatest: [f64::NEG_INFINITY; 2],
        lowest: f64::INFINITY,
        highest: f64::NEG_INFINITY,
    };

    const EVERYWHERE: Self = Self {
        least: [f64::NEG_INFINITY; 2],
        greatest: [f64::INFINITY; 2],
        lowest: f64::NEG_INFINITY,
        highest: f64::INFINITY,
    };

    /// Least and greatest along x, y and z.
    fn sides(&self) -> [(f64, f64); 3] {
        [
            (self.least[0], self.greatest[0]),
            (self.lowest, self.highest),
            (self.least[1], self.greatest[1]),
        ]
    }

    /// Whether no place is in it.
    fn is_empty(&self) -> bool {
        self.sides()
            .iter()
            .any(|(least, greatest)| least >= greatest)
    }

    /// What of it is below and above `at` along `axis`.
    fn cut(self, axis: usize, at: f64) -> (Self, Self) {
        let (mut below, mut above) = (self, self);
        let (greatest, least) = match axis {
            0 => (&mut below.greatest[0], &mut above.least[0]),
            1 => (&mut below.highest, &mut above.lowest),
            _ => (&mut below.greatest[1], &mut above.least[1]),
        };
        *greatest = (*greatest).min(at);
        *least = (*least).max(at);
        (below, above)
    }

    /// How far apart the two are, if they are in the same space.
    pub fn gap(&self, other: &Self) -> f64 {
        let (own, other) = (self.sides(), other.sides());
        let [x, y, z] = from_fn(|axis| {
            let ((least, greatest), other) = (own[axis], other[axis]);
            (other.0 - greatest).max(least - other.1).max(0.0)
        });
        x.hypot(z).hypot(y)
    }

    /// How far `place` is outside; 0 in it.
    pub fn distance(&self, place: [f64; 3]) -> f64 {
        let sides = self.sides();
        let [x, y, z] = from_fn(|axis| {
            let ((least, greatest), at) = (sides[axis], place[axis]);
            (least - at).max(at - greatest).max(0.0)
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
    /// By their ids.
    frames: Vec<FrameZones>,
    border: f64,
    /// Of a world whose borders change.
    changing: Option<Changing>,
}

/// The zones of a frame, such as a planet. Places are in its own coordinates.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FrameZones {
    /// The id of its object.
    id: String,
    pose: Option<Zone>,
    ground: Divided,
}

/// Only tests ask yet: no server plays a map with frames.
#[cfg(test)]
impl FrameZones {
    /// Who moves it. `None`: the zone its object begins in.
    pub fn pose(&self) -> Option<Zone> {
        self.pose
    }

    /// Whose `place` is.
    pub fn at(&self, place: [f64; 3]) -> Zone {
        self.ground.at(place)
    }

    /// The part of `zone`; of one that has none, everything is outside.
    pub fn area(&self, zone: Zone) -> Area {
        self.ground.area(zone)
    }
}

impl FrameZones {
    /// The axis and place of each cut that meets the ground too flatly to walk
    /// over; one further out does not meet it.
    fn flat_cuts(&self, radius: f64) -> impl Iterator<Item = (char, f64)> + '_ {
        let flat = move |at: f64| at.abs() > FARTHEST_CUT * radius && at.abs() < radius;
        let cuts = self.ground.cuts.iter().filter(move |cut| flat(cut.at));
        cuts.map(|cut| (AXES[cut.axis], cut.at))
    }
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
        let map = match Self::read_for(text, &|_| None) {
            // A radius would not help.
            Err(MapError::Frame { frame, why }) if matches!(*why, MapError::NoRadius(_)) => {
                return Err(MapError::NotYet(frame));
            }
            read => read?,
        };
        match map.frames.first() {
            Some(frame) => Err(MapError::NotYet(frame.id.clone())),
            None => Ok(map),
        }
    }

    /// Read a map for a level in which the frame with an id has the
    /// `ground_radius` that `radius_of` says.
    pub(crate) fn read_for(
        text: &str,
        radius_of: &dyn Fn(&str) -> Option<f64>,
    ) -> Result<Self, MapError> {
        let File {
            zones,
            ground,
            border,
            frames,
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
        let zones: Vec<(String, String)> = zones.into_iter().collect();
        let numbers = numbers(&zones);
        let mut divided = Vec::new();
        for (id, frame) in frames {
            let radius = radius_of(&id).filter(|radius| radius.is_finite() && *radius > 0.0);
            let frame = frame.divide(&id, radius, border, &numbers);
            divided.push(frame.map_err(|why| MapError::Frame {
                frame: id,
                why: Box::new(why),
            })?);
        }
        let map = Self::of_trees(zones, ground, divided, border, None)?;
        let nowhere = |zone: &Zone| {
            let mut frames = map.frames.iter().map(|frame| &frame.ground);
            !map.ground.has(*zone) && !frames.any(|ground| ground.has(*zone))
        };
        if let Some(zone) = map.zones().find(nowhere) {
            let zone_name = map.name(zone).to_owned();
            let moves = map.frames.iter().find(|frame| frame.pose == Some(zone));
            return Err(match moves {
                Some(frame) => MapError::OnlyMoves {
                    zone: zone_name,
                    frame: frame.id.clone(),
                },
                None => MapError::Nowhere(zone_name),
            });
        }
        Ok(map)
    }

    /// The map of `zones`, each with its name and its server's address, in the
    /// order of their numbers. One that has no part of `ground` has none.
    pub(super) fn of(
        zones: Vec<(String, String)>,
        ground: Ground,
        border: f64,
        changing: Option<Changing>,
    ) -> Result<Self, MapError> {
        Self::of_trees(zones, ground.into(), Vec::new(), border, changing)
    }

    fn of_trees(
        zones: Vec<(String, String)>,
        ground: Tree,
        frames: Vec<FrameZones>,
        border: f64,
        changing: Option<Changing>,
    ) -> Result<Self, MapError> {
        let ground = Divided::of(ground, &numbers(&zones))?;
        let (names, addresses) = zones.into_iter().unzip();
        Ok(Self {
            names,
            addresses,
            ground,
            frames,
            border,
            changing,
        })
    }

    /// What two servers must agree on, as text: who has which ground, or whose
    /// borders these are if they change. Where their servers are may change.
    pub(crate) fn identity(&self) -> String {
        if let Some(changing) = &self.changing {
            return format!("world {}", changing.world);
        }
        let ground = serde_json::to_string(&self.ground.tree).unwrap_or_default();
        if self.frames.is_empty() {
            return ground;
        }
        let frames: BTreeMap<_, _> = (self.frames.iter())
            .map(|frame| {
                let pose = frame.pose.map(|zone| self.name(zone));
                (&frame.id, (pose, &frame.ground.tree))
            })
            .collect();
        let frames = serde_json::to_string(&frames).unwrap_or_default();
        format!("{ground} {frames}")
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

    /// Whether `zone` has a part of the level's ground.
    pub(crate) fn has_ground(&self, zone: Zone) -> bool {
        self.ground.has(zone)
    }

    /// The frames with cuts of their own. What is in another one belongs to the
    /// zone of the place that one has.
    #[cfg(test)]
    pub(crate) fn frames(&self) -> &[FrameZones] {
        &self.frames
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

    /// The level's ground of `zone`; one that has none is outside of everything.
    pub fn area(&self, zone: Zone) -> Area {
        self.ground.area(zone)
    }

    /// Whose `place` in the level is.
    pub fn at(&self, place: [f64; 3]) -> Zone {
        self.ground.at(place)
    }
}

/// Every zone of a map by its name.
fn numbers(zones: &[(String, String)]) -> BTreeMap<&str, Zone> {
    let names = zones.iter().map(|(name, _)| name.as_str());
    let zones = names.enumerate();
    zones.map(|(at, name)| (name, Zone(at as u16))).collect()
}

impl FrameFile {
    fn divide(
        self,
        id: &str,
        radius: Option<f64>,
        border: f64,
        numbers: &BTreeMap<&str, Zone>,
    ) -> Result<FrameZones, MapError> {
        let pose = match self.pose {
            Some(name) => match numbers.get(name.as_str()) {
                Some(zone) => Some(*zone),
                None => return Err(MapError::Unknown(name)),
            },
            None => None,
        };
        let tree = match (self.ground, self.share) {
            (Some(ground), None) => ground,
            (None, Some(zones)) => share::evenly(&zones, radius, border)?,
            _ => return Err(MapError::GroundOrShare),
        };
        let ground = Divided::of(tree, numbers)?;
        if let Some(cut) = ground.cuts.iter().find(|cut| cut.at % GRID != 0.0) {
            return Err(MapError::OffGrid(cut.at.to_string()));
        }
        let empty = |zone: Zone| ground.has(zone) && ground.area(zone).is_empty();
        if let Some((name, _)) = numbers.iter().find(|(_, zone)| empty(**zone)) {
            return Err(MapError::Empty((*name).to_owned()));
        }
        let frame = FrameZones {
            id: id.to_owned(),
            pose,
            ground,
        };
        for (axis, at) in radius.iter().flat_map(|radius| frame.flat_cuts(*radius)) {
            tracing::warn!(
                "The map of zones cuts `{id}` at {axis} = {at} m, where the cut lies flat on \
                 the ground: who jumps there may change servers. Cut it nearer to its middle"
            );
        }
        Ok(frame)
    }
}
