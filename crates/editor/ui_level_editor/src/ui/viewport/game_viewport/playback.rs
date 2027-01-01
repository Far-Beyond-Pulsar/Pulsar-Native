//! Playing a tool's timed input (`level_editor_play_input`) into the running
//! game, frame by frame, through the functions that forward a person's input
//! (`GameViewport::forward` and `let_go_of`).
//!
//! The tab looks at the playback each time it looks after the game
//! ([`GameViewport::drive`]), painted or not. Time is counted from the first
//! frame the game's thread runs, and a key or button stays down, or up, for a
//! moment at least ([`HOLD_FRAMES`] and [`HOLD_TIME`]), so that the game does
//! not miss a short press. Whatever the steps still hold down when the
//! playback ends, for any reason, is let go.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use pulsar_pie_abi::{input_kind, InputEvent};

use super::GameViewport;
use crate::state::{PlayInput, PlayInputOutcome};

/// The frames of the game's thread that pass at least between a press and its
/// release, and after the last step. One would not do: an event sent while a
/// frame is being computed is only read by the one after it.
pub(super) const HOLD_FRAMES: u64 = 2;
/// The time that passes at least as well. The simulation steps 60 times a
/// second, so on a fast display [`HOLD_FRAMES`] can hold none of its steps.
pub(super) const HOLD_TIME: Duration = Duration::from_millis(34);

fn is_press(event: &InputEvent) -> bool {
    matches!(event.kind, input_kind::KEY | input_kind::MOUSE_BUTTON)
}

fn same_key(a: &InputEvent, b: &InputEvent) -> bool {
    (a.kind, a.button_or_key) == (b.kind, b.button_or_key)
}

/// The game's frame and the time something was sent in.
#[derive(Clone, Copy)]
struct Sent {
    frame: u64,
    at: Instant,
}

impl Sent {
    /// Whether the game has had its moment with it.
    fn is_past(self, now: Instant, frame: u64) -> bool {
        frame >= self.frame + HOLD_FRAMES && now.duration_since(self.at) >= HOLD_TIME
    }
}

/// A [`PlayInput`] on its way into the game.
pub(super) struct Playback {
    call: PlayInput,
    /// How many steps have reached the game.
    next: usize,
    /// When the first step's clock began.
    started: Option<Sent>,
    /// The latest step sent, and the game's latest frame seen.
    sent: Option<Sent>,
    frame: u64,
    /// Whether the game's simulation was paused at any look.
    paused: bool,
    /// What the steps last did to each key and button, and when.
    keys: Vec<(InputEvent, Sent)>,
}

impl Playback {
    pub(super) fn new(call: PlayInput) -> Self {
        Self {
            call,
            next: 0,
            started: None,
            sent: None,
            frame: 0,
            paused: false,
            keys: Vec::new(),
        }
    }

    /// Whether the steps hold this key or button down.
    pub(super) fn holds(&self, event: &InputEvent) -> bool {
        self.keys
            .iter()
            .any(|(last, _)| same_key(last, event) && last.pressed != 0)
    }

    /// What is due at `now`, in the order of the steps, when the game's thread
    /// has run `frame` frames. Nothing before the first.
    pub(super) fn advance(&mut self, now: Instant, frame: u64) -> Vec<InputEvent> {
        let mut due = Vec::new();
        if frame == 0 {
            return due;
        }
        self.frame = frame;
        let sent = Sent { frame, at: now };
        let start = self.started.get_or_insert(sent).at;
        while let Some(step) = self.call.steps.get(self.next) {
            // A change right after the last one of the same key waits.
            let too_soon = step.events.iter().any(|event| {
                is_press(event)
                    && self.keys.iter().any(|(last, when)| {
                        same_key(last, event)
                            && last.pressed != event.pressed
                            && !when.is_past(now, frame)
                    })
            });
            if now.duration_since(start) < step.at || too_soon {
                break;
            }
            for event in &step.events {
                if is_press(event) {
                    self.keys.retain(|(last, _)| !same_key(last, event));
                    self.keys.push((*event, sent));
                }
                due.push(*event);
            }
            self.next += 1;
            self.sent = Some(sent);
        }
        due
    }

