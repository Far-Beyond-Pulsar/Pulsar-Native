//! How fast the places the level streams around are moving, so that what lies
//! ahead of them comes in before they are near.

use std::collections::HashMap;
use std::time::Duration;

use engine_backend::scene::level_streaming::StreamingSource;
use pulsar_scenedb::Entity;

/// Seconds a speed is measured over. A single tick says little: the camera is
/// set by the frames drawn, which are not the ticks.
const WINDOW: f64 = 0.25;

/// Whose place it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Who {
    Viewer,
    Object(Entity),
}

struct Pace {
    /// Where the running window began.
    from: [f64; 3],
    /// Metres a second in the last whole window.
    last: [f64; 3],
    /// What the last two windows agree on.
    velocity: [f64; 3],
    /// Its place was given this tick.
    here: bool,
}

/// The speed of each place, from where it was before.
#[derive(Default)]
pub(super) struct Paces {
    of: HashMap<Who, Pace>,
    /// How long the running window is.
    seconds: f64,
}

impl Paces {
    /// The places as sources, `step` after the last ones. A place that is new
    /// is at rest, and one that jumped (a teleport, a cut to another camera)
    /// goes on as it went.
    pub(super) fn follow(
        &mut self,
        step: Duration,
        places: impl IntoIterator<Item = (Who, [f64; 3])>,
    ) -> Vec<StreamingSource> {
        self.seconds += step.as_secs_f64();
        let seconds = self.seconds;
        let whole = seconds >= WINDOW;
        if whole {
            self.seconds = 0.0;
        }
        let sources = places
            .into_iter()
            .map(|(who, position)| {
                let pace = self.of.entry(who).or_insert(Pace {
                    from: position,
                    last: [0.0; 3],
                    velocity: [0.0; 3],
                    here: false,
                });
                // One object may be given twice: the player's own character.
                if whole && !pace.here {
                    let now = [0, 1, 2].map(|axis| (position[axis] - pace.from[axis]) / seconds);
                    pace.velocity = [0, 1, 2].map(|axis| common(pace.last[axis], now[axis]));
                    (pace.last, pace.from) = (now, position);
                }
                pace.here = true;
                StreamingSource {
                    velocity: pace.velocity,
                    ..StreamingSource::at(position)
                }
            })
            .collect();
        self.of.retain(|_, pace| std::mem::take(&mut pace.here));
        sources
    }
}

/// The part of a speed that both windows have: a jump is in one of them only.
fn common(a: f64, b: f64) -> f64 {
    if a * b > 0.0 {
        a.signum() * a.abs().min(b.abs())
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TICK: Duration = Duration::from_millis(20);

    /// The speed along x after each tick of a viewer that is at `places`.
    fn speeds(places: impl IntoIterator<Item = f64>) -> Vec<f64> {
        let mut paces = Paces::default();
        let speed = |x| paces.follow(TICK, [(Who::Viewer, [x, 0.0, 0.0])])[0].velocity[0];
        places.into_iter().map(speed).collect()
    }

    #[test]
    fn a_steady_run_has_its_speed_and_a_stop_ends_it() {
        // 100 m/s for a second, then still. Drawn at half the ticks.
        let run = (0..50).map(|tick| f64::from(tick / 2 * 2) * 2.0);
        let speeds = speeds(run.chain([100.0; 50]));
        assert_eq!(speeds[0], 0.0);
        assert!((speeds[49] - 100.0).abs() < 20.0, "{}", speeds[49]);
        assert_eq!(speeds[99], 0.0);
        // A change of speed makes the grid look again, so not at every tick.
        let changes = speeds.windows(2).filter(|two| two[0] != two[1]).count();
        assert!(changes <= 8, "{changes}");
    }

    #[test]
    fn a_jump_is_no_speed() {
        let still = speeds([0.0; 40].into_iter().chain([50_000.0; 40]));
        assert!(still.iter().all(|speed| *speed == 0.0));
        let on_the_way = (0..80).map(|tick| {
            let jumped = if tick < 40 { 0.0 } else { 50_000.0 };
            jumped + f64::from(tick) * 0.2
        });
        let fastest = speeds(on_the_way).into_iter().fold(0.0, f64::max);
        assert!((fastest - 10.0).abs() < 0.01, "{fastest}");
    }

    #[test]
    fn who_is_gone_is_forgotten() {
        let mut paces = Paces::default();
        for tick in 0..40 {
            paces.follow(TICK, [(Who::Viewer, [f64::from(tick), 0.0, 0.0])]);
        }
        assert!(paces.follow(TICK, []).is_empty() && paces.of.is_empty());
        let back = paces.follow(TICK, [(Who::Viewer, [40.0, 0.0, 0.0])]);
        assert_eq!(back[0].velocity, [0.0; 3]);
    }
}
