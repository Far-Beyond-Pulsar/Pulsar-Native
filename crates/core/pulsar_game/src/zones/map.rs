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
//! A rigid frame of the level that moves can have cuts of its own, in its own
//! coordinates, that turn and fly with it. Here two planets do:
//!
//! ```json
//! "frames": {
//!   "earth": { "share": ["west", "north"] },
//!   "moon": { "pose": "west",
//!             "ground": { "y": 0, "below": "north", "above": "south" } }
//! }
//! ```
//!
//! They are called by the ids of their objects. `ground` is as above, with cuts
//! at multiples of 512 m. `share` divides something round as evenly as such cuts
//! allow. How large it is, and where in the frame its middle is, says what pulls
//! there (`pulsar_gravity::Well`), so that is worked out when the level is read
//! ([`ZoneMap::settle`]). `pose` is the zone that moves the frame, if that is not
//! the one its object begins in. A zone may have a part of each, and of the
//! level's ground. What is in none of the frames goes by the level's.
//!
//! A map of this kind stays as it is while the world is played. One whose
//! borders change is made anew by the world's director
//! ([`super::directory`]).

use std::array::from_fn;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::OnceLock;

use pulsar_scene_model::frames::{frame_key, FrameKey};
use serde::de::{Error as _, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

#[cfg(test)]
mod frames_tests;
mod share;
#[cfg(test)]
mod tests;
mod tree;

pub(crate) use share::Round;
use share::{FARTHEST_CUT, GRID, MOST_UNEVEN};
pub(super) use tree::Tree;
use tree::{Divided, AXES};

/// Most zones of one world: a zone's number is in the ids of what it makes.
pub const MAX_ZONES: usize = 1024;

/// How deep the ground may be cut.
pub(super) const DEEPEST: usize = 64;

/// A zone of a [`ZoneMap`], by its place in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Zone(pub(crate) u16);

/// A map of zones that stays as it is while the world is played.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub(super) struct File {
    /// Each zone's name, with the address its server listens on for the other
    /// servers.
    #[cfg_attr(feature = "schema", schemars(extend("propertyNames" = { "pattern": "^[A-Za-z0-9_-]+$" })))]
    zones: BTreeMap<String, String>,
    /// Who has what of the level's space.
    ground: Tree,
    /// How far across its edge each zone knows what stands there, in metres.
    #[serde(default = "usual_border")]
    #[cfg_attr(feature = "schema", schemars(range(min = 0)))]
    border: f64,
    /// Rigid frames of the level that have cuts of their own, by their
    /// objects' ids.
    #[serde(default, deserialize_with = "each_once")]
    frames: BTreeMap<String, FrameFile>,
    #[serde(rename = "$schema")]
    _schema: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(feature = "schema", schemars(extend("oneOf" = [{ "required": ["ground"] }, { "required": ["share"] }])))]
struct FrameFile {
    /// The zone that moves the frame, if not the one its object begins in.
    pose: Option<String>,
    /// Who has what of the frame, in its own coordinates.
    ground: Option<Tree>,
    /// The zones that divide something round in it between them.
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
        "nothing round is in it that pulls to its middle, so nobody knows how to `share` it: \
         say with `ground` who has what"
    )]
    NotRound,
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
    #[error("the level has no object with this id")]
    NoObject,
    #[error("its object is no rigid frame")]
    NoFrame,
    #[error(
        "its object is under `{0}`, which goes from zone to zone: put it under nothing, a \
         folder or another one of `frames`"
    )]
    Under(String),
    #[error(
        "its object has a `{0}`, which would act on every server: give that to an object in \
         it, and say with `pose` which zone moves it"
    )]
    Acts(String),
}

/// A part of the level's space or of a frame's along x, y and z, in metres. It has its least and not its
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

    /// Whether no place is in it.
    fn is_empty(&self) -> bool {
        (0..3).any(|axis| self.least[axis] >= self.greatest[axis])
    }

    /// What of it is below and above `at` along `axis`.
    fn cut(self, axis: usize, at: f64) -> (Self, Self) {
        let (mut below, mut above) = (self, self);
        below.greatest[axis] = below.greatest[axis].min(at);
        above.least[axis] = above.least[axis].max(at);
        (below, above)
    }

    /// How far apart the two are, if they are in the same space.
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
    /// By their ids.
    frames: Vec<FrameZones>,
    border: f64,
    /// Of a world whose borders change.
    changing: Option<Changing>,
}

