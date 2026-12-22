//! Client-side prediction and server reconciliation for an entity the client
//! controls.
//!
//! The client applies each input to its own copy of the entity at once
//! (prediction) and sends the input to the server. The server applies inputs
//! in tick order and reports, with every state it sends, the tick of the
//! newest input it applied (`input_ack`). When a state arrives the client:
//!
//! 1. throws away the inputs the server has applied (tick <= `input_ack`),
//! 2. takes the server's state as the truth *after* that input,
//! 3. replays the inputs the server has not seen yet on top of it,
//! 4. compares the result with what it had predicted. The difference (the
//!    *error*) is not shown as a jump: it is added to a visual offset that
//!    decays exponentially (half-life `smooth_half_life_s`), so the entity
//!    glides to the corrected path. An error beyond `snap_distance` snaps
//!    (teleport, respawn); one below `deadband` is ignored.
//!
//! The simulation must be deterministic and the same on both sides:
//! `Simulation::step(state, input)` is the whole contract. Memory is bounded:
//! at most `max_history` unacknowledged inputs are kept (the oldest is
//! dropped, and counted, when the server stops answering).

use std::collections::VecDeque;

/// One deterministic step of a controlled entity.
pub trait Simulation {
    type Input: Clone;
    /// Advance `state` (the entity's lanes) by one input.
    fn step(&self, state: &mut [f64], input: &Self::Input);
}

#[derive(Clone, Copy, Debug)]
pub struct PredictConfig {
    /// Inputs kept until acknowledged.
    pub max_history: usize,
    /// Visual error halves every this many seconds.
    pub smooth_half_life_s: f64,
    /// Errors (largest lane difference) below this are ignored.
    pub deadband: f64,
    /// Errors above this snap instead of gliding.
    pub snap_distance: f64,
}

impl Default for PredictConfig {
    fn default() -> Self {
        PredictConfig {
            max_history: 256,
            smooth_half_life_s: 0.08,
            deadband: 1e-4,
            snap_distance: 5.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct PredictStats {
    pub reconciles: u64,
    pub corrections: u64,
    pub snaps: u64,
    pub replayed: u64,
    pub history_overflow: u64,
    pub last_error: f64,
    pub max_error: f64,
}

pub struct Predictor<S: Simulation> {
    sim: S,
    cfg: PredictConfig,
    state: Vec<f64>,
    offset: Vec<f64>,
    history: VecDeque<(u32, S::Input)>,
    acked: u32,
    scratch: Vec<f64>,
    stats: PredictStats,
}

impl<S: Simulation> Predictor<S> {
    pub fn new(sim: S, initial: &[f64], cfg: PredictConfig) -> Self {
        Predictor {
            sim,
            cfg,
            state: initial.to_vec(),
            offset: vec![0.0; initial.len()],
            history: VecDeque::new(),
            acked: 0,
            scratch: Vec::new(),
            stats: PredictStats::default(),
        }
    }

    pub fn stats(&self) -> PredictStats {
        self.stats
    }

    /// Inputs sent and not yet acknowledged.
    pub fn unacked(&self) -> usize {
        self.history.len()
    }

    /// The simulated (corrected) state, without the visual offset.
    pub fn state(&self) -> &[f64] {
        &self.state
    }

    /// Apply the input of `tick` locally. Ticks must increase.
    pub fn apply_input(&mut self, tick: u32, input: S::Input) {
        self.sim.step(&mut self.state, &input);
        self.history.push_back((tick, input));
        while self.history.len() > self.cfg.max_history {
            self.history.pop_front();
            self.stats.history_overflow += 1;
        }
    }

    /// The server's state after it applied the input of `input_ack` (stale
    /// or repeated acknowledgements are ignored).
    pub fn reconcile(&mut self, input_ack: u32, server_state: &[f64]) {
        if input_ack < self.acked || server_state.len() != self.state.len() {
            return;
        }
        self.acked = input_ack;
        self.stats.reconciles += 1;
        while self.history.front().is_some_and(|(t, _)| *t <= input_ack) {
            self.history.pop_front();
        }
        self.scratch.clear();
        self.scratch.extend_from_slice(server_state);
        for (_, input) in &self.history {
            self.sim.step(&mut self.scratch, input);
        }
        self.stats.replayed += self.history.len() as u64;
        let mut err = 0.0f64;
        for (a, b) in self.state.iter().zip(&self.scratch) {
            err = err.max((a - b).abs());
        }
        self.stats.last_error = err;
        self.stats.max_error = self.stats.max_error.max(err);
        if err > self.cfg.snap_distance {
            self.offset.fill(0.0);
            self.stats.snaps += 1;
        } else if err > self.cfg.deadband {
            // Keep what is shown continuous: the offset absorbs the change.
            for ((o, old), new) in self.offset.iter_mut().zip(&self.state).zip(&self.scratch) {
                *o += old - new;
            }
            self.stats.corrections += 1;
        }
        self.state.copy_from_slice(&self.scratch);
    }

    /// Let the visual error decay by `dt_s` seconds.
    pub fn smooth(&mut self, dt_s: f64) {
        let k = 0.5f64.powf(dt_s / self.cfg.smooth_half_life_s.max(1e-6));
        for o in &mut self.offset {
            *o *= k;
            if o.abs() < 1e-9 {
                *o = 0.0;
            }
        }
    }

    /// What to draw: the simulated state plus the decaying error.
    pub fn visual(&self, out: &mut [f64]) {
        for ((o, s), e) in out.iter_mut().zip(&self.state).zip(&self.offset) {
            *o = s + e;
        }
    }

    /// The largest visual offset (how far the drawn entity is from the simulated one).
    pub fn visual_error(&self) -> f64 {
        self.offset.iter().fold(0.0, |m, v| m.max(v.abs()))
    }
}

/// Most inputs kept for redundant sending.
pub const MAX_INPUTS_OUT: usize = 32;
/// Longest single input (bytes).
pub const MAX_INPUT_BYTES: usize = 64;
