//! Where the objects are that players near them see, for the side that talks
//! to the players.

use std::collections::HashMap;
use std::sync::Arc;

use pulsar_scene_model::frames::{FrameKey, LEVEL_FRAME};
use pulsar_scenedb::cells::{Frame, Layout, Place, Publisher, State};
use pulsar_state_sync::Schema;

use super::orders::{Placed, Steps};
use super::{id_of, Lanes, SCALE_STEP};

/// How far from the origin a position goes along each axis, in metres. An
/// `f64` still tells whole millimetres apart there, the smallest step.
const REACH: f64 = (1u64 << 43) as f64;
/// The largest scale: its steps are counted in 32 bits.
const LARGEST: f64 = i32::MAX as f64 * SCALE_STEP;

/// What the [`Lanes`] are, for the log.
const NAMES: [&str; 9] = [
    "position x",
    "position y",
    "position z",
    "rotation x",
    "rotation y",
    "rotation z",
    "scale x",
    "scale y",
    "scale z",
];
/// So many objects that cannot be sent are logged each, and then those whose
/// count is a power of two: there may be one for every shot that is fired.
const NAMED: u32 = 8;

pub(super) enum Grid {
    /// In segments, whose changes the network thread gets.
    Arena(Cells),
    /// Said to the gateways, which have the segments.
    Told {
        schema: Arc<Schema>,
        /// With the key of what they are relative to.
        known: HashMap<u32, Option<(u64, Steps)>>,
        placed: Vec<Placed>,
    },
}

/// Why players are not told where an object is.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Unplaced {
    /// There is no room for it.
    Full,
    /// This lane is no finite number. Players have the object where it was.
    NotFinite(usize),
    /// This lane is more than can be sent. Players do not have the object
    /// until it is less.
    Beyond { lane: usize, value: f64, most: f64 },
}

/// What was logged of the objects that players are not told of.
#[derive(Default)]
pub(super) struct Complaints {
    full: bool,
    /// Objects that cannot be sent as they are.
    count: u32,
}

impl Complaints {
    /// The object `stable_id` was not placed. `said`: whether that was heard
    /// of it before.
    pub fn hear(&mut self, why: Unplaced, stable_id: &str, said: &mut bool) {
        if why == Unplaced::Full {
            if !std::mem::replace(&mut self.full, true) {
                tracing::error!("Too many replicated objects; players do not see all of them");
            }
            return;
        }
        if std::mem::replace(said, true) {
            return;
        }
        self.count = self.count.saturating_add(1);
        let count = self.count;
        if count > NAMED && !count.is_power_of_two() {
            return;
        }
        match why {
            Unplaced::Full => {}
            Unplaced::NotFinite(lane) => tracing::error!(
                object = stable_id,
                count,
                "The {} of an object is no finite number; players have it where it was",
                NAMES[lane]
            ),
            Unplaced::Beyond { lane, value, most } => tracing::error!(
                object = stable_id,
                value,
                most,
                count,
                "The {} of an object is more than can be sent; players do not have it until it \
                 is less",
                NAMES[lane]
            ),
        }
    }
}

/// Whether `lanes` can be sent to where positions go as far as `reach`.
fn check(lanes: &Lanes, reach: f64) -> Result<(), Unplaced> {
    if let Some(lane) = lanes.iter().position(|value| !value.is_finite()) {
        return Err(Unplaced::NotFinite(lane));
    }
    for (lane, &value) in lanes.iter().enumerate() {
        let most = match lane {
            0..3 => reach,
            // It wraps.
            3..6 => continue,
            _ => LARGEST,
        };
        if value.abs() > most {
            return Err(Unplaced::Beyond { lane, value, most });
        }
    }
    Ok(())
}

/// `lanes`, as they are sent, once they are [`check`]ed.
fn round(schema: &Schema, lanes: &Lanes) -> Steps {
    let steps = |lane: usize| schema.quantise(lane, lanes[lane]);
    Steps {
        position: std::array::from_fn(steps),
        rest: std::array::from_fn(|lane| steps(3 + lane) as i32),
    }
}

/// What was rounded, as lanes again.
pub(super) fn widen(schema: &Schema, steps: &Steps) -> Lanes {
    std::array::from_fn(|lane| {
        let steps = match lane {
            0..3 => steps.position[lane],
            _ => steps.rest[lane - 3].into(),
        };
        schema.dequantise(lane, steps)
    })
}

