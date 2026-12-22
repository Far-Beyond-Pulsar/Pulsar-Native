//! A player without a game: it joins a server over the real transport,
//! mirrors what it is sent and looks from where it is told, but has no world.
//! Hundreds fit in one process, which is what a load test needs.

use std::collections::HashMap;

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
    /// Where it was then.
    pub position: [f64; 3],
}

/// One headless player.
pub struct Bot {
    remote: Remote,
    /// The stable id of each object the server spawned here.
    objects: HashMap<u32, String>,
    look: [f32; 3],
    refused: Option<String>,
}

impl Bot {
    /// A player joining through `connection`.
    pub fn new(connection: pulsar_net::game::Client) -> Self {
        Self {
            remote: Remote::new(connection),
            objects: HashMap::new(),
            look: [0.0; 3],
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

    /// Look from here. The server hears of it as it does from a game: a few
    /// times a second, once it moved far enough.
    pub fn look_from(&mut self, position: [f32; 3]) {
        self.look = position;
    }

    /// Where the server was last told this player looks from.
    pub fn reported_view(&self) -> Option<[f32; 3]> {
        self.remote.view()
    }

    /// The objects this player was told about, in no order.
    pub fn objects(&self) -> impl Iterator<Item = Seen<'_>> {
        self.objects.iter().filter_map(|(net, id)| {
            let (tick, lanes) = self.remote.states.get(net)?;
            Some(Seen {
                id,
                tick: *tick,
                position: position(lanes),
            })
        })
    }

    /// Read, apply, report and answer. `now_us` is the caller's clock.
    pub fn tick(&mut self, now_us: u64) {
        self.remote.receive(now_us);
        while let Some(message) = self.remote.next_message() {
            self.apply(message);
        }
        if self.remote.view_due(now_us) {
            self.remote.report_view(self.look);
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
                self.remote.states.clear();
            }
            ServerMessage::Spawn {
                net,
                tick,
                stable_id,
                lanes,
                ..
            } => {
                self.objects.insert(net, stable_id);
                self.remote.start_from(net, tick, lanes);
            }
            ServerMessage::Hide { net } | ServerMessage::Despawn { net: Some(net), .. } => {
                self.objects.remove(&net);
                self.remote.states.remove(&net);
            }
            ServerMessage::Refused { reason } => self.refused = Some(reason),
            ServerMessage::Welcome { .. }
            | ServerMessage::Despawn { net: None, .. }
            | ServerMessage::Bye => {}
        }
    }
}

fn position(lanes: &Lanes) -> [f64; 3] {
    [lanes[0], lanes[1], lanes[2]]
}
