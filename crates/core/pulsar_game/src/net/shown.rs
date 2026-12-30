//! Where a client shows the objects: their states come in steps, those of far
//! objects in every fourth tick only, and are shown moving evenly a little
//! behind the server.

use std::collections::HashMap;
use std::sync::Arc;

use pulsar_state_sync::{Schema, TickInterp, TickInterpConfig};

use super::Lanes;

/// How far behind the newest tick objects are shown: states that arrive up to
/// this late change nothing that is seen.
const DELAY_TICKS: u32 = 3;

pub(super) struct Shown {
    moving: TickInterp<u32>,
    /// The newest state of each object.
    newest: HashMap<u32, (u32, Lanes)>,
}

impl Shown {
    /// `tick_hz` is how often the server sends.
    pub fn new(schema: Arc<Schema>, tick_hz: f64) -> Self {
        let config = TickInterpConfig {
            tick_hz,
            delay_ticks: f64::from(DELAY_TICKS),
            max_extrapolate_ticks: 2.0,
            ..TickInterpConfig::default()
        };
        Self {
            moving: TickInterp::new(schema, config),
            newest: HashMap::new(),
        }
    }

    /// The newest state known of object `net`.
    pub fn hear(&mut self, net: u32, tick: u32, lanes: &Lanes) {
        let before = self.newest.insert(net, (tick, *lanes));
        match before {
            Some((heard, _)) if heard >= tick => return,
            Some((_, old)) if old == *lanes && self.moving.last_shown(&net).is_none() => return,
            // It was at rest, and is let go from what is shown now.
            Some((heard, old)) if self.moving.last_shown(&net).is_none() => {
                let since = heard.max(tick.saturating_sub(DELAY_TICKS));
                self.moving.push(&net, since, &old);
            }
            Some(_) => {}
            // New: there is nothing to come from.
            None => return,
        }
        self.moving.push(&net, tick, lanes);
    }

    pub fn advance(&mut self, now_us: u64) {
        self.moving.evaluate(now_us, |_, _, _| {});
    }

    /// The server's tick that is shown now, between two of them. While nothing
    /// moves it stands still.
    pub fn tick(&self) -> f64 {
        self.moving.render_tick()
    }

    /// Where to show object `net`.
    pub fn place(&self, net: u32) -> Option<Lanes> {
        let moving = self.moving.last_shown(&net);
        moving
            .and_then(|lanes| Lanes::try_from(lanes).ok())
            .or_else(|| self.newest.get(&net).map(|(_, lanes)| *lanes))
    }

    pub fn forget(&mut self, net: u32) {
        self.moving.forget(&net);
        self.newest.remove(&net);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: f64) -> Lanes {
        [x, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0]
    }

    /// The shortest and the longest step of an object 20 cm a tick fast, in
    /// frames at 120 Hz of a server that sends 30 times a second. It is far:
    /// its state comes every fourth tick, but not in the ticks `lost` names.
    fn steps(lost: impl Fn(u32) -> bool) -> (f64, f64) {
        let mut shown = Shown::new(super::super::schema(0.002), 30.0);
        let truth = |tick: u32| at(f64::from(tick.clamp(60, 240) - 60) * 0.2);
        let (mut last, mut shortest, mut longest) = (0.0, f64::MAX, f64::MIN);
        for frame in 0..1400u32 {
            let tick = frame / 4;
            if frame % 16 == 0 && !lost(tick) {
                shown.hear(7, tick, &truth(tick));
            }
            shown.advance(u64::from(frame) * 1_000_000 / 120);
            let x = shown.place(7).expect("it was heard of")[0];
            shortest = shortest.min(x - last);
            longest = longest.max(x - last);
            last = x;
        }
        assert_eq!(last, truth(240)[0], "it ends exactly where it stands");
        (shortest, longest)
    }

    #[test]
    fn a_far_object_starts_moves_and_stops_evenly() {
        // Evenly is 5 cm a frame.
        let (shortest, longest) = steps(|_| false);
        assert!(shortest > -1e-9 && longest < 0.1, "{shortest} {longest}");
    }

    #[test]
    fn a_lost_state_is_bridged() {
        // Without a state for eight ticks it would jump 1.6 m.
        let (shortest, longest) = steps(|tick| tick % 20 == 8);
        assert!(shortest > -0.1 && longest < 0.4, "{shortest} {longest}");
    }

    /// The shortest and the longest step of an object 20 cm a tick fast, in
    /// frames at 60 Hz, once it moves. The server should send 60 times a
    /// second, but its machine has too much to do and it sends `speed` of that.
    fn steps_of_a_slow_server(speed: f64) -> (f64, f64) {
        let mut shown = Shown::new(super::super::schema(0.002), 60.0);
        let (mut last, mut shortest, mut longest) = (0.0, f64::MAX, f64::MIN);
        for frame in 0..1200u32 {
            let tick = (f64::from(frame) * speed) as u32;
            shown.hear(7, tick, &at(f64::from(tick) * 0.2));
            shown.advance(u64::from(frame) * 1_000_000 / 60);
            let x = shown.place(7).expect("it was heard of")[0];
            if frame > 300 {
                shortest = shortest.min(x - last);
                longest = longest.max(x - last);
            }
            last = x;
        }
        // It stands, and the server has nothing more to say.
        let end = shown.newest[&7].1;
        for frame in 1200..1290u32 {
            shown.advance(u64::from(frame) * 1_000_000 / 60);
        }
        assert_eq!(shown.moving.active(), 0, "it rests within 1.5 s");
        assert_eq!(shown.place(7), Some(end), "where it stands");
        (shortest, longest)
    }

    #[test]
    fn what_a_slow_server_moves_is_shown_moving_evenly() {
        for speed in [1.0, 0.8, 0.6, 0.4, 0.2] {
            let (shortest, longest) = steps_of_a_slow_server(speed);
            let even = 0.2 * speed;
            assert!(
                shortest > even * 0.6 && longest < even * 1.4,
                "{speed} of its speed: {even} m a frame, shown {shortest} to {longest}"
            );
        }
    }

    #[test]
    fn a_new_object_is_shown_at_once_and_a_forgotten_one_is_not() {
        let mut shown = Shown::new(super::super::schema(0.002), 30.0);
        shown.hear(1, 10, &at(5.0));
        assert_eq!(shown.place(1), Some(at(5.0)));
        shown.forget(1);
        assert_eq!(shown.place(1), None);
    }
}