/// Whose places those are that a map is asked about: the level's, or those of one
/// of [`ZoneMap::frames`], by its place among them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Ground {
    Level,
    Frame(usize),
}

/// The zones of a frame. Places are in its own coordinates.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FrameZones {
    /// The id of its object.
    id: String,
    pose: Option<Zone>,
    /// Those that share it, if it is not said who has what.
    share: Option<Vec<String>>,
    /// Of one that is shared, once it is known what of.
    ground: OnceLock<Divided>,
}

impl FrameZones {
    /// The id of its object.
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn key(&self) -> FrameKey {
        frame_key(&self.id)
    }

    /// Who moves it. `None`: the zone its object begins in.
    pub fn pose(&self) -> Option<Zone> {
        self.pose
    }

    /// Whether it has to be [settled](ZoneMap::settle).
    pub fn is_shared(&self) -> bool {
        self.share.is_some()
    }

    /// The axis and place of each cut that meets the ground of `round` too
    /// flatly to walk over; one further out does not meet it.
    pub fn flat_cuts<'a>(&'a self, round: &'a Round) -> impl Iterator<Item = (char, f64)> + 'a {
        let cuts = self.ground.get().into_iter().flat_map(|it| &it.cuts);
        let flat = cuts.filter(|cut| {
            let off = (cut.at - round.middle[cut.axis]).abs();
            off > FARTHEST_CUT * round.radius && off < round.radius
        });
        flat.map(|cut| (AXES[cut.axis], cut.at))
    }

    /// Divide it by `tree`.
    fn divide(&self, tree: Tree, numbers: &BTreeMap<&str, Zone>) -> Result<(), MapError> {
        let ground = Divided::of(tree, numbers)?;
        if let Some(cut) = ground.cuts.iter().find(|cut| cut.at % GRID != 0.0) {
            return Err(MapError::OffGrid(cut.at.to_string()));
        }
        let empty = |zone: Zone| ground.has(zone) && ground.area(zone).is_empty();
        if let Some((name, _)) = numbers.iter().find(|(_, zone)| empty(**zone)) {
            return Err(MapError::Empty((*name).to_owned()));
        }
        // The level is read again: it is the same one.
        let _ = self.ground.set(ground);
        Ok(())
    }

