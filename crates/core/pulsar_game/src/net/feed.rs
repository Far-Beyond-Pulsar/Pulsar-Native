//! What the server of a zone tells the gateways of its world, and what they
//! tell it.
//!
//! A gateway that comes late, or was cut off, needs all there is and not only
//! what is new. [`Feed`] has that: it hears what the game tells and knows what
//! is still so.

use std::collections::{BTreeMap, BTreeSet};

use bincode::{Decode, Encode};
use engine_backend::scene::level_streaming::layers::LayerSetting;

use super::ended::Ended;
use super::frames::{Moves, TIME};
use super::orders::{Made, News, Order, Placed, Said, Speaks, Speech, Unloaded};
use super::protocol::{Call, ServerMessage, Steered};
use super::states;
use crate::logs::rules::Says;

/// What the server of a zone says to a gateway.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub(super) enum ZoneSays {
    /// All that was said before is over. What the zone has of `level` follows.
    Begin {
        level: Option<String>,
        /// [`TickLoop::level_hash`](crate::tick::TickLoop::level_hash) of it.
        hash: Option<u64>,
        /// Who is new in the world begins in this zone.
        start: bool,
    },
    News {
        /// Which send it is, as all zones count them.
        slot: u64,
        /// What is new of what its objects are relative to.
        frames: Moves,
        /// Boxed: far larger than what else a zone says.
        news: Box<News>,
    },
    /// An object of the level was destroyed.
    Destroyed { stable_id: String },
    /// Play set a layer of the level.
    Layer {
        layer: String,
        to: LayerSetting,
        /// Of all the times it was unloaded, if it just was or this is all there
        /// is. Of `back`, those that this zone had said were destroyed.
        objects: Unloaded,
    },
    /// Whether the world has other gateways than the one that hears it.
    Others(bool),
    /// What players at another gateway say.
    Speech(Vec<(u16, Speech)>),
    /// Of the logs of components.
    Log(Says),
}

/// What a gateway says to the server of a zone.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub(super) enum GatewaySays {
    /// The player has loaded the level, wherever they play.
    Joined {
        player: u32,
        identity: String,
    },
    Left {
        player: u32,
    },
    Call {
        player: u32,
        call: Call,
    },
    Asks {
        player: u32,
        turn: u32,
        first: u32,
        /// `protocol::write_asks`' bytes.
        asks: Vec<u8>,
    },
    /// What the player asks of other objects of theirs.
    Steers {
        player: u32,
        number: u32,
        steered: Vec<Steered>,
    },
    /// What its players say, for the other gateways: each with the zone that
    /// numbers their character. Gateways do not know each other, and a zone
    /// knows them all.
    Speech(Vec<(u16, Speech)>),
    /// Of the logs of components, which a gateway has for its players.
    Log(Says),
}

/// What is so of one object.
#[derive(Default)]
struct Object {
    /// How it is introduced to those who have it, or to one player.
    made: Option<Made>,
    to_one: Option<(u32, ServerMessage)>,
    placed: Option<Placed>,
    values: BTreeMap<u16, Said>,
    owner: Option<u32>,
}

/// All that the game told and is still so; see the module doc.
#[derive(Default)]
pub(super) struct Feed {
    level: Option<String>,
    hash: Option<u64>,
    start: bool,
    destroyed: Ended,
    layers: BTreeMap<String, (LayerSetting, Unloaded)>,
    objects: BTreeMap<u32, Object>,
    /// What each player controls, and how many they had with it.
    controls: BTreeMap<u32, (u32, u32)>,
    speaks: BTreeMap<u32, Speaks>,
    /// Where that is which objects are relative to.
    anchors: BTreeMap<u64, [[f64; 3]; 4]>,
    /// The newest of each key of the states players are told of.
    states: BTreeMap<(String, u64), (states::Piece, states::Near)>,
    slot: u64,
}

