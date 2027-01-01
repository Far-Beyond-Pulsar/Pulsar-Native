//! What a client knows of its server: the connection, the messages to apply
//! and the newest state of each object. It touches no world.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::Arc;

use pulsar_net::game::{Channel, Event, HOST};
use pulsar_net::player::PlayerKey;
use pulsar_scene_model::frames::{FrameKey, LEVEL_FRAME};
use pulsar_scene_model::piloted::Ask;
use pulsar_scenedb::cells::{Ack, Mirror, Said};
use pulsar_state_sync::Schema;

use super::failure::FailureKind;
use super::fields;
use super::frames;
use super::protocol::{
    decode, encode, write_asks, Answered, Call, ClientMessage, Loose, Report, ServerMessage,
    Steered, Stood, Voice, MAX_ANSWERED, PROTOCOL,
};
use super::shown::State;
use super::{id_of, layout, number_of, schema, Lanes};

/// A report goes with every tick that heard something, and this often anyway:
/// one may be lost, and the player may have moved.
const REPORT_US: u64 = 100_000;

/// How many server ticks a value waits for the object it is of. A value may
/// overtake its object, but not by much.
const EARLY_TICKS: u32 = 2000;

/// The newest of one thing an object says of itself.
struct Held {
    tick: u32,
    /// It holds while the object is out of range too.
    lasting: bool,
    bytes: Arc<[u8]>,
}

/// Something the server said of what objects are relative to
/// ([`super::frames`]).
pub(super) struct News {
    pub net: u32,
    pub field: u16,
    pub tick: u32,
    pub bytes: Arc<[u8]>,
}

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
    /// Values name objects by their stable ids.
    pub by_name: bool,
}

pub(super) struct Remote {
    connection: pulsar_net::game::Client,
    /// Who plays here.
    key: Arc<PlayerKey>,
    joined: Option<Joined>,
    /// Why the server is gone, the first thing that said so.
    gone: Option<(FailureKind, String)>,
    inbox: VecDeque<ServerMessage>,
    /// The newest the server said of how the player's character stands.
    stood: Option<Stood>,
    /// What the server said last of objects the player steers, by number.
    answers: HashMap<u32, Vec<u8>>,
    /// What other players said since the last look.
    voices: Vec<Voice>,
    /// The newest state of each followed object, by server tick.
    states: HashMap<u32, Option<State>>,
    /// What objects say of themselves, followed or not.
    values: HashMap<u32, BTreeMap<u16, Held>>,
    /// Those of followed objects that came since the last look.
    fresh: Vec<(u32, u16)>,
    /// The next tick to throw out values of objects that never came.
    next_sweep: u32,
    /// What the server said of what objects are relative to.
    news: Vec<News>,
    view: (FrameKey, [f64; 3]),
    reported: Ack,
    next_report_us: u64,
}

impl Remote {
    pub fn new(connection: pulsar_net::game::Client, key: Arc<PlayerKey>) -> Self {
        Self {
            connection,
            key,
            joined: None,
            gone: None,
            inbox: VecDeque::new(),
            stood: None,
            answers: HashMap::new(),
            voices: Vec::new(),
            states: HashMap::new(),
            values: HashMap::new(),
            fresh: Vec::new(),
            next_sweep: 0,
            news: Vec::new(),
            view: (LEVEL_FRAME, [0.0; 3]),
            reported: Ack::default(),
            next_report_us: 0,
        }
    }

    pub fn joined(&self) -> bool {
        self.joined.is_some()
    }

    pub fn gone(&self) -> Option<&str> {
        self.gone.as_ref().map(|(_, why)| why.as_str())
    }

    /// What kind of thing [`Self::gone`] is.
    pub fn gone_kind(&self) -> Option<FailureKind> {
        self.gone.as_ref().map(|(kind, _)| *kind)
    }

    /// This side ends the session, and why.
    pub fn turn_back(&mut self, kind: FailureKind, why: String) {
        self.gone.get_or_insert((kind, why));
    }

    /// It cannot be reached, and why, unless it answered already.
    pub fn give_up(&mut self, why: &str) {
        if self.joined.is_none() {
            self.gone
                .get_or_insert_with(|| (FailureKind::Service, why.to_owned()));
        }
    }

    pub fn rules(&self) -> Option<&Rules> {
        self.joined.as_ref().map(|joined| &joined.rules)
    }

    /// Where the player looks from: what comes into range is measured from
    /// there. It is relative to `frame`.
    pub fn look_from(&mut self, frame: FrameKey, position: [f64; 3]) {
        self.view = (frame, position);
    }

    pub fn view(&self) -> [f64; 3] {
        self.view.1
    }

