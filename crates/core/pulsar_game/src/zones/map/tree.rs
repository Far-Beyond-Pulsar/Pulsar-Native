//! A space that cuts divide among zones: the level's, or one of its frames'.

use std::array::from_fn;
use std::collections::BTreeMap;
use std::fmt;

use serde::de::value::MapAccessDeserializer;
use serde::de::{Error, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};

use super::{Area, Ground, MapError, Zone, DEEPEST};

pub(super) const AXES: [char; 3] = ['x', 'y', 'z'];

/// Who has what, as it is written in a map.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(untagged)]
pub(super) enum Tree {
    Zone(String),
    Cut(Box<Split>),
}

/// At one of the three. The text of a map's identity is made of this, so its
/// fields keep their names and order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Split {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    y: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    z: Option<f64>,
    below: Tree,
    above: Tree,
}

/// By hand, so that a mistake in a cut is told with its place in the file.
impl<'de> Deserialize<'de> for Tree {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Either;

        impl<'de> Visitor<'de> for Either {
            type Value = Tree;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a zone's name, or a cut with `below` and `above`")
            }

            fn visit_str<E: Error>(self, name: &str) -> Result<Tree, E> {
                Ok(Tree::Zone(name.to_owned()))
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Tree, A::Error> {
                let split = Split::deserialize(MapAccessDeserializer::new(map))?;
                Ok(Tree::Cut(Box::new(split)))
            }
        }

        from.deserialize_any(Either)
    }
}

impl From<Ground> for Tree {
    fn from(ground: Ground) -> Self {
        match ground {
            Ground::Zone(name) => Self::Zone(name),
            Ground::Cut(cut) => Self::Cut(Box::new(Split {
                x: cut.x,
                y: None,
                z: cut.z,
                below: cut.below.into(),
                above: cut.above.into(),
            })),
        }
    }
}

impl Tree {
    /// Cut across `axis` at `at`.
    pub fn cut(axis: usize, at: f64, below: Self, above: Self) -> Self {
        let [x, y, z] = from_fn(|it| (it == axis).then_some(at));
        Self::Cut(Box::new(Split {
            x,
            y,
            z,
            below,
            above,
        }))
    }
}

/// A [`Tree`] to look places up in.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Divided {
    pub tree: Tree,
    pub cuts: Vec<Division>,
    /// The whole.
    root: Side,
    /// By the zones' numbers; [`Area::NOWHERE`] of one that is not in the tree.
    areas: Vec<Area>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Division {
    pub axis: usize,
    pub at: f64,
    below: Side,
    above: Side,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Side {
    Zone(Zone),
    Cut(usize),
}

impl Divided {
    /// `numbers` has every zone of the map.
    pub fn of(tree: Tree, numbers: &BTreeMap<&str, Zone>) -> Result<Self, MapError> {
        let mut cuts = Vec::new();
        let mut areas = vec![Area::NOWHERE; numbers.len()];
        let mut dividing = Dividing {
            numbers,
            cuts: &mut cuts,
            areas: &mut areas,
        };
        let root = dividing.divide(&tree, Area::EVERYWHERE, DEEPEST)?;
        Ok(Self {
            tree,
            cuts,
            root,
            areas,
        })
    }

    pub fn area(&self, zone: Zone) -> Area {
        let area = self.areas.get(usize::from(zone.0));
        area.copied().unwrap_or(Area::NOWHERE)
    }

    pub fn has(&self, zone: Zone) -> bool {
        self.area(zone) != Area::NOWHERE
    }

    pub fn at(&self, place: [f64; 3]) -> Zone {
        let mut side = self.root;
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

struct Dividing<'a> {
    numbers: &'a BTreeMap<&'a str, Zone>,
    cuts: &'a mut Vec<Division>,
    areas: &'a mut Vec<Area>,
}

impl Dividing<'_> {
    /// Give every zone in `tree` its part of `area`.
    fn divide(&mut self, tree: &Tree, area: Area, deeper: usize) -> Result<Side, MapError> {
        let split = match tree {
            Tree::Zone(name) => {
                let zone = self.numbers.get(name.as_str()).copied();
                let zone = zone.ok_or_else(|| MapError::Unknown(name.clone()))?;
                let has = &mut self.areas[usize::from(zone.0)];
                if *has != Area::NOWHERE {
                    return Err(MapError::Twice(name.clone()));
                }
                *has = area;
                return Ok(Side::Zone(zone));
            }
            Tree::Cut(split) => split,
        };
        let (axis, at) = match (split.x, split.y, split.z) {
            (Some(x), None, None) => (0, x),
            (None, Some(y), None) => (1, y),
            (None, None, Some(z)) => (2, z),
            _ => return Err(MapError::Cut),
        };
        if !at.is_finite() {
            return Err(MapError::Cut);
        }
        if deeper == 0 {
            return Err(MapError::Deep);
        }
        let (below, above) = area.cut(axis, at);
        let below = self.divide(&split.below, below, deeper - 1)?;
        let above = self.divide(&split.above, above, deeper - 1)?;
        self.cuts.push(Division {
            axis,
            at,
            below,
            above,
        });
        Ok(Side::Cut(self.cuts.len() - 1))
    }
}
