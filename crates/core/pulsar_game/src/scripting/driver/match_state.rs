//! The match of the level being played: how long it has run, how it ended and
//! the phase it is in, and how players on other machines come to know it.
//!
//! The server keeps a [`MatchClock`] on the game mode's object. Clients have no
//! game mode, so the server tells them through a replicated state
//! ([`pulsar_class::replication::ReplicatedStateRegistration`]), and each keeps
//! a clock of its own on a plain entity that the `game::` natives read like the
//! server's.

use std::sync::Mutex;

use pulsar_class::replication::{has_authority, ReplicatedStateRegistration};
use pulsar_events::builtin::{MatchEnded, MatchPhaseChanged};
use pulsar_events::gamma::Channel;
use pulsar_scenedb::{Entity, World};
use pulsar_traits::builtin::GAME_MODE_ROLE;
use serde::{Deserialize, Serialize};

use super::ScriptDriver;

/// The replicated state's name.
pub(crate) const STATE: &str = "game.match";
/// The phase a match starts in.
pub(crate) const PHASE_PLAYING: &str = "playing";
/// The phase End Match moves it to.
pub(crate) const PHASE_OVER: &str = "over";
/// The longest phase name, in bytes.
const MAX_PHASE: usize = 64;
/// How often the server says the time again, seconds: what corrects a client's
/// clock and what who joins late starts from.
const SAY_EVERY: f64 = 1.0;
/// How long a client's clock runs on without hearing from the server, seconds.
const RUNS_ON: f64 = 3.0;

/// The match: the server's and a lone game's on the game mode's object, a
/// client's on the entity that holds what it [`Heard`].
#[derive(Clone, Debug)]
pub(crate) struct MatchClock {
    /// Game time when the game mode spawned, seconds.
    pub started: f64,
    /// The match's end: how long it ran and whether it was won.
    pub ended: Option<(f64, bool)>,
    pub phase: String,
    /// Game time when the phase began.
    pub phase_started: f64,
    /// Game time of the latest script frame, for [`news`], which sees the
    /// world alone.
    pub now: f64,
}

impl MatchClock {
    pub fn new(now: f64) -> Self {
        Self {
            started: now,
            ended: None,
            phase: PHASE_PLAYING.to_owned(),
            phase_started: now,
            now,
        }
    }

    /// A clock that had run `seconds` at `now`, ended with `won` if it had.
    pub fn resumed(now: f64, seconds: f64, won: Option<bool>) -> Self {
        let mut clock = Self::new(now);
        clock.started = now - seconds;
        clock.ended = won.map(|won| (seconds, won));
        if won.is_some() {
            clock.phase = PHASE_OVER.to_owned();
        }
        clock
    }

    /// The same, in the phase that was saved, if one was.
    pub fn in_phase(mut self, phase: Option<&str>, seconds: Option<f64>) -> Self {
        if let Some(phase) = phase {
            self.phase = phase.to_owned();
            self.phase_started = self.now - seconds.unwrap_or(0.0);
        }
        self
    }

    /// The first end counts.
    pub fn end(&mut self, now: f64, won: bool) {
        if self.ended.is_none() {
            self.ended = Some(((now - self.started).max(0.0), won));
        }
    }

    /// Seconds the match has run; it stops at the end.
    pub fn elapsed(&self, now: f64) -> f64 {
        match self.ended {
            Some((ran, _)) => ran,
            None => (now - self.started).max(0.0),
        }
    }

    /// Seconds the phase has lasted.
    pub fn phase_elapsed(&self, now: f64) -> f64 {
        (now - self.phase_started).max(0.0)
    }

    fn told(&self) -> Told {
        Told {
            phase: self.phase.clone(),
            seconds: self.elapsed(self.now),
            phase_seconds: self.phase_elapsed(self.now),
            won: self.ended.map(|(_, won)| won),
        }
    }
}

/// What the server says of the match.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Told {
    phase: String,
    seconds: f64,
    phase_seconds: f64,
    won: Option<bool>,
}

impl Told {
    /// Whether players who were told `before` need to hear this.
    fn is_news(&self, before: &Told) -> bool {
        self.phase != before.phase
            || self.won != before.won
            || self.seconds - before.seconds >= SAY_EVERY
            || self.phase_seconds - before.phase_seconds >= SAY_EVERY
            // A clock that went back was set anew.
            || self.seconds < before.seconds
            || self.phase_seconds < before.phase_seconds
    }
}