/// The segments of the objects.
pub(super) struct Cells {
    publisher: Publisher,
    reach: f64,
}

impl Cells {
    pub fn new(layout: &Layout) -> Self {
        // Cells are counted in 32 bits, and one further out is taken for the
        // last.
        let reach = REACH.min(layout.cell_size() * f64::from(i32::MAX));
        tracing::info!(
            km = reach / 1000.0,
            cell_m = layout.cell_size(),
            "Players are told of objects up to this far from the origin along each axis"
        );
        Self {
            publisher: Publisher::new(layout),
            reach,
        }
    }

    /// Object `net` is at `lanes`, which are relative to `frame`.
    pub fn set(
        &mut self,
        net: u32,
        frame: FrameKey,
        place: &mut Option<Place>,
        lanes: &Lanes,
    ) -> Result<(), Unplaced> {
        let checked = check(lanes, self.reach);
        if let Err(Unplaced::Beyond { .. }) = checked {
            self.take_out(place);
        }
        checked?;
        let state = State {
            numbers: lanes,
            bytes: &[],
        };
        let has_room = self.publisher.set_in(frame, id_of(net), place, state);
        has_room.then_some(()).ok_or(Unplaced::Full)
    }

    /// What is at `place` is in no segment any more.
    pub fn take_out(&mut self, place: &mut Option<Place>) {
        if let Some(place) = place.take() {
            self.publisher.remove(place);
        }
    }

    /// What changed since the last call.
    pub fn publish(&mut self) -> Frame {
        self.publisher.publish()
    }
}

impl Grid {
    pub fn arena(layout: &Layout) -> Self {
        Self::Arena(Cells::new(layout))
    }

    pub fn told(schema: Arc<Schema>) -> Self {
        Self::Told {
            schema,
            known: HashMap::new(),
            placed: Vec::new(),
        }
    }

    /// Object `net` is at `lanes`, which are relative to `frame`.
    pub fn set(
        &mut self,
        net: u32,
        frame: FrameKey,
        place: &mut Option<Place>,
        lanes: &Lanes,
    ) -> Result<(), Unplaced> {
        match self {
            Grid::Arena(cells) => cells.set(net, frame, place, lanes),
            Grid::Told {
                schema,
                known,
                placed,
            } => {
                let checked = check(lanes, REACH);
                let lanes = match checked {
                    Ok(()) => Some(round(schema, lanes)),
                    Err(Unplaced::Beyond { .. }) => None,
                    Err(_) => return checked,
                };
                let now = lanes.map(|lanes| (frame.0, lanes));
                if known.insert(net, now) != Some(now) {
                    let on = now.map_or(LEVEL_FRAME.0, |(on, _)| on);
                    placed.push(Placed { net, on, lanes });
                }
                checked
            }
        }
    }

    pub fn remove(&mut self, net: u32, mut place: Option<Place>) {
        match self {
            Grid::Arena(cells) => cells.take_out(&mut place),
            Grid::Told { known, placed, .. } => {
                if known.remove(&net).is_some() {
                    placed.retain(|placed| placed.net != net);
                }
            }
        }
    }

