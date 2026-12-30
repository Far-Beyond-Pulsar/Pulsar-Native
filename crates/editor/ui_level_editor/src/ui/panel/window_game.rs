//! The game Play runs in a window of its own, as the editor sees it: whether
//! it is paused, and what its events panel shows. It is asked over the game
//! line ([`engine_backend::services::game_line`]), so what is read here is
//! what it last answered.

use std::time::{Duration, Instant};

use engine_backend::services::game_line;
use engine_backend::services::game_play::{self, Reply, Request};
use parking_lot::Mutex;
use pulsar_events::EventsSnapshot;

/// How often the game is asked while something looks.
const ASK_EVERY: Duration = Duration::from_millis(250);

static SEEN: Mutex<Option<Seen>> = Mutex::new(None);

/// What the game with the line `id` last said.
#[derive(Default)]
struct Seen {
    id: u64,
    paused: Option<bool>,
    events: Option<EventsSnapshot>,
    /// Counts the event snapshots taken.
    events_version: u64,
    status_ask: Ask,
    events_ask: Ask,
}

/// One kind of question: asked again only once it was answered.
#[derive(Default)]
struct Ask {
    at: Option<Instant>,
    waiting: bool,
}

impl Ask {
    fn due(&mut self) -> bool {
        let due = !self.waiting && self.at.is_none_or(|at| at.elapsed() >= ASK_EVERY);
        if due {
            self.at = Some(Instant::now());
            self.waiting = true;
        }
        due
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Status {
    /// `None` until the game first answered.
    pub paused: Option<bool>,
}

/// Run `read` on what is known of Play's game, starting over for a new one.
/// `None` while none runs.
fn with_game<R>(read: impl FnOnce(&mut Seen) -> R) -> Option<R> {
    let id = game_line::play_games().first().map(|game| game.id);
    let mut seen = SEEN.lock();
    let Some(id) = id else {
        *seen = None;
        return None;
    };
    if seen.as_ref().is_none_or(|seen| seen.id != id) {
        *seen = Some(Seen {
            id,
            ..Seen::default()
        });
    }
    seen.as_mut().map(read)
}

/// The game, asking it how it is doing if that is due.
pub(crate) fn status() -> Option<Status> {
    let (id, status, due) =
        with_game(|seen| {
            let status = Status {
                paused: seen.paused,
            };
            (seen.id, status, seen.status_ask.due())
        })?;
    if due {
        ask(id, Request::Status);
    }
    Some(status)
}

/// A number that changes with the game's events, asking for newer ones if
/// that is due.
pub(crate) fn events_version() -> Option<u64> {
    let (id, version, due) =
        with_game(|seen| (seen.id, seen.events_version, seen.events_ask.due()))?;
    if due {
        ask(id, Request::Events);
    }
    Some(version)
}

/// The game's events as it last told them.
pub(crate) fn events() -> Option<EventsSnapshot> {
    with_game(|seen| seen.events.clone()).flatten()
}

/// Pause or resume the game, and any copies started with it.
pub(crate) fn set_paused(paused: bool) {
    with_game(|seen| seen.paused = Some(paused));
    let request = if paused {
        Request::Pause
    } else {
        Request::Resume
    };
    for game in game_line::play_games() {
        ask(game.id, request.clone());
    }
}

/// Run one tick of the paused game, and of any copies.
pub(crate) fn step() {
    for game in game_line::play_games() {
        ask(game.id, Request::Step { frames: 1 });
    }
}

fn ask(id: u64, request: Request) {
    let Ok(about) = serde_json::to_value(&request) else {
        return;
    };
    game_line::ask(id, game_play::QUESTION, about, move |answer| {
        let reply = answer
            .and_then(|value| serde_json::from_value::<Reply>(value).map_err(|e| e.to_string()));
        let mut seen = SEEN.lock();
        let Some(seen) = seen.as_mut().filter(|seen| seen.id == id) else {
            return;
        };
        match request {
            Request::Status => seen.status_ask.waiting = false,
            Request::Events => seen.events_ask.waiting = false,
            _ => {}
        }
        match reply {
            Ok(reply) => {
                seen.paused = Some(reply.paused);
                if let Some(events) = reply.events {
                    if seen.events.as_ref() != Some(&events) {
                        seen.events = Some(events);
                        seen.events_version += 1;
                    }
                }
            }
            Err(why) => tracing::debug!("Play's game did not answer: {why}"),
        }
    });
}