/// What the players were last told, beside the server's clock.
#[derive(Default)]
struct Said(Mutex<Option<Told>>);

/// On a client: what the server said last.
#[derive(Clone, Debug)]
struct Heard {
    told: Told,
    /// Game time it arrived at; `None` until a script frame saw it.
    at: Option<f64>,
    /// The phase and whether it was over, as scripts were last told.
    announced: Option<(String, bool)>,
}

/// `ReplicatedStateRegistration::news`.
fn news(world: &World, anew: bool, say: &mut dyn FnMut(u64, Vec<u8>)) {
    let Some((entity, clock)) = world.query::<&MatchClock>().next() else {
        if anew {
            say(0, Vec::new());
        }
        return;
    };
    let told = clock.told();
    let said = world.get::<Said>(entity);
    if !anew {
        if let Some(said) = &said {
            let said = said.0.lock().unwrap_or_else(|p| p.into_inner());
            if said.as_ref().is_some_and(|before| !told.is_news(before)) {
                return;
            }
        }
    }
    match serde_json::to_vec(&told) {
        Ok(bytes) => say(0, bytes),
        Err(error) => return tracing::error!("The match cannot be told: {error}"),
    }
    // Without the memory yet, it is said again at the next send.
    if let Some(said) = said {
        *said.0.lock().unwrap_or_else(|p| p.into_inner()) = Some(told);
    }
}

/// `ReplicatedStateRegistration::hear`.
fn hear(world: &mut World, _key: u64, piece: &[u8]) -> Result<bool, String> {
    if has_authority(world) {
        return Err("only players are told".into());
    }
    let holder = world.query::<&Heard>().next().map(|(entity, _)| entity);
    if piece.is_empty() {
        if let Some(holder) = holder {
            world.despawn(holder);
        }
        return Ok(true);
    }
    let told: Told = serde_json::from_slice(piece).map_err(|_| "this is no match")?;
    let usable =
        told.seconds.is_finite() && told.phase_seconds.is_finite() && told.phase.len() <= MAX_PHASE;
    if !usable {
        return Err("this is no match".into());
    }
    let (holder, announced) = match holder {
        Some(holder) => {
            let heard = world.get::<Heard>(holder);
            (holder, heard.and_then(|heard| heard.announced.clone()))
        }
        None => (world.spawn(), None),
    };
    world.insert(
        holder,
        Heard {
            told,
            at: None,
            announced,
        },
    );
    Ok(true)
}

pulsar_plugins::inventory::submit! {
    ReplicatedStateRegistration {
        origin: pulsar_plugins::engine_origin!(),
        name: STATE,
        news,
        hear,
    }
}

impl ScriptDriver {
    /// `game::set_match_phase`. The server alone decides it.
    pub(crate) fn set_match_phase(&mut self, world: &mut World, phase: String) {
        if !self.authority {
            return;
        }
        if phase.is_empty() || phase.len() > MAX_PHASE {
            tracing::warn!("A match phase is 1 to {MAX_PHASE} bytes long; unchanged");
            return;
        }
        let now = self.runtime.time();
        let Some(mode) = self.role_entity(GAME_MODE_ROLE) else {
            tracing::warn!("A level with no game mode has no match phase");
            return;
        };
        let Some(mut clock) = world.get_mut::<MatchClock>(mode) else {
            return;
        };
        if clock.phase == phase {
            return;
        }
        let previous = std::mem::replace(&mut clock.phase, phase.clone());
        clock.phase_started = now;
        drop(clock);
        self.publish(Channel::Global, MatchPhaseChanged { phase, previous });
    }

