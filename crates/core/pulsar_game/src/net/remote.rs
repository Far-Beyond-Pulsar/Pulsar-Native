//! What a client knows of its server: the connection, the messages to apply
//! and the newest state of each object. It touches no world.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use pulsar_net::game::{Event, HOST};
use pulsar_state_sync::cells::{Ack, Mirror};
use pulsar_state_sync::Schema;

use super::protocol::{decode, encode, ClientMessage, Report, ServerMessage, PROTOCOL};
use super::{layout, schema, Lanes};

/// A report goes with every tick that heard something, and this often anyway:
/// one may be lost, and the player may have moved.
const REPORT_US: u64 = 100_000;

struct Joined {
    mirror: Mirror,
    rules: Rules,
}

/// What the server said when this side joined.
#[derive(Clone)]
pub(super) struct Rules {
    /// How it rounds a state.
    pub schema: Arc<Schema>,
    /// How often it sends.
    pub send_hz: f64,
}

pub(super) struct Remote {
    connection: pulsar_net::game::Client,
    joined: Option<Joined>,
    inbox: VecDeque<ServerMessage>,
    /// The newest state of each followed object, by server tick.
    states: HashMap<u32, Option<(u32, Lanes)>>,
    view: [f64; 3],
    reported: Ack,
    next_report_us: u64,
}

impl Remote {
    pub fn new(connection: pulsar_net::game::Client) -> Self {
        Self {
            connection,
            joined: None,
            inbox: VecDeque::new(),
            states: HashMap::new(),
            view: [0.0; 3],
            reported: Ack::default(),
            next_report_us: 0,
        }
    }

    pub fn joined(&self) -> bool {
        self.joined.is_some()
    }

    pub fn rules(&self) -> Option<&Rules> {
        self.joined.as_ref().map(|joined| &joined.rules)
    }

    /// Where the player looks from: what comes into range is measured from
    /// there.
    pub fn look_from(&mut self, position: [f64; 3]) {
        self.view = position;
    }

    pub fn view(&self) -> [f64; 3] {
        self.view
    }

    /// The next message to apply, in the order they were sent.
    pub fn next_message(&mut self) -> Option<ServerMessage> {
        self.inbox.pop_front()
    }

    /// Keep the state of object `net` from now on.
    pub fn follow(&mut self, net: u32) {
        let known = self.joined.as_mut().and_then(|joined| {
            let (tick, values) = joined.mirror.find(net)?;
            Some((tick, Lanes::try_from(values).ok()?))
        });
        self.states.insert(net, known);
    }

    pub fn unfollow(&mut self, net: u32) {
        self.states.remove(&net);
    }

    pub fn unfollow_all(&mut self) {
        self.states.clear();
    }

    /// The newest state of a followed object, once one arrived.
    pub fn state(&self, net: u32) -> Option<&(u32, Lanes)> {
        self.states.get(&net)?.as_ref()
    }

    pub fn receive(&mut self, now: u64) {
        let mut events = Vec::new();
        self.connection.poll(now, &mut events);
        for event in events {
            match event {
                Event::Connected(_) => {}
                Event::Disconnected(_) => {
                    tracing::warn!("Lost the server");
                    self.joined = None;
                }
                Event::Message(HOST, bytes) => {
                    for message in decode::<ServerMessage>(&bytes) {
                        match message {
                            Some(message) => self.hear(message, now),
                            None => tracing::warn!("Unreadable message from the server"),
                        }
                    }
                }
                Event::State(_, bytes) => self.receive_state(&bytes),
                Event::Message(..) => {}
            }
        }
    }

    /// Do at once what concerns the state datagrams, and queue the rest.
    fn hear(&mut self, message: ServerMessage, now: u64) {
        match &message {
            ServerMessage::Welcome {
                protocol,
                position_step,
                cell_size,
                send_hz,
                level,
            } => {
                let sizes = [position_step, cell_size, send_hz];
                let usable = sizes.iter().all(|size| size.is_finite() && **size > 0.0);
                if *protocol != PROTOCOL || !usable {
                    tracing::error!(protocol, "The server runs another version");
                    self.close(now);
                    return;
                }
                tracing::info!("Joined the server");
                self.joined = Some(Joined {
                    mirror: Mirror::new(layout(*position_step, *cell_size)),
                    rules: Rules {
                        schema: schema(*position_step),
                        send_hz: *send_hz,
                    },
                });
                if level.is_some() {
                    self.inbox.push_back(ServerMessage::Level {
                        tick: 0,
                        level: level.clone(),
                    });
                }
                return;
            }
            ServerMessage::Level { tick, .. } => {
                if let Some(joined) = &mut self.joined {
                    joined.mirror.forget_before(*tick);
                }
            }
            ServerMessage::Left { tick, segments, .. } => {
                if let Some(joined) = &mut self.joined {
                    joined.mirror.forget(*tick, segments);
                }
            }
            _ => {}
        }
        self.inbox.push_back(message);
    }

    fn receive_state(&mut self, bytes: &[u8]) {
        let Some(joined) = &mut self.joined else {
            return;
        };
        let states = &mut self.states;
        let result = joined.mirror.read(bytes, |net, tick, values| {
            if let (Some(state), Ok(lanes)) = (states.get_mut(&net), Lanes::try_from(values)) {
                *state = Some((tick, lanes));
            }
        });
        if let Err(error) = result {
            tracing::debug!(?error, "A state datagram could not be read");
        }
    }

    /// Acknowledge what came and send what is queued.
    pub fn send(&mut self, now: u64) {
        if let Some(joined) = &self.joined {
            let ack = joined.mirror.ack().unwrap_or_default();
            if ack != self.reported || now >= self.next_report_us {
                self.reported = ack;
                self.next_report_us = now + REPORT_US;
                let view = self.view;
                let report = Report { ack, view };
                self.connection.send_state(&report.to_bytes(), now);
            }
        }
        self.connection.flush(now);
    }

    pub fn close(&mut self, now: u64) {
        self.connection.send(&encode(&ClientMessage::Bye));
        self.connection.flush(now);
        self.joined = None;
    }
}