    /// Whether every step has been sent and the game has had its moment since.
    pub(super) fn is_over(&self, now: Instant, frame: u64) -> bool {
        self.all_sent() && self.sent.is_some_and(|sent| sent.is_past(now, frame))
    }

    fn all_sent(&self) -> bool {
        self.next == self.call.steps.len()
    }

    /// The caller no longer waits.
    fn is_cancelled(&self) -> bool {
        self.call.cancel.load(Ordering::Relaxed)
    }

    fn outcome(&self, now: Instant, game_stopped: bool) -> PlayInputOutcome {
        PlayInputOutcome {
            played: self.next,
            total: self.call.steps.len(),
            frames: self.started.map_or(0, |start| self.frame - start.frame),
            seconds: self
                .started
                .map_or(0.0, |start| now.duration_since(start.at).as_secs_f64()),
            paused: self.paused,
            game_stopped,
        }
    }
}

impl GameViewport {
    /// Take a waiting call and play what is due of the one being played.
    pub(super) fn play_input(&mut self) {
        let (waiting, stopping) = {
            let state = self.shared_state.read();
            let pie = &state.play.pie;
            (
                pie.pending_input.is_some(),
                pie.stop_requested || pie.restore_after_stop,
            )
        };
        if waiting && self.playback.is_none() {
            let call = self.shared_state.write().play.pie.pending_input.take();
            self.playback = call.map(Playback::new);
        }
        if self.playback.is_none() {
            return;
        }
        let game = self.game.as_ref().filter(|_| !stopping).map(|game| {
            let status = game.status();
            (status.frames, status.paused)
        });
        self.step_playback(Instant::now(), game);
    }

    /// One look at the playback. `game`: the frames the running game has shown
    /// and whether it is paused, `None` when there is no game to play into.
    pub(super) fn step_playback(&mut self, now: Instant, game: Option<(u64, bool)>) {
        let Some(mut playback) = self.playback.take() else {
            return;
        };
        let Some((frame, paused)) = game else {
            self.playback = Some(playback);
            self.end_playback("the game stopped");
            return;
        };
        if playback.is_cancelled() {
            self.playback = Some(playback);
            self.cut_short("the call gave up waiting", false);
            return;
        }
        playback.paused |= paused;
        for event in playback.advance(now, frame) {
            self.forward(event);
        }
        if playback.is_over(now, frame) {
            let outcome = playback.outcome(now, false);
            self.let_go_of(|held| playback.holds(held));
            let _ = playback.call.reply.send(Ok(outcome));
        } else {
            self.playback = Some(playback);
        }
    }

    /// The game is going: end the playback, if one is on. With every step
    /// already in it the call did what it was asked (a step may be what quit
    /// the game); otherwise it fails.
    pub(super) fn end_playback(&mut self, why: &str) {
        self.cut_short(why, true);
    }

