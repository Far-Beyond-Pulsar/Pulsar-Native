//! A tool's reads of the running game (`level_editor_play_inspect`) and its
//! method calls (`level_editor_play_call`). The Game tab passes them to the
//! game's thread, which answers between two frames and keeps the reads that
//! wait for a condition, looking after each frame.

use std::sync::atomic::Ordering;
use std::time::Instant;

use pulsar_game_link::query::{Inspect, Request};
use serde_json::{json, Value};

use super::game_thread::Stage;
use super::GameViewport;
use crate::state::{PlayCall, PlayInspect};

/// How often a wait for an object that is not in the game looks again: it is
/// found by name among all objects.
const SEARCH_AGAIN: std::time::Duration = std::time::Duration::from_millis(100);

/// Puts a request to the game and reads its answer.
pub(super) type Ask<'a> = dyn FnMut(&str) -> Result<Value, String> + 'a;

struct Waiting {
    call: PlayInspect,
    since: Instant,
    next_look: Instant,
    /// How the condition stood at the last look.
    last: Value,
}

/// The reads that wait, on the game's thread.
#[derive(Default)]
pub(super) struct Inspections {
    waiting: Vec<Waiting>,
}

fn put(ask: &mut Ask<'_>, query: &Inspect, only_when_met: bool) -> Result<Value, String> {
    let request = Request::Inspect(Inspect {
        only_when_met,
        ..query.clone()
    });
    let request = serde_json::to_string(&request).map_err(|error| error.to_string())?;
    ask(&request)
}

fn is_met(answer: &Value) -> bool {
    answer["condition"]["met"] == true
}

fn waited(mut answer: Value, since: Instant, now: Instant) -> Value {
    let seconds = now.duration_since(since).as_secs_f64();
    answer["waited_seconds"] = ((seconds * 1000.0).round() / 1000.0).into();
    answer
}

impl Waiting {
    /// Keep what the answer says of the condition, and the object it was
    /// found on so that the next look need not search for it.
    fn note(&mut self, answer: &Value, now: Instant) {
        self.last = answer["condition"].clone();
        let id = self.last["object_id"].as_str().map(str::to_owned);
        self.next_look = if id.is_some() {
            now
        } else {
            now + SEARCH_AGAIN
        };
        if let Some(condition) = &mut self.call.query.condition {
            condition.pinned = id;
        }
    }
}

impl Inspections {
    /// Answer `call`, or keep it until its condition holds.
    pub(super) fn begin(&mut self, call: PlayInspect, now: Instant, ask: &mut Ask<'_>) {
        if call.cancel.load(Ordering::Relaxed) {
            return;
        }
        let waits = call.query.condition.is_some() && !call.wait.is_zero();
        let answer = put(ask, &call.query, waits);
        match answer {
            Ok(answer) if waits && !is_met(&answer) => {
                let mut waiting = Waiting {
                    call,
                    since: now,
                    next_look: now,
                    last: Value::Null,
                };
                waiting.note(&answer, now);
                self.waiting.push(waiting);
            }
            answer => {
                let answer = answer.map(|it| if waits { waited(it, now, now) } else { it });
                let _ = call.reply.send(answer);
            }
        }
    }

    /// Look at what each waiting call waits for, after a frame.
    pub(super) fn look(&mut self, now: Instant, ask: &mut Ask<'_>) {
        self.waiting.retain_mut(|waiting| {
            if waiting.call.cancel.load(Ordering::Relaxed) {
                return false;
            }
            let over = now.duration_since(waiting.since) >= waiting.call.wait;
            if !over && now < waiting.next_look {
                return true;
            }
            // At the limit the whole answer, whether or not it came.
            let answer = put(ask, &waiting.call.query, !over);
            match answer {
                Ok(answer) if !over && !is_met(&answer) => {
                    waiting.note(&answer, now);
                    true
                }
                answer => {
                    let answer = answer.map(|it| waited(it, waiting.since, now));
                    let _ = waiting.call.reply.send(answer);
                    false
                }
            }
        });
    }