    /// Once a script frame: keep the server's clock ready to be told, and make
    /// a client's from what it heard.
    pub(super) fn run_match_state(&mut self, world: &mut World) {
        let now = self.runtime.time();
        if self.authority {
            // What a session as a client left in a world that stayed.
            let left: Vec<Entity> = world.query::<&Heard>().map(|(entity, _)| entity).collect();
            for entity in left {
                world.despawn(entity);
            }
            let Some(mode) = self.role_entity(GAME_MODE_ROLE) else {
                return;
            };
            if world.get::<MatchClock>(mode).is_some() && world.get::<Said>(mode).is_none() {
                world.insert(mode, Said::default());
            }
            if let Some(mut clock) = world.get_mut::<MatchClock>(mode) {
                clock.now = now;
            }
            return;
        }
        let Some((holder, mut heard)) = world
            .query::<&Heard>()
            .next()
            .map(|(entity, heard)| (entity, heard.clone()))
        else {
            return;
        };
        let at = *heard.at.get_or_insert(now);
        let told = &heard.told;
        let since = (now - at).clamp(0.0, RUNS_ON);
        let ran = if told.won.is_some() { 0.0 } else { since };
        let clock = MatchClock::resumed(now, told.seconds + ran, told.won)
            .in_phase(Some(&told.phase), Some(told.phase_seconds + since));
        let state = (told.phase.clone(), told.won.is_some());
        let won = told.won;
        world.insert(holder, clock);
        let before = heard.announced.replace(state.clone());
        world.insert(holder, heard);
        if before.as_ref() == Some(&state) {
            return;
        }
        let (phase, over) = state;
        let previous = before.as_ref().map(|(phase, _)| phase.clone());
        if previous.as_ref() != Some(&phase) {
            let previous = previous.unwrap_or_default();
            self.publish(Channel::Global, MatchPhaseChanged { phase, previous });
        }
        // Only an end that happened while this player was here.
        if let (true, Some((_, false)), Some(won)) = (over, before, won) {
            self.publish(Channel::Global, MatchEnded { won });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(world: &World, anew: bool) -> Vec<Vec<u8>> {
        let mut pieces = Vec::new();
        news(world, anew, &mut |_, bytes| pieces.push(bytes));
        pieces
    }

    fn client() -> World {
        let mut world = World::new();
        pulsar_class::replication::mirror_server(&mut world, 1);
        world
    }

    #[test]
    fn players_are_told_of_changes_and_now_and_then_of_the_time() {
        let mut world = World::new();
        assert_eq!(said(&world, true), [Vec::<u8>::new()], "no match");
        let mode = world.spawn();
        world.insert(mode, MatchClock::new(0.0));
        world.insert(mode, Said::default());
        assert_eq!(said(&world, false).len(), 1);
        assert_eq!(said(&world, false).len(), 0, "nothing new");
        world.get_mut::<MatchClock>(mode).unwrap().now = 0.5;
        assert_eq!(said(&world, false).len(), 0);
        world.get_mut::<MatchClock>(mode).unwrap().now = 1.5;
        assert_eq!(said(&world, false).len(), 1, "the time again");
        world.get_mut::<MatchClock>(mode).unwrap().phase = "overtime".into();
        assert_eq!(said(&world, false).len(), 1, "the phase at once");
        assert_eq!(said(&world, true).len(), 1, "all anew");
    }

    #[test]
    fn a_match_that_was_saved_comes_back_in_its_phase() {
        let clock = MatchClock::resumed(100.0, 40.0, None).in_phase(Some("overtime"), Some(5.0));
        assert_eq!(clock.phase, "overtime");
        assert_eq!(clock.elapsed(101.0), 41.0);
        assert_eq!(clock.phase_elapsed(101.0), 6.0);
        // A save from before there were phases.
        let old = MatchClock::resumed(100.0, 40.0, Some(true)).in_phase(None, None);
        assert_eq!(old.phase, PHASE_OVER);
    }

    #[test]
    fn a_client_keeps_what_it_heard_last() {
        let told = |phase: &str| {
            serde_json::to_vec(&Told {
                phase: phase.into(),
                seconds: 3.0,
                phase_seconds: 1.0,
                won: None,
            })
            .unwrap()
        };
        let mut world = client();
        hear(&mut world, 0, &told("waiting")).unwrap();
        hear(&mut world, 0, &told("playing")).unwrap();
        let heard: Vec<_> = world.query::<&Heard>().map(|(_, h)| h.clone()).collect();
        assert_eq!(heard.len(), 1);
        assert_eq!(heard[0].told.phase, "playing");
        assert!(hear(&mut world, 0, b"nonsense").is_err());
        hear(&mut world, 0, &[]).unwrap();
        assert!(world.query::<&Heard>().next().is_none());
        assert!(
            hear(&mut World::new(), 0, &told("playing")).is_err(),
            "a server is told nothing"
        );
    }
}