impl Feed {
    /// Take what the game tells. Returns what to say to the gateways.
    pub fn take(&mut self, order: Order) -> Option<ZoneSays> {
        Some(match order {
            // Not for them.
            Order::Near(..) | Order::Servers(_) | Order::Say(_) | Order::Speech(_) => return None,
            // They have players' connections, and certificates of their own.
            #[cfg(not(target_arch = "wasm32"))]
            Order::Browsers(_) => return None,
            Order::Remove { .. } => return None,
            Order::Level {
                level, hash, start, ..
            } => {
                *self = Self {
                    level,
                    hash,
                    start,
                    ..Self::default()
                };
                self.begin()
            }
            Order::Destroyed { stable_id } => {
                self.destroyed.insert(stable_id.clone());
                ZoneSays::Destroyed { stable_id }
            }
            Order::Layer {
                layer,
                to,
                is_unloaded,
                objects,
            } => {
                let known = self.layers.entry(layer.clone());
                let known = known.or_insert_with(|| (to, Unloaded::default()));
                known.0 = to;
                if is_unloaded {
                    let back = self.destroyed.take_back(objects.back);
                    // A gateway that was cut off missed the times before.
                    let mut all: BTreeSet<String> = known.1.back.drain(..).collect();
                    all.extend(back);
                    all.retain(|id| !objects.elsewhere.contains(id));
                    known.1 = Unloaded {
                        back: all.into_iter().collect(),
                        elsewhere: objects.elsewhere,
                    };
                }
                let objects = is_unloaded.then(|| known.1.clone());
                ZoneSays::Layer {
                    layer,
                    to,
                    objects: objects.unwrap_or_default(),
                }
            }
            Order::Publish(publication) => {
                let frames = Moves::from(publication.frames);
                self.hear(&publication.news, &frames);
                self.slot = publication.slot;
                ZoneSays::News {
                    slot: publication.slot,
                    frames,
                    news: Box::new(publication.news),
                }
            }
        })
    }

    fn begin(&self) -> ZoneSays {
        ZoneSays::Begin {
            level: self.level.clone(),
            hash: self.hash,
            start: self.start,
        }
    }

    fn hear(&mut self, news: &News, frames: &Moves) {
        for (key, anchor) in &frames.moved {
            match anchor {
                Some(anchor) => self.anchors.insert(*key, *anchor),
                None => self.anchors.remove(key),
            };
        }
        for made in &news.made {
            self.object(made.net).made = Some(made.clone());
        }
        for placed in &news.placed {
            self.object(placed.net).placed = Some(*placed);
        }
        // It is another time by when somebody comes.
        for said in news.values.iter().filter(|said| said.field != TIME) {
            self.object(said.net)
                .values
                .insert(said.field, said.clone());
        }
        for (player, message) in &news.mail {
            match message {
                ServerMessage::Spawn { net, .. } => {
                    self.object(*net).to_one = Some((*player, message.clone()));
                }
                ServerMessage::Owns { net, yours } => {
                    let object = self.object(*net);
                    if *yours {
                        object.owner = Some(*player);
                    } else if object.owner == Some(*player) {
                        object.owner = None;
                    }
                }
                ServerMessage::Controls { net, turn } => {
                    self.controls.insert(*player, (*net, *turn));
                }
                _ => {}
            }
        }
        for (player, speaks) in &news.speaks {
            match speaks {
                Some(speaks) => self.speaks.insert(*player, speaks.clone()),
                None => self.speaks.remove(player),
            };
        }
        for (piece, near) in &news.states.pieces {
            let key = (piece.state.clone(), piece.key);
            // Without bytes there is nothing with that key any more.
            if piece.bytes.is_empty() {
                self.states.remove(&key);
            } else {
                self.states.insert(key, (piece.clone(), *near));
            }
        }
        for net in news.gone.iter().chain(&news.went).chain(&frames.ended) {
            self.objects.remove(net);
            self.controls.retain(|_, (pawn, _)| pawn != net);
        }
    }

    fn object(&mut self, net: u32) -> &mut Object {
        self.objects.entry(net).or_default()
    }

    /// The player is not there any more.
    pub fn forget(&mut self, player: u32) {
        self.controls.remove(&player);
        self.speaks.remove(&player);
    }