    /// End the playback early: let go of what it holds down and tell its
    /// caller.
    fn cut_short(&mut self, why: &str, game_stopped: bool) {
        let Some(playback) = self.playback.take() else {
            return;
        };
        self.let_go_of(|held| playback.holds(held));
        let answer = if game_stopped && playback.all_sent() {
            Ok(playback.outcome(Instant::now(), true))
        } else {
            Err(format!(
                "{why} after {} of {} steps had reached the game; what they held down was let go",
                playback.next,
                playback.call.steps.len()
            ))
        };
        let _ = playback.call.reply.send(answer);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;
    use std::sync::mpsc::{channel, Receiver};
    use std::sync::Arc;
    use std::time::Duration;

    use gpui::{AppContext as _, TestAppContext};

    use super::*;
    use crate::state::{LevelEditorState, PlayStep};

    type Answer = Receiver<Result<PlayInputOutcome, String>>;

    fn key(code: u32, pressed: u32) -> InputEvent {
        InputEvent {
            kind: input_kind::KEY,
            x: 0.0,
            y: 0.0,
            button_or_key: code,
            pressed,
            delta: 0.0,
        }
    }

    fn call(steps: &[(u64, InputEvent)]) -> (PlayInput, Answer) {
        let (reply, answer) = channel();
        let steps = steps
            .iter()
            .map(|&(millis, event)| PlayStep {
                at: Duration::from_millis(millis),
                events: vec![event],
            })
            .collect();
        let call = PlayInput {
            steps: Arc::new(steps),
            cancel: Arc::new(AtomicBool::new(false)),
            reply,
        };
        (call, answer)
    }

    fn sent(events: Vec<InputEvent>) -> Vec<(u32, u32)> {
        events
            .iter()
            .map(|event| (event.button_or_key, event.pressed))
            .collect()
    }

    #[test]
    fn steps_are_sent_in_order_at_their_times_from_the_first_frame() {
        let (call, _answer) = call(&[(0, key(1, 1)), (100, key(2, 1)), (100, key(3, 1))]);
        let mut playback = Playback::new(call);
        let start = Instant::now();
        let at = |millis| start + Duration::from_millis(millis);
        // The game has shown nothing: the clock has not begun.
        assert!(playback.advance(at(0), 0).is_empty());
        assert_eq!(sent(playback.advance(at(500), 1)), [(1, 1)]);
        assert!(playback.advance(at(599), 5).is_empty());
        assert_eq!(sent(playback.advance(at(600), 6)), [(2, 1), (3, 1)]);
        assert!(!playback.is_over(at(700), 7));
        assert!(!playback.is_over(at(610), 8));
        assert!(playback.advance(at(700), 8).is_empty());
        assert!(playback.is_over(at(700), 8));
        let outcome = playback.outcome(at(700), false);
        assert_eq!((outcome.played, outcome.total, outcome.frames), (3, 3, 7));
        assert!((outcome.seconds - 0.2).abs() < 1e-9);
    }

    #[test]
    fn a_tap_and_a_second_tap_each_last_in_frames_and_time_and_keep_the_order() {
        let (call, _answer) = call(&[
            (0, key(1, 1)),
            (0, key(1, 0)),
            (0, key(1, 1)),
            (0, key(2, 1)),
        ]);
        let mut playback = Playback::new(call);
        let start = Instant::now();
        let after = |moments: u32| start + HOLD_TIME * moments;
        assert_eq!(sent(playback.advance(after(0), 4)), [(1, 1)]);
        // Enough time but one frame, then enough frames but too little time.
        assert!(playback.advance(after(1), 5).is_empty());
        assert!(playback.advance(start, 9).is_empty());
        assert_eq!(sent(playback.advance(after(1), 9)), [(1, 0)]);
        // Up for its moment too, before it goes down again.
        assert!(playback.advance(after(1), 10).is_empty());
        assert_eq!(sent(playback.advance(after(2), 11)), [(1, 1), (2, 1)]);
        assert!(playback.holds(&key(1, 0)) && playback.holds(&key(2, 0)));
    }

    #[test]
    fn a_playback_is_not_over_while_the_game_has_run_no_frame() {
        let (call, _answer) = call(&[(0, key(1, 1))]);
        let mut playback = Playback::new(call);
        let now = Instant::now();
        assert!(playback.advance(now, 0).is_empty());
        assert!(!playback.is_over(now + HOLD_TIME, 0));
    }

    fn viewport(cx: &mut TestAppContext) -> gpui::Entity<GameViewport> {
        cx.update(ui::init);
        let state = Arc::new(parking_lot::RwLock::new(LevelEditorState::new()));
        cx.update(|cx| cx.new(|cx| GameViewport::new(state, cx)))
    }

    fn held(game: &GameViewport) -> Vec<u32> {
        game.held.iter().map(|event| event.button_or_key).collect()
    }

    #[gpui::test]
    fn the_end_lets_go_of_what_the_steps_hold_and_not_of_the_persons_keys(cx: &mut TestAppContext) {
        let (call, answer) = call(&[(0, key(1, 1))]);
        viewport(cx).update(cx, |game, _| {
            game.forward(key(9, 1));
            game.playback = Some(Playback::new(call));
            let now = Instant::now();
            game.step_playback(now, Some((1, false)));
            assert_eq!(held(game), [9, 1]);
            game.step_playback(now + HOLD_TIME, Some((3, false)));
            assert_eq!(held(game), [9]);
            assert!(game.playback.is_none());
        });
        assert_eq!(answer.recv().unwrap().unwrap().played, 1);
    }

    #[gpui::test]
    fn letting_go_for_the_person_leaves_what_the_steps_hold(cx: &mut TestAppContext) {
        let (call, _answer) = call(&[(0, key(1, 1)), (60_000, key(1, 0))]);
        viewport(cx).update(cx, |game, _| {
            game.playback = Some(Playback::new(call));
            game.step_playback(Instant::now(), Some((1, false)));
            game.forward(key(9, 1));
            // What the tab does when its window is no longer in front.
            game.let_go();
            assert_eq!(held(game), [1]);
        });
    }

    #[gpui::test]
    fn every_early_end_lets_go_and_says_why(cx: &mut TestAppContext) {
        let game = viewport(cx);
        type End = fn(&mut GameViewport, &PlayInput);
        let ends: [(End, &str); 3] = [
            (
                |game, _| game.step_playback(Instant::now(), None),
                "the game stopped",
            ),
            (
                |game, call| {
                    call.cancel.store(true, Ordering::Relaxed);
                    game.step_playback(Instant::now(), Some((2, false)));
                },
                "gave up",
            ),
            // A Stop, as the tab handles it.
            (|game, _| game.stop_game(), "the game stopped"),
        ];
        for (end, why) in ends {
            let (call, answer) = call(&[(0, key(1, 1)), (60_000, key(1, 0))]);
            game.update(cx, |game, _| {
                game.playback = Some(Playback::new(call.clone()));
                game.step_playback(Instant::now(), Some((1, false)));
                assert_eq!(held(game), [1]);
                end(game, &call);
                assert_eq!(held(game), [0u32; 0], "{why}");
                assert!(game.playback.is_none(), "{why}");
            });
            let error = answer.recv().unwrap().unwrap_err();
            assert!(error.contains(why), "{error}");
            assert!(error.contains("1 of 2 steps"), "{error}");
        }
    }

    #[gpui::test]
    fn a_game_that_stops_after_the_last_step_is_not_a_failure(cx: &mut TestAppContext) {
        let (call, answer) = call(&[(0, key(1, 1))]);
        viewport(cx).update(cx, |game, _| {
            game.playback = Some(Playback::new(call));
            game.step_playback(Instant::now(), Some((1, true)));
            game.step_playback(Instant::now(), None);
            assert_eq!(held(game), [0u32; 0]);
        });
        let done = answer.recv().unwrap().unwrap();
        assert!(done.game_stopped && done.paused);
        assert_eq!((done.played, done.total), (1, 1));
    }

    #[gpui::test]
    fn a_caller_that_gives_up_after_the_last_step_is_not_told_the_game_stopped(
        cx: &mut TestAppContext,
    ) {
        let (call, answer) = call(&[(0, key(1, 1))]);
        viewport(cx).update(cx, |game, _| {
            game.playback = Some(Playback::new(call.clone()));
            game.step_playback(Instant::now(), Some((1, false)));
            call.cancel.store(true, Ordering::Relaxed);
            game.step_playback(Instant::now(), Some((1, false)));
            assert_eq!(held(game), [0u32; 0]);
        });
        let error = answer.recv().unwrap().unwrap_err();
        assert!(error.contains("gave up"), "{error}");
    }

    #[gpui::test]
    fn a_call_taken_with_no_game_is_answered_at_once(cx: &mut TestAppContext) {
        let (call, answer) = call(&[(0, key(1, 1))]);
        viewport(cx).update(cx, |game, _| {
            game.shared_state.write().play.pie.pending_input = Some(call);
            game.play_input();
            assert!(game.shared_state.read().play.pie.pending_input.is_none());
            assert_eq!(held(game), [0u32; 0]);
        });
        let error = answer.recv().unwrap().unwrap_err();
        assert!(error.contains("0 of 1 steps"), "{error}");
    }
}