    /// The game is going: tell every waiting call.
    pub(super) fn end(&mut self, why: &str) {
        let now = Instant::now();
        for waiting in self.waiting.drain(..) {
            let mut condition = waiting.last;
            condition["met"] = false.into();
            let answer = json!({ "condition": condition, "game_ended": why });
            let _ = waiting
                .call
                .reply
                .send(Ok(waited(answer, waiting.since, now)));
        }
    }
}

/// Run `call`, unless its caller gave up on it or the game has `ended`.
pub(super) fn run_call(call: PlayCall, ended: Option<&str>, ask: &mut Ask<'_>) {
    if call.taken.swap(true, Ordering::SeqCst) {
        return;
    }
    let answer = match ended {
        Some(why) => Err(format!("{why}; no method was run")),
        None => serde_json::to_string(&Request::Call(call.call))
            .map_err(|error| error.to_string())
            .and_then(|request| ask(&request)),
    };
    let _ = call.reply.send(answer);
}

impl GameViewport {
    /// Pass waiting reads and calls on to the game.
    pub(super) fn send_inspects(&mut self) {
        let stopping = {
            let state = self.shared_state.read();
            let pie = &state.play.pie;
            if pie.pending_inspects.is_empty() && pie.pending_calls.is_empty() {
                return;
            }
            pie.stop_requested || pie.restore_after_stop
        };
        let (reads, calls) = {
            let mut state = self.shared_state.write();
            let pie = &mut state.play.pie;
            (
                std::mem::take(&mut pie.pending_inspects),
                std::mem::take(&mut pie.pending_calls),
            )
        };
        let game = match &self.game {
            // It reads no command until it has started, which can take
            // longer than the caller waits.
            Some(game) if !stopping => match game.status().stage {
                Stage::Running { .. } => Ok(game),
                _ => Err("the game is still starting; try again in a moment"),
            },
            _ => Err("the game stopped before it was asked"),
        };
        for read in reads {
            match game {
                Ok(game) => game.inspect(read),
                Err(why) => {
                    let _ = read.reply.send(Err(why.into()));
                }
            }
        }
        for call in calls {
            match game {
                Ok(game) => game.call(call),
                Err(why) => run_call(call, Some(why), &mut |_| Err(why.into())),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc::{channel, Receiver};
    use std::sync::Arc;
    use std::time::Duration;

    use pulsar_game_link::query::{Condition, Op};

    use super::*;

    type Answer = Receiver<Result<Value, String>>;

    fn call(wait: Duration, condition: bool) -> (PlayInspect, Answer) {
        let (reply, answer) = channel();
        let condition = condition.then(|| Condition {
            object: "door".into(),
            variable: Some("open".into()),
            component: None,
            field: None,
            op: Op::Equals,
            value: true.into(),
            pinned: None,
        });
        let call = PlayInspect {
            query: Inspect {
                condition,
                ..Default::default()
            },
            wait,
            cancel: Arc::new(AtomicBool::new(false)),
            reply,
        };
        (call, answer)
    }

    /// A game whose condition holds once `met` says so; it counts the
    /// requests and remembers the last.
    struct Game {
        met: bool,
        asked: Vec<Value>,
    }

    impl Game {
        fn new() -> Self {
            Self {
                met: false,
                asked: Vec::new(),
            }
        }

        fn ask(&mut self) -> impl FnMut(&str) -> Result<Value, String> + '_ {
            |request| {
                self.asked.push(serde_json::from_str(request).unwrap());
                Ok(json!({ "condition": { "met": self.met, "object_id": "d1" } }))
            }
        }

        fn last(&self) -> &Value {
            &self.asked.last().unwrap()["inspect"]
        }
    }

    #[test]
    fn a_read_without_a_wait_is_answered_at_once() {
        for (wait, condition) in [(Duration::ZERO, true), (Duration::from_secs(5), false)] {
            let (call, answer) = call(wait, condition);
            let mut waits = Inspections::default();
            let mut game = Game::new();
            waits.begin(call, Instant::now(), &mut game.ask());
            assert!(answer.try_recv().unwrap().is_ok());
            assert_eq!(game.last()["only_when_met"], false);
            assert!(waits.waiting.is_empty());
        }
    }

    #[test]
    fn a_wait_ends_when_the_condition_holds_or_at_its_limit() {
        let start = Instant::now();
        let at = |millis| start + Duration::from_millis(millis);
        let mut game = Game::new();
        let mut waits = Inspections::default();
        let (first, met) = call(Duration::from_secs(1), true);
        let (second, also) = call(Duration::from_secs(2), true);
        waits.begin(first, start, &mut game.ask());
        waits.begin(second, start, &mut game.ask());
        waits.look(at(16), &mut game.ask());
        assert!(met.try_recv().is_err());
        // The object found is asked for by its id from then on.
        assert_eq!(game.last()["condition"]["pinned"], "d1");
        assert_eq!(game.last()["only_when_met"], true);

        game.met = true;
        waits.look(at(32), &mut game.ask());
        let answer = met.try_recv().unwrap().unwrap();
        assert_eq!(answer["condition"]["met"], true);
        assert_eq!(answer["waited_seconds"], 0.032);
        assert!(also.try_recv().is_ok());
        assert!(waits.waiting.is_empty());

        game.met = false;
        let (late, answer) = call(Duration::from_millis(100), true);
        waits.begin(late, start, &mut game.ask());
        waits.look(at(100), &mut game.ask());
        assert_eq!(game.last()["only_when_met"], false, "the whole answer");
        assert_eq!(
            answer.try_recv().unwrap().unwrap()["condition"]["met"],
            false
        );
    }

    #[test]
    fn a_game_that_ends_answers_what_waits_and_a_cancelled_wait_is_dropped() {
        let mut game = Game::new();
        let mut waits = Inspections::default();
        let (ended, answer) = call(Duration::from_secs(60), true);
        let (given_up, gone) = call(Duration::from_secs(60), true);
        let cancel = given_up.cancel.clone();
        waits.begin(ended, Instant::now(), &mut game.ask());
        waits.begin(given_up, Instant::now(), &mut game.ask());
        cancel.store(true, Ordering::Relaxed);
        waits.look(Instant::now(), &mut game.ask());
        assert!(gone.try_recv().is_err());
        assert_eq!(waits.waiting.len(), 1);

        waits.end("the game quit");
        let done = answer.try_recv().unwrap().unwrap();
        assert_eq!(done["game_ended"], "the game quit");
        assert_eq!(done["condition"]["met"], false);
        assert_eq!(done["condition"]["object_id"], "d1");
    }

    #[test]
    fn a_method_call_runs_once_and_not_after_it_was_given_up_or_the_game_ended() {
        let method = || {
            let (reply, answer) = channel();
            let call = PlayCall {
                call: Default::default(),
                taken: Arc::new(AtomicBool::new(false)),
                reply,
            };
            (call, answer)
        };
        let mut game = Game::new();

        let (call, answer) = method();
        let taken = call.taken.clone();
        run_call(call, None, &mut game.ask());
        assert!(answer.try_recv().unwrap().is_ok());
        assert!(taken.load(Ordering::SeqCst));
        assert!(game.asked[0].get("call").is_some());

        let (call, answer) = method();
        call.taken.store(true, Ordering::SeqCst);
        run_call(call, None, &mut game.ask());
        assert!(answer.try_recv().is_err());

        let (call, answer) = method();
        run_call(call, Some("the game quit"), &mut game.ask());
        let error = answer.try_recv().unwrap().unwrap_err();
        assert!(error.contains("no method was run"), "{error}");
        assert_eq!(game.asked.len(), 1);
    }

    #[test]
    fn an_error_of_the_game_ends_the_wait_with_it() {
        let (call, answer) = call(Duration::from_secs(60), true);
        let mut waits = Inspections::default();
        waits.begin(call, Instant::now(), &mut |_| Err("no variable".into()));
        assert_eq!(answer.try_recv().unwrap().unwrap_err(), "no variable");
        assert!(waits.waiting.is_empty());
    }
}