    /// What it said of what objects are relative to, since the last call.
    pub fn take_news(&mut self) -> Vec<News> {
        std::mem::take(&mut self.news)
    }

    /// Hear `message` as if the server had said it.
    #[cfg(test)]
    pub fn tell(&mut self, message: ServerMessage) {
        self.hear(message, 0);
    }

    /// A state of object `net` arrives, as in a datagram: kept only while the
    /// object is followed.
    #[cfg(test)]
    pub fn place(&mut self, net: u32, lanes: Lanes) {
        if let Some(state) = self.states.get_mut(&net) {
            *state = Some((1, LEVEL_FRAME, lanes));
        }
    }

    /// The next message to apply, in the order they were sent.
    pub fn next_message(&mut self) -> Option<ServerMessage> {
        self.inbox.pop_front()
    }

    /// Keep the state of object `net` from now on.
    pub fn follow(&mut self, net: u32) {
        let place = self.values.get(&net).and_then(|v| v.get(&fields::PLACE));
        let placed = place.and_then(|held| {
            let (frame, lanes) = fields::read_place(&held.bytes)?;
            Some((held.tick, frame, lanes))
        });
        let known = placed.or_else(|| {
            let seen = self.joined.as_mut()?.mirror.find(id_of(net))?;
            let lanes = Lanes::try_from(seen.state.numbers).ok()?;
            Some((seen.tick, seen.frame, lanes))
        });
        self.states.insert(net, known);
    }

    /// The object went out of range as of `tick`. What lasts is kept, and what
    /// was said since: it is back, and that is not said again.
    pub fn unfollow(&mut self, net: u32, tick: u32) {
        self.states.remove(&net);
        if let Some(values) = self.values.get_mut(&net) {
            values.retain(|_, held| held.lasting || held.tick >= tick);
            if values.is_empty() {
                self.values.remove(&net);
            }
        }
    }

    /// The object is no more.
    pub fn end(&mut self, net: u32) {
        self.states.remove(&net);
        self.values.remove(&net);
    }

    pub fn unfollow_all(&mut self) {
        self.states.clear();
        self.fresh.clear();
    }

    /// What object `net` said of itself, except where it is.
    pub fn values(&self, net: u32) -> impl Iterator<Item = (u16, &Arc<[u8]>)> {
        let values = self.values.get(&net).into_iter().flatten();
        values
            .filter(|(field, _)| **field != fields::PLACE)
            .map(|(field, held)| (*field, &held.bytes))
    }

    /// Which values of followed objects came since the last call.
    pub fn take_fresh(&mut self) -> Vec<(u32, u16)> {
        std::mem::take(&mut self.fresh)
    }

    pub fn value(&self, net: u32, field: u16) -> Option<&Arc<[u8]>> {
        Some(&self.values.get(&net)?.get(&field)?.bytes)
    }

    /// The newest state of a followed object, once one arrived.
    pub fn state(&self, net: u32) -> Option<&State> {
        self.states.get(&net)?.as_ref()
    }

