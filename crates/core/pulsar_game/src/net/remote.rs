//! What a client knows of its server: the connection, the messages to apply
//! and the newest state of each object. It touches no world.

use std::collections::{HashMap, VecDeque};

use pulsar_net::game::{Event, HOST};
use pulsar_state_sync::Session;

use super::protocol::{decode, encode, ClientMessage, ServerMessage, PROTOCOL};
use super::{session_config, Lanes};

const VIEW_US: u64 = 100_000;
/// States kept for objects whose spawn has not arrived.
const MAX_STATES: usize = 65_536;

struct Joined {
    session: Session<u64>,
    position_step: f64,
}

pub(super) struct Remote {
    connection: pulsar_net::game::Client,
    joined: Option<Joined>,
    inbox: VecDeque<ServerMessage>,
    /// The newest state of each object, by server tick.
    pub states: HashMap<u32, (u32, Lanes)>,
    /// Where the server was last told the player looks from.
    view: Option<[f32; 3]>,
    next_view_us: u64,
}

impl Remote {
    pub fn new(connection: pulsar_net::game::Client) -> Self {
        Self {
            connection,
            joined: None,
            inbox: VecDeque::new(),
            states: HashMap::new(),
            view: None,
            next_view_us: 0,
        }
    }

    pub fn joined(&self) -> bool {
        self.joined.is_some()
    }

    pub fn position_step(&self) -> Option<f64> {
        self.joined.as_ref().map(|joined| joined.position_step)
    }

    pub fn view(&self) -> Option<[f32; 3]> {
        self.view
    }

    /// The next message to apply, in the order they were sent.
    pub fn next_message(&mut self) -> Option<ServerMessage> {
        self.inbox.pop_front()
    }

    /// An object's state when it was spawned, unless a newer one is here.
    pub fn start_from(&mut self, net: u32, tick: u32, lanes: Lanes) {
        let newest = self.states.get(&net).map(|(newest, _)| *newest);
        if newest.is_none_or(|newest| newest <= tick) {
            self.states.insert(net, (tick, lanes));
        }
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
                Event::Message(HOST, bytes) => match decode::<ServerMessage>(&bytes) {
                    // Read at once: state datagrams need the session.
                    Some(ServerMessage::Welcome {
                        protocol,
                        level,
                        position_step,
                    }) => {
                        if protocol != PROTOCOL || position_step.is_nan() || position_step <= 0.0 {
                            tracing::error!(protocol, "The server runs another version");
                            self.close(now);
                            return;
                        }
                        tracing::info!("Joined the server");
                        self.joined = Some(Joined {
                            session: Session::new(session_config(position_step)),
                            position_step,
                        });
                        if let Some(level) = level {
                            self.inbox.push_back(ServerMessage::Level { level });
                        }
                    }
                    Some(message) => self.inbox.push_back(message),
                    None => tracing::warn!("Unreadable message from the server"),
                },
                Event::State(_, bytes) => self.receive_state(&bytes, now),
                Event::Message(..) => {}
            }
        }
    }

    fn receive_state(&mut self, bytes: &[u8], now: u64) {
        let Some(joined) = &mut self.joined else {
            return;
        };
        let states = &mut self.states;
        let result = joined.session.receive(
            bytes,
            now,
            |_, &key, _, tick, values| {
                let (Ok(net), Ok(lanes)) = (u32::try_from(key), Lanes::try_from(values)) else {
                    return;
                };
                if states.len() < MAX_STATES || states.contains_key(&net) {
                    states.insert(net, (tick, lanes));
                }
            },
            |_, _, _| {},
        );
        if let Err(error) = result {
            tracing::debug!(?error, "Bad state datagram");
        }
    }

    /// Whether to read and report the player's view now, at most ten times a
    /// second.
    pub fn view_due(&mut self, now: u64) -> bool {
        let due = self.joined.is_some() && now >= self.next_view_us;
        if due {
            self.next_view_us = now + VIEW_US;
        }
        due
    }

    /// Tell the server where the player looks from, if that moved.
    pub fn report_view(&mut self, position: [f32; 3]) {
        let moved = self
            .view
            .is_none_or(|old| (0..3).any(|i| (old[i] - position[i]).abs() > 1.0));
        if moved {
            self.view = Some(position);
            self.connection
                .send(&encode(&ClientMessage::View { position }));
        }
    }

    /// Acknowledge what came and send what is queued.
    pub fn send(&mut self, now: u64) {
        let mut datagram = Vec::new();
        if let Some(joined) = &mut self.joined {
            if joined.session.build(now, &mut datagram) {
                self.connection.send_state(&datagram, now);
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
