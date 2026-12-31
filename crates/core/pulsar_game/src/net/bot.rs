//! A player without a game: it joins a server over the real transport,
//! mirrors what it is sent and looks from where it is told, but has no world.
//! Hundreds fit in one process, which is what a load test needs.

use std::collections::HashMap;
use std::sync::Arc;

use pulsar_net::player::PlayerKey;
use pulsar_scene_model::frames::LEVEL_FRAME;

use super::protocol::ServerMessage;
use super::remote::Remote;
use super::Lanes;

/// An object as a [`Bot`] sees it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Seen<'a> {
    /// The object's stable id.
    pub id: &'a str,
    /// The server's send this state is from.
    pub tick: u32,
    /// Where it was then, from what it is on ([`Self::frame`]).
    pub position: [f64; 3],
    /// What that is relative to, by the number the server gave it; 0 is the
    /// level.
    pub frame: u64,
    /// How many values it said of itself.
    pub values: usize,
}

/// One headless player.
pub struct Bot {
    remote: Remote,
    /// The stable id of each object the server spawned here.
    objects: HashMap<u32, String>,
    refused: Option<String>,
}

impl Bot {
    /// The player with this key, joining through `connection`.
    pub fn new(connection: pulsar_net::game::Client, key: PlayerKey) -> Self {
        Self {
            remote: Remote::new(connection, Arc::new(key)),
            objects: HashMap::new(),
            refused: None,
        }
    }

    /// Whether the server took this player in and still answers.
    pub fn joined(&self) -> bool {
        self.remote.joined()
    }

    /// Why the server turned this player away, if it did.
    pub fn refused(&self) -> Option<&str> {
        self.refused.as_deref()
    }

    /// Look from here. The server hears of it several times a second.
    pub fn look_from(&mut self, position: [f64; 3]) {
        self.remote.look_from(LEVEL_FRAME, position);
    }

    /// Where this player looks from.
    pub fn view(&self) -> [f64; 3] {
        self.remote.view()
    }

    /// The objects this player was told about, in no order.
    pub fn objects(&self) -> impl Iterator<Item = Seen<'_>> {
        self.objects.iter().filter_map(|(net, id)| {
            let (tick, frame, lanes) = self.remote.state(*net)?;
            Some(Seen {
                id,
                tick: *tick,
                position: position(lanes),
                frame: frame.0,
                values: self.remote.values(*net).count(),
            })
        })
    }

    /// Read, apply, report and answer. `now_us` is the caller's clock.
    pub fn tick(&mut self, now_us: u64) {
        self.remote.receive(now_us);
        self.remote.take_fresh();
        self.remote.take_news();
        while let Some(message) = self.remote.next_message() {
            self.apply(message);
        }
        self.remote.send(now_us);
    }

    /// Say goodbye, as a player who quits does.
    pub fn leave(&mut self, now_us: u64) {
        self.remote.close(now_us);
    }

    fn apply(&mut self, message: ServerMessage) {
        match message {
            ServerMessage::Level { .. } => {
                self.objects.clear();
                self.remote.unfollow_all();
            }
            ServerMessage::Spawn { net, stable_id, .. } => {
                self.objects.insert(net, stable_id);
                self.remote.follow(net);
            }
            ServerMessage::Left { tick, objects, .. } => {
                for net in objects {
                    self.objects.remove(&net);
                    self.remote.unfollow(net, tick);
                }
            }
            ServerMessage::Gone { objects, .. } => {
                for net in objects {
                    self.objects.remove(&net);
                    self.remote.end(net);
                }
            }
            ServerMessage::Refused { reason } => self.refused = Some(reason),
            ServerMessage::Welcome { .. }
            | ServerMessage::Destroyed { .. }
            | ServerMessage::Layer { .. }
            | ServerMessage::Values { .. }
            | ServerMessage::Owns { .. }
            | ServerMessage::Controls { .. }
            | ServerMessage::Call(_)
            | ServerMessage::Log { .. }
            | ServerMessage::State { .. }
            | ServerMessage::RefusedForGood { .. }
            | ServerMessage::Bye => {}
        }
    }
}

fn position(lanes: &Lanes) -> [f64; 3] {
    [lanes[0], lanes[1], lanes[2]]
}
