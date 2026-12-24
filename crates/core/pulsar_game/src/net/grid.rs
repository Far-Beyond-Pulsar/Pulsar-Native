//! Where the objects are that players near them see, for the side that talks
//! to the players.

use std::collections::HashMap;
use std::sync::Arc;

use pulsar_scenedb::cells::{Frame, Layout, Place, Publisher, State};
use pulsar_state_sync::Schema;

use super::orders::Placed;
use super::{id_of, Lanes};

pub(super) enum Grid {
    /// In segments, whose changes the network thread gets.
    Arena(Publisher),
    /// Said to the gateways, which have the segments.
    Told {
        schema: Arc<Schema>,
        known: HashMap<u32, [i32; 9]>,
        placed: Vec<Placed>,
    },
}

/// `lanes`, as they are sent.
pub(super) fn round(schema: &Schema, lanes: &Lanes) -> [i32; 9] {
    std::array::from_fn(|lane| {
        let value = schema.quantise(lane, lanes[lane]);
        value.clamp(i32::MIN.into(), i32::MAX.into()) as i32
    })
}

/// What was rounded, as lanes again.
pub(super) fn widen(schema: &Schema, lanes: &[i32; 9]) -> Lanes {
    std::array::from_fn(|lane| schema.dequantise(lane, lanes[lane].into()))
}

/// Object `net` is at `lanes`. `false`: there is no room for it.
pub(super) fn put(
    publisher: &mut Publisher,
    net: u32,
    place: &mut Option<Place>,
    lanes: &Lanes,
) -> bool {
    let state = State {
        numbers: lanes,
        bytes: &[],
    };
    publisher.set(id_of(net), place, state)
}

impl Grid {
    pub fn arena(layout: &Layout) -> Self {
        Self::Arena(Publisher::new(layout))
    }

    pub fn told(schema: Arc<Schema>) -> Self {
        Self::Told {
            schema,
            known: HashMap::new(),
            placed: Vec::new(),
        }
    }

    /// Object `net` is at `lanes`. `false`: there is no room for it.
    pub fn set(&mut self, net: u32, place: &mut Option<Place>, lanes: &Lanes) -> bool {
        match self {
            Grid::Arena(publisher) => put(publisher, net, place, lanes),
            Grid::Told {
                schema,
                known,
                placed,
            } => {
                let lanes = round(schema, lanes);
                if known.insert(net, lanes) != Some(lanes) {
                    placed.push(Placed { net, lanes });
                }
                true
            }
        }
    }

    pub fn remove(&mut self, net: u32, place: Option<Place>) {
        match self {
            Grid::Arena(publisher) => {
                if let Some(place) = place {
                    publisher.remove(place);
                }
            }
            Grid::Told { known, placed, .. } => {
                if known.remove(&net).is_some() {
                    placed.retain(|placed| placed.net != net);
                }
            }
        }
    }

    /// What changed since the last call.
    pub fn publish(&mut self) -> (Option<Frame>, Vec<Placed>) {
        match self {
            Grid::Arena(publisher) => (Some(publisher.publish()), Vec::new()),
            Grid::Told { placed, .. } => (None, std::mem::take(placed)),
        }
    }
}
