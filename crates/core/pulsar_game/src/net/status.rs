//! What a server says of itself to who has its address and has not joined, and
//! asking it ([`pulsar_net::game::Question`]).

use bincode::{Decode, Encode};
use pulsar_events::builtin::ServerAnswered;
use pulsar_events::gamma::Channel;
use pulsar_net::game::{Question, MAX_STATUS};

use super::protocol::PROTOCOL;
use super::{online, way_to};
use crate::standalone;
use crate::tick::TickLoop;

/// The first byte of a status: what follows it.
const FORM: u8 = 1;
/// Longest name of a game or of a build that goes along.
const MOST_TEXT: usize = 64;
/// How long a server has to answer.
const PATIENCE_US: u64 = 3_000_000;

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
pub(super) struct ServerStatus {
    pub game: String,
    pub protocol: u32,
    /// The version of the game's build; empty when it says none.
    pub build: String,
    pub players: u32,
    pub max_players: u32,
    pub password: bool,
}

fn format() -> impl bincode::config::Config {
    bincode::config::standard().with_limit::<MAX_STATUS>()
}

fn short(mut text: String) -> String {
    let end = (0..=MOST_TEXT.min(text.len()))
        .rev()
        .find(|&end| text.is_char_boundary(end));
    text.truncate(end.unwrap_or(0));
    text
}

impl ServerStatus {
    /// What a server of this game says, with nobody in it.
    pub fn here(max_players: usize, password: bool) -> Self {
        Self {
            game: short(online::game_name()),
            protocol: PROTOCOL,
            build: short(standalone::game_version().to_owned()),
            players: 0,
            max_players: u32::try_from(max_players).unwrap_or(u32::MAX),
            password,
        }
    }

    pub fn bytes(&self) -> Vec<u8> {
        let mut bytes = vec![FORM];
        // Short texts and numbers: far under the limit.
        bytes.extend(bincode::encode_to_vec(self, format()).unwrap_or_default());
        bytes
    }

    pub fn read(bytes: &[u8]) -> Option<Self> {
        let rest = bytes.strip_prefix(&[FORM])?;
        let (status, read) = bincode::decode_from_slice::<Self, _>(rest, format()).ok()?;
        (read == rest.len()).then_some(status)
    }
}

/// A question that has no answer yet.
pub(crate) struct Asking {
    address: String,
    question: Question,
    started: pulsar_net::clock::Instant,
}

impl TickLoop {
    /// Ask the server at `address` (`host:port`) what it is, without joining.
    /// The event `ServerAnswered` answers. A question already on its way is
    /// given up.
    pub fn ask_server(&mut self, address: &str) {
        self.asking = None;
        let question = way_to(address).and_then(|(socket, server)| {
            Question::new(Box::new(socket), server).map_err(|e| e.to_string())
        });
        match question {
            Ok(question) => {
                self.asking = Some(Asking {
                    address: address.to_owned(),
                    question,
                    started: pulsar_net::clock::now(),
                });
            }
            Err(why) => self.server_answered(address.to_owned(), Err(why)),
        }
    }

    fn server_answered(&mut self, address: String, answer: Result<(ServerStatus, u64), String>) {
        let event = match answer {
            Ok((status, trip_us)) => ServerAnswered {
                address,
                compatible: status.protocol == PROTOCOL && status.game == online::game_name(),
                game: status.game,
                version: status.build,
                players: i64::from(status.players),
                max_players: i64::from(status.max_players),
                password: status.password,
                ping_ms: i64::try_from(trip_us / 1000).unwrap_or(i64::MAX),
                error: String::new(),
            },
            Err(error) => {
                tracing::warn!("The server was not heard from: {error}");
                ServerAnswered {
                    address,
                    error,
                    ..Default::default()
                }
            }
        };
        self.events.publish(Channel::Global, event);
    }

    /// Hear the answer to a question, or give it up.
    pub(super) fn follow_question(&mut self) {
        let Some(asking) = &mut self.asking else {
            return;
        };
        let now_us = pulsar_net::clock::micros_since(asking.started);
        let answer = match asking.question.poll(now_us) {
            Some(answer) => ServerStatus::read(&answer.status)
                .map(|status| (status, answer.trip_us))
                .ok_or_else(|| "The server's answer is in a form this game does not know".into()),
            None if now_us >= PATIENCE_US => Err("The server did not answer".into()),
            None => return,
        };
        if let Some(asking) = self.asking.take() {
            self.server_answered(asking.address, answer);
        }
    }
}