    /// What changed since the last call.
    pub fn publish(&mut self) -> (Option<Frame>, Vec<Placed>) {
        match self {
            Grid::Arena(cells) => (Some(cells.publish()), Vec::new()),
            Grid::Told { placed, .. } => (None, std::mem::take(placed)),
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use std::io::Write;
    use std::sync::Mutex;

    use super::super::{layout, schema};
    use super::*;

    #[derive(Clone, Default)]
    struct Lines(Arc<Mutex<Vec<u8>>>);

    impl Write for Lines {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().write(bytes)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// The errors that `run` logs.
    pub(in crate::net) fn errors_of(run: impl FnOnce()) -> Vec<String> {
        let lines = Lines::default();
        let writer = lines.clone();
        let log = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .finish();
        tracing::subscriber::with_default(log, run);
        let lines = String::from_utf8(lines.0.lock().unwrap().clone()).unwrap();
        let errors = lines.lines().filter(|line| line.contains("ERROR"));
        errors.map(str::to_owned).collect()
    }

    fn at(x: f64) -> Lanes {
        [x, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0]
    }

    fn is_beyond(result: Result<(), Unplaced>) -> bool {
        matches!(result, Err(Unplaced::Beyond { .. }))
    }

    /// `at(0.0)` with another `value` in `lane`.
    fn with(lane: usize, value: f64) -> Lanes {
        let mut lanes = at(0.0);
        lanes[lane] = value;
        lanes
    }

    #[test]
    fn gateways_are_told_of_places_up_to_the_reach_and_that_one_is_beyond() {
        // The smallest step there is.
        let schema = schema(0.001);
        let mut grid = Grid::told(schema.clone());
        let mut say = |lanes: &Lanes| {
            let set = grid.set(1, FrameKey::default(), &mut None, lanes);
            let said: Vec<_> = grid.publish().1.iter().map(|it| it.lanes).collect();
            (set, said)
        };
        for x in [5e6, -5e6, REACH - 0.25, REACH, -REACH] {
            let (set, said) = say(&at(x));
            assert_eq!(set, Ok(()));
            let [Some(steps)] = &said[..] else {
                panic!("{x}: it moved");
            };
            let told = widen(&schema, steps);
            assert!((told[0] - x).abs() <= 0.001, "{} for {x}", told[0]);
        }
        for bad in [f64::NAN, f64::INFINITY] {
            for lane in 0..9 {
                let not_finite = Err(Unplaced::NotFinite(lane));
                assert_eq!(say(&with(lane, bad)), (not_finite, vec![]), "it stays");
            }
        }
        let (set, said) = say(&at(REACH * 1.01));
        assert!(is_beyond(set));
        assert_eq!(said, [None], "it leaves");
        let (set, said) = say(&at(f64::MAX));
        assert!(is_beyond(set));
        assert!(said.is_empty(), "that was said");
        assert_eq!(say(&at(1.0)).1.len(), 1, "it is back");
        assert_eq!(say(&with(7, LARGEST)).0, Ok(()));
        // The Moon, as a sphere of one metre.
        let (set, said) = say(&with(7, 1_737_400.0));
        assert!(is_beyond(set));
        assert_eq!(said, [None]);
    }

    #[test]
    fn segments_reach_as_far_as_their_cells_are_counted() {
        for (cell_size, reach) in [(50.0, 50.0 * f64::from(i32::MAX)), (100_000.0, REACH)] {
            let mut grid = Grid::arena(&layout(0.002, cell_size));
            let mut place = None;
            assert_eq!(
                grid.set(1, FrameKey::default(), &mut place, &at(reach)),
                Ok(())
            );
            let before = place;
            assert!(before.is_some());
            let not_finite = Err(Unplaced::NotFinite(0));
            assert_eq!(
                grid.set(1, FrameKey::default(), &mut place, &at(f64::NAN)),
                not_finite
            );
            assert_eq!(place, before, "it stays where it was");
            assert!(is_beyond(grid.set(
                1,
                FrameKey::default(),
                &mut place,
                &at(reach * 1.01)
            )));
            assert_eq!(place, None, "it leaves");
            assert_eq!(
                grid.set(1, FrameKey::default(), &mut place, &at(0.0)),
                Ok(())
            );
            assert!(place.is_some(), "it is back");
        }
    }

    #[test]
    fn the_log_says_what_is_wrong_and_does_not_fill_up() {
        let errors = errors_of(|| {
            let mut complaints = Complaints::default();
            let scale = check(&with(7, 1e9), REACH).unwrap_err();
            let mut said = false;
            for _ in 0..3 {
                complaints.hear(scale, "moon", &mut said);
            }
            let turned = check(&with(3, f64::NAN), REACH).unwrap_err();
            complaints.hear(turned, "door", &mut false);
            for _ in 0..3 {
                complaints.hear(Unplaced::Full, "tree", &mut false);
            }
        });
        let [moon, door, full] = &errors[..] else {
            panic!("three errors, not {errors:?}");
        };
        assert!(moon.contains("moon") && moon.contains("scale y"), "{moon}");
        assert!(
            door.contains("door") && door.contains("rotation x"),
            "{door}"
        );
        assert!(full.contains("Too many"), "{full}");

        let errors = errors_of(|| {
            let mut complaints = Complaints::default();
            let far = check(&at(f64::MAX), REACH).unwrap_err();
            for shot in 0..1000 {
                complaints.hear(far, &format!("shot{shot}"), &mut false);
            }
        });
        // The first 8, and 16 to 512.
        assert_eq!(errors.len(), 14);
        assert!(errors[13].contains("count=512"), "{}", errors[13]);
    }
}