    fn told(&self, map: &ZoneMap) -> impl Serialize + '_ {
        #[derive(Serialize)]
        struct Told<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            pose: Option<String>,
            #[serde(skip_serializing_if = "Option::is_none")]
            share: Option<&'a [String]>,
            #[serde(skip_serializing_if = "Option::is_none")]
            ground: Option<&'a Tree>,
        }
        // What a shared one is divided into follows from the level.
        let ground = self.ground.get().filter(|_| !self.is_shared());
        Told {
            pose: self.pose.map(|zone| map.name(zone).to_owned()),
            share: self.share.as_deref(),
            ground: ground.map(|ground| &ground.tree),
        }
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
        let File {
            zones,
            ground,
            border,
            frames,
            _schema: _,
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
            let frame = frame.read(&id, &numbers).map_err(|why| in_frame(&id, why));
            divided.push(frame?);
        }
        let mut map = Self::of(zones, ground, border, None)?;
        map.frames = divided;
        if let Some(zone) = map.zones().find(|zone| !map.has_any_ground(*zone)) {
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

    /// The level is known now: divide the frames that zones share. `round` says
    /// what the frame with an id is.
    pub(crate) fn settle(&self, round: &dyn Fn(&str) -> Option<Round>) -> Result<(), MapError> {
        for frame in self.frames.iter().filter(|it| it.ground.get().is_none()) {
            let zones = frame.share.as_deref().unwrap_or_default();
            let tree = round(&frame.id)
                .filter(Round::is_some_size)
                .ok_or(MapError::NotRound)
                .and_then(|round| share::evenly(zones, &round, self.border));
            let names = self.names.iter().map(String::as_str);
            let numbers = names.zip(self.zones()).collect();
            tree.and_then(|tree| frame.divide(tree, &numbers))
                .map_err(|why| in_frame(&frame.id, why))?;
        }
        Ok(())
    }

    /// Whether `zone` has a part of the level's ground or of a frame's.
    fn has_any_ground(&self, zone: Zone) -> bool {
        let shares = |frame: &FrameZones| match (&frame.share, frame.ground.get()) {
            (Some(zones), _) => zones.iter().any(|name| name == self.name(zone)),
            (None, ground) => ground.is_some_and(|ground| ground.has(zone)),
        };
        self.has_ground(zone) || self.frames.iter().any(shares)
    }

    /// The map of `zones`, each with its name and its server's address, in the
    /// order of their numbers. One that has no part of `ground` has none.
    pub(super) fn of(
        zones: Vec<(String, String)>,
        ground: Tree,
        border: f64,
        changing: Option<Changing>,
    ) -> Result<Self, MapError> {
        let ground = Divided::of(ground, &numbers(&zones))?;
        let (names, addresses) = zones.into_iter().unzip();
        Ok(Self {
            names,
            addresses,
            ground,
            frames: Vec::new(),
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
        let frames = self.frames.iter().map(|it| (it.id.as_str(), it.told(self)));
        let frames: BTreeMap<_, _> = frames.collect();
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

    /// The frames with zones of their own.
    pub(crate) fn frames(&self) -> &[FrameZones] {
        &self.frames
    }

    /// Whether `zone` has a part of the level's ground.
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

    /// The part of the level's ground that `zone` has; of one that has none,
    /// everything is outside.
    pub fn area(&self, zone: Zone) -> Area {
        self.ground.area(zone)
    }

    /// Whose `place` in the level is.
    pub fn at(&self, place: [f64; 3]) -> Zone {
        self.ground.at(place)
    }

    /// [`area`](Self::area) of `ground`.
    pub(crate) fn area_on(&self, ground: Ground, zone: Zone) -> Area {
        self.divided(ground)
            .map_or(Area::NOWHERE, |ground| ground.area(zone))
    }

    /// Whose `place` on `ground` is; `None` as long as that is not
    /// [settled](Self::settle).
    pub(crate) fn on(&self, ground: Ground, place: [f64; 3]) -> Option<Zone> {
        self.divided(ground).map(|ground| ground.at(place))
    }

    /// All that zones have parts of.
    pub(crate) fn grounds(&self) -> impl Iterator<Item = Ground> {
        let frames = (0..self.frames.len()).map(Ground::Frame);
        std::iter::once(Ground::Level).chain(frames)
    }

    fn divided(&self, ground: Ground) -> Option<&Divided> {
        match ground {
            Ground::Level => Some(&self.ground),
            Ground::Frame(at) => self.frames.get(at)?.ground.get(),
        }
    }
}

/// Every zone of a map by its name.
fn numbers(zones: &[(String, String)]) -> BTreeMap<&str, Zone> {
    let names = zones.iter().map(|(name, _)| name.as_str()).enumerate();
    names.map(|(at, name)| (name, Zone(at as u16))).collect()
}

pub(crate) fn in_frame(id: &str, why: MapError) -> MapError {
    MapError::Frame {
        frame: id.to_owned(),
        why: Box::new(why),
    }
}

impl FrameFile {
    fn read(self, id: &str, numbers: &BTreeMap<&str, Zone>) -> Result<FrameZones, MapError> {
        let number = |name: &String| {
            let zone = numbers.get(name.as_str()).copied();
            zone.ok_or_else(|| MapError::Unknown(name.clone()))
        };
        let frame = FrameZones {
            id: id.to_owned(),
            pose: self.pose.as_ref().map(number).transpose()?,
            share: self.share,
            ground: OnceLock::new(),
        };
        match (self.ground, &frame.share) {
            (Some(ground), None) => frame.divide(ground, numbers)?,
            (None, Some(zones)) => {
                if !(1..=share::most()).contains(&zones.len()) {
                    return Err(MapError::Share(zones.len()));
                }
                for (at, name) in zones.iter().enumerate() {
                    number(name)?;
                    if zones[..at].contains(name) {
                        return Err(MapError::Twice(name.clone()));
                    }
                }
            }
            _ => return Err(MapError::GroundOrShare),
        }
        Ok(frame)
    }
}