    pub fn receive(&mut self, now: u64) {
        let mut events = Vec::new();
        self.connection.poll(now, &mut events);
        for event in events {
            match event {
                Event::Connected(_) => {
                    if let Some(binding) = self.connection.binding() {
                        let proof = self.key.prove(&binding).to_vec();
                        self.say(&ClientMessage::Player {
                            protocol: PROTOCOL,
                            proof,
                        });
                    }
                }
                Event::Disconnected(_) => {
                    tracing::warn!("Lost the server");
                    let (kind, why) = match self.joined {
                        Some(_) => (FailureKind::Lost, "Lost the server"),
                        None => (
                            FailureKind::NoAnswer,
                            "The server did not answer (check the address and password)",
                        ),
                    };
                    self.gone.get_or_insert_with(|| (kind, why.to_owned()));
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
                Event::Loose(_, bytes) => match decode(&bytes).next().flatten() {
                    Some(Loose::Call(call)) => self.inbox.push_back(ServerMessage::Call(call)),
                    Some(Loose::Stood(stood)) => {
                        let newest = self.stood.map(|known| (known.turn, known.number));
                        if newest < Some((stood.turn, stood.number)) {
                            self.stood = Some(stood);
                        }
                    }
                    Some(Loose::Answers(answers)) => {
                        let answers = answers.into_iter().take(MAX_ANSWERED);
                        self.answers
                            .extend(answers.map(|Answered { net, answer }| (net, answer)));
                    }
                    Some(Loose::Voice(voice)) => self.voices.push(voice),
                    Some(Loose::Asks { .. } | Loose::Steers { .. } | Loose::Say(_)) | None => {}
                },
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
                layout: fingerprint,
                send_hz,
                by_name,
                ..
            } => {
                let sizes = [position_step, cell_size, send_hz];
                let usable = sizes.iter().all(|size| size.is_finite() && **size > 0.0);
                // Without the same one, the bytes of a diff would be others.
                let layout = usable.then(|| layout(*position_step, *cell_size));
                let layout = layout.filter(|layout| layout.fingerprint() == *fingerprint);
                let Some(layout) = layout.filter(|_| *protocol == PROTOCOL) else {
                    tracing::error!(protocol, "The server runs another version");
                    self.gone.get_or_insert_with(|| {
                        let why = "The server runs another version";
                        (FailureKind::Version, why.to_owned())
                    });
                    self.close(now);
                    return;
                };
                tracing::info!("Joined the server");
                self.joined = Some(Joined {
                    mirror: Mirror::new(&layout),
                    rules: Rules {
                        schema: schema(*position_step),
                        send_hz: *send_hz,
                        by_name: *by_name,
                    },
                });
            }
            ServerMessage::Refused { reason } => {
                self.gone
                    .get_or_insert_with(|| (FailureKind::of_refusal(reason), reason.clone()));
            }
            ServerMessage::Bye => {
                self.gone.get_or_insert_with(|| {
                    let why = "The server closed the session";
                    (FailureKind::Closed, why.to_owned())
                });
            }
            ServerMessage::Level { tick, .. } => {
                if let Some(joined) = &mut self.joined {
                    joined.mirror.forget_before(*tick);
                }
                self.news.retain(|news| news.tick >= *tick);
                self.values.retain(|_, values| {
                    values.retain(|_, held| held.tick >= *tick);
                    !values.is_empty()
                });
            }
            ServerMessage::Left { tick, segments, .. } => {
                if let Some(joined) = &mut self.joined {
                    joined.mirror.forget(*tick, segments);
                }
            }
            ServerMessage::Values {
                tick,
                lasting,
                bytes,
            } => {
                if let Some(joined) = &self.joined {
                    let mut kept = Kept {
                        values: &mut self.values,
                        fresh: &mut self.fresh,
                        news: &mut self.news,
                    };
                    let keep = |said: Said<'_>| kept.hold(&mut self.states, said);
                    let read = joined.mirror.read_values(*tick, *lasting, bytes, keep);
                    if let Err(error) = read {
                        tracing::warn!(?error, "Unreadable values from the server");
                    }
                }
                return;
            }
            _ => {}
        }
        self.inbox.push_back(message);
    }

    fn receive_state(&mut self, bytes: &[u8]) {
        let Some(joined) = &mut self.joined else {
            return;
        };
        let states = std::cell::RefCell::new(&mut self.states);
        let mut kept = Kept {
            values: &mut self.values,
            fresh: &mut self.fresh,
            news: &mut self.news,
        };
        let mut newest = 0;
        let result = joined.mirror.read(
            bytes,
            |seen| {
                let lanes = Lanes::try_from(seen.state.numbers);
                let mut states = states.borrow_mut();
                let state = states.get_mut(&number_of(seen.object));
                if let (Some(state), Ok(lanes)) = (state, lanes) {
                    *state = Some((seen.tick, seen.frame, lanes));
                }
            },
            |said| {
                newest = newest.max(said.tick);
                kept.hold(&mut states.borrow_mut(), said);
            },
        );
        if let Err(error) = result {
            tracing::debug!(?error, "A state datagram could not be read");
        }
        if newest >= self.next_sweep {
            self.next_sweep = newest.saturating_add(EARLY_TICKS);
            let states = &self.states;
            self.values.retain(|net, values| {
                let stays =
                    |held: &Held| held.lasting || held.tick.saturating_add(EARLY_TICKS) >= newest;
                states.contains_key(net) || values.values().any(stays)
            });
        }
    }

    /// Acknowledge what came and send what is queued.
    pub fn send(&mut self, now: u64) {
        if let Some(joined) = &self.joined {
            let ack = joined.mirror.ack().unwrap_or_default();
            if ack != self.reported || now >= self.next_report_us {
                self.reported = ack;
                self.next_report_us = now + REPORT_US;
                let (frame, view) = self.view;
                let report = Report { ack, frame, view };
                self.connection.send_state(&report.to_bytes(), now);
            }
        }
        self.connection.flush(now);
    }

    pub fn say(&mut self, message: &ClientMessage) {
        self.connection.send(Channel::Main, &encode(message));
    }

    /// Have the server run `call`.
    pub fn call(&mut self, call: Call, reliable: bool, now: u64) {
        let loose = (!reliable).then(|| encode(&Loose::Call(call.clone())));
        match loose.filter(|bytes| bytes.len() <= pulsar_net::game::MAX_STATE) {
            Some(bytes) => self.connection.send_loose(&bytes, now),
            None => self.say(&ClientMessage::Call(call)),
        }
    }

    /// How the player's character stood in turn `turn`, if the server said so
    /// since the last call.
    pub fn take_stood(&mut self, turn: u32) -> Option<Stood> {
        self.stood
            .take_if(|stood| stood.turn <= turn)
            .filter(|stood| stood.turn == turn)
    }

    /// How objects that the player steers go on the server, as far as it said
    /// so since the last call.
    pub fn take_answers(&mut self) -> HashMap<u32, Vec<u8>> {
        std::mem::take(&mut self.answers)
    }

    /// Say what the player asks of the character they got in turn `turn`.
    pub fn ask(
        &mut self,
        turn: u32,
        asks: impl DoubleEndedIterator<Item = (u32, Ask)> + ExactSizeIterator,
        now: u64,
    ) {
        if let Some(asks) = write_asks(turn, asks) {
            self.connection.send_loose(&encode(&asks), now);
        }
    }

    /// Send what the player asks of their other objects.
    pub fn steer(&mut self, number: u32, steered: Vec<Steered>, now: u64) {
        let steers = Loose::Steers { number, steered };
        self.connection.send_loose(&encode(&steers), now);
    }

    /// What other players said since the last call.
    pub fn take_voices(&mut self) -> Vec<Voice> {
        std::mem::take(&mut self.voices)
    }

    /// Send a packet of what the player here says.
    pub fn say_aloud(&mut self, packet: Vec<u8>, now: u64) {
        self.connection
            .send_loose(&encode(&Loose::Say(packet)), now);
    }

    pub fn close(&mut self, now: u64) {
        let bye = encode(&ClientMessage::Bye);
        self.connection.send(Channel::Main, &bye);
        self.connection.flush(now);
        self.joined = None;
    }
}

/// Where values go that come.
struct Kept<'a> {
    values: &'a mut HashMap<u32, BTreeMap<u16, Held>>,
    fresh: &'a mut Vec<(u32, u16)>,
    news: &'a mut Vec<News>,
}