    /// All there is, for a gateway that knows nothing.
    pub fn whole(&self) -> Vec<ZoneSays> {
        let mut news = News::default();
        for object in self.objects.values() {
            news.made.extend(object.made.clone());
            news.mail.extend(object.to_one.clone());
            news.placed.extend(object.placed);
            news.values.extend(object.values.values().cloned());
        }
        for (net, object) in &self.objects {
            if let Some(owner) = object.owner {
                let net = *net;
                news.tell(owner, ServerMessage::Owns { net, yours: true });
            }
        }
        for (player, (net, turn)) in &self.controls {
            let (net, turn) = (*net, *turn);
            news.tell(*player, ServerMessage::Controls { net, turn });
        }
        let speaks = self.speaks.iter();
        news.speaks = speaks
            .map(|(player, it)| (*player, Some(it.clone())))
            .collect();
        news.states.pieces = self.states.values().cloned().collect();
        let destroyed = self.destroyed.iter().cloned();
        let destroyed = destroyed.map(|stable_id| ZoneSays::Destroyed { stable_id });
        let slot = self.slot;
        let mut all = vec![self.begin()];
        let layers = self.layers.clone().into_iter();
        all.extend(layers.map(|(layer, (to, objects))| ZoneSays::Layer { layer, to, objects }));
        // After the layers: some were destroyed again since.
        all.extend(destroyed);
        let anchors = self.anchors.iter();
        let frames = Moves {
            moved: anchors.map(|(key, at)| (*key, Some(*at))).collect(),
            ended: Vec::new(),
        };
        all.push(ZoneSays::News {
            slot,
            frames,
            news: Box::new(news),
        });
        all
    }
}

#[cfg(test)]
mod tests {
    use super::super::frames::NAME;
    use super::super::orders::{Publication, Steps, To};
    use super::*;
    use engine_backend::scene::level_streaming::layers::LayerState;
    use pulsar_scene_model::frames::FrameKey;
    use pulsar_scenedb::cells::Anchor;

    fn spawn(net: u32) -> ServerMessage {
        ServerMessage::Spawn {
            net,
            stable_id: format!("it{net}"),
            name: String::new(),
            class: String::new(),
            copy_of: String::new(),
            role: String::new(),
            values: 0,
            schema: 0,
        }
    }

    #[test]
    fn who_comes_late_hears_what_is_still_so() {
        let mut feed = Feed::default();
        let level = Some("a.level".to_owned());
        feed.take(Order::Level {
            hash: None,
            tick: 1,
            level: level.clone(),
            start: true,
        });
        let publish = |slot, news| {
            Order::Publish(Box::new(Publication {
                slot,
                news,
                ..Publication::default()
            }))
        };
        let made = |net| Made {
            net,
            spawn: spawn(net),
            everywhere: false,
        };
        let said = |field, byte| Said {
            net: 1,
            field,
            to: To::Near,
            bytes: vec![byte],
        };
        let at = |net, x| Placed {
            net,
            on: 0,
            lanes: Some(Steps {
                position: [x, 0, 0],
                ..Steps::default()
            }),
        };
        // A gateway that was cut off may still have it where it was.
        let nowhere = Placed {
            net: 3,
            on: 0,
            lanes: None,
        };
        let named = |net| Said {
            net,
            field: NAME,
            to: To::Everyone,
            bytes: vec![net as u8],
        };
        let time = Said {
            field: TIME,
            ..named(4)
        };
        let owns = |net, yours| ServerMessage::Owns { net, yours };
        let speaks = |net| {
            Some(Speaks {
                net,
                reach: 20.0,
                channel: "red".into(),
            })
        };
        let controls = |net, turn| ServerMessage::Controls { net, turn };
        let states = |keys: &[(u64, u8)]| {
            let piece = |(key, byte): &(u64, u8)| {
                let piece = states::Piece {
                    state: "sky".into(),
                    key: *key,
                    bytes: vec![*byte; usize::from(*byte)],
                };
                (piece, None)
            };
            let pieces = keys.iter().map(piece).collect();
            let anew = false;
            states::News { anew, pieces }
        };
        let first = News {
            states: states(&[(1, 1), (2, 1)]),
            made: vec![made(1), made(2), made(4)],
            placed: vec![at(1, 5), at(2, 6)],
            values: vec![said(0, 1), said(3, 2), named(5), named(6), time],
            mail: vec![
                (7, spawn(3)),
                (7, owns(1, true)),
                (7, controls(1, 1)),
                (8, controls(2, 1)),
                (9, controls(4, 1)),
            ],
            speaks: vec![(7, speaks(1)), (8, speaks(2))],
            ..News::default()
        };
        feed.take(publish(10, first));
        let second = News {
            // Of 2 there is nothing any more.
            states: states(&[(1, 3), (2, 0)]),
            placed: vec![at(1, 9), nowhere],
            values: vec![said(3, 4)],
            gone: vec![2],
            went: vec![4],
            speaks: vec![(8, None), (9, speaks(4))],
            mail: vec![(7, owns(1, false)), (6, owns(1, true))],
            ..News::default()
        };
        let Order::Publish(mut publication) = publish(11, second) else {
            unreachable!();
        };
        let anchor = |at: f64| Anchor {
            origin: [at; 3],
            axes: [[at; 3]; 3],
        };
        let key = FrameKey(23);
        publication.frames.moved = vec![(key, Some(anchor(1.0))), (key, Some(anchor(2.0)))];
        publication.frames.ended = vec![5];
        feed.take(Order::Publish(publication));
        feed.take(Order::Destroyed {
            stable_id: "door".into(),
        });
        let whole = News {
            states: states(&[(1, 3)]),
            made: vec![made(1)],
            placed: vec![at(1, 9), nowhere],
            values: vec![said(0, 1), said(3, 4), named(6)],
            mail: vec![(7, spawn(3)), (6, owns(1, true)), (7, controls(1, 1))],
            speaks: vec![(7, speaks(1)), (9, speaks(4))],
            ..News::default()
        };
        let expected = [
            ZoneSays::Begin {
                level,
                hash: None,
                start: true,
            },
            ZoneSays::Destroyed {
                stable_id: "door".into(),
            },
            ZoneSays::News {
                slot: 11,
                frames: Moves {
                    moved: vec![(23, Some([[2.0; 3]; 4]))],
                    ended: Vec::new(),
                },
                news: Box::new(whole),
            },
        ];
        assert_eq!(feed.whole(), expected);
        // What was destroyed in a layer is not when the layer was unloaded. A
        // gateway that was away hears it too, before what was destroyed since.
        let set = |state, unloads| LayerSetting { state, unloads };
        let names = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        let layer = |to, back: &[&str], elsewhere: &[&str]| ZoneSays::Layer {
            layer: "east".into(),
            to,
            objects: Unloaded {
                back: names(back),
                elsewhere: names(elsewhere),
            },
        };
        let order = |to, is_unloaded, back: &[&str], elsewhere: &[&str]| Order::Layer {
            layer: "east".into(),
            to,
            is_unloaded,
            objects: Unloaded {
                back: names(back),
                elsewhere: names(elsewhere),
            },
        };
        let once = set(LayerState::On, 1);
        let said = feed.take(order(once, true, &["door", "lamp"], &["cart"]));
        assert_eq!(said, Some(layer(once, &["door"], &["cart"])));
        let destroyed = |id: &str| Order::Destroyed {
            stable_id: id.into(),
        };
        let door = feed.take(destroyed("door"));
        let whole = feed.whole();
        assert_eq!(whole[1], layer(once, &["door"], &["cart"]));
        assert_eq!(Some(&whole[2]), door.as_ref());
        // Turned off, nothing is back. What went to another zone since is not said
        // to be back any more.
        let off = set(LayerState::Off, 1);
        assert_eq!(
            feed.take(order(off, false, &[], &[])),
            Some(layer(off, &[], &[]))
        );
        feed.take(destroyed("lamp"));
        let twice = set(LayerState::Off, 2);
        feed.take(order(twice, true, &["lamp"], &["door"]));
        assert_eq!(feed.whole()[1], layer(twice, &["lamp"], &["door"]));
        assert_eq!(Some(&feed.whole()[2]), door.as_ref());
        // The next level has nothing of it.
        feed.take(Order::Level {
            hash: None,
            tick: 2,
            level: None,
            start: false,
        });
        assert_eq!(feed.whole().len(), 2);
    }
}