impl Kept<'_> {
    /// Keep what an object said, unless something newer is known.
    fn hold(&mut self, states: &mut HashMap<u32, Option<State>>, said: Said<'_>) {
        let net = number_of(said.object);
        let held = self.values.entry(net).or_default();
        if let Some(known) = held.get_mut(&said.field) {
            if known.tick >= said.tick {
                return;
            }
            if *known.bytes == *said.bytes {
                known.tick = said.tick;
                return;
            }
        }
        let value = Held {
            tick: said.tick,
            lasting: said.lasting,
            bytes: said.bytes.into(),
        };
        if (frames::TIME..=frames::NAME).contains(&said.field) {
            self.news.push(News {
                net,
                field: said.field,
                tick: said.tick,
                bytes: value.bytes.clone(),
            });
        }
        held.insert(said.field, value);
        let Some(state) = states.get_mut(&net) else {
            return;
        };
        if said.field != fields::PLACE {
            self.fresh.push((net, said.field));
        } else if let Some((frame, lanes)) = fields::read_place(said.bytes) {
            *state = Some((said.tick, frame, lanes));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Whether a client joins a server that says this.
    fn joins(protocol: u32, step: f64, fingerprint: u64) -> bool {
        let nobody = "127.0.0.1:9".parse().expect("an address");
        let socket = pulsar_net::game::bind("127.0.0.1:0".parse().expect("an address"));
        let socket = Box::new(socket.expect("a socket"));
        let connection = pulsar_net::game::Client::new(socket, nobody, None, 1_000_000);
        let (key, _) = PlayerKey::new().expect("a key");
        let mut remote = Remote::new(connection.expect("a client"), Arc::new(key));
        let welcome = ServerMessage::Welcome {
            protocol,
            hash: None,
            player: 1,
            level: None,
            since: 0,
            position_step: step,
            cell_size: 50.0,
            layout: fingerprint,
            send_hz: 30.0,
            by_name: false,
        };
        remote.hear(welcome, 0);
        remote.joined()
    }

    #[test]
    fn a_server_that_lays_a_state_out_otherwise_is_not_joined() {
        let right = layout(0.002, 50.0).fingerprint();
        assert!(joins(PROTOCOL, 0.002, right));
        assert!(!joins(PROTOCOL + 1, 0.002, right));
        assert!(!joins(PROTOCOL - 1, 0.002, right), "an older server");
        assert!(!joins(PROTOCOL, 0.004, right), "another step");
        assert!(!joins(PROTOCOL, 0.0, right), "no step at all");
        assert!(!joins(PROTOCOL, 0.002, right ^ 1));
    }
}
