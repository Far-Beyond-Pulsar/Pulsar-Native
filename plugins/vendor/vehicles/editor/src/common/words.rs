//! What a test showed, in a sentence. Every number is the simulation's.

use gpui::{FontWeight, HighlightStyle, StyledText};
use rust_i18n::t;
use vehicles_sim::bench::{Driver, Outcome, Test};

use super::bench::Drive;

/// Front and rear use their grip alike within this share.
const BALANCED: std::ops::RangeInclusive<f32> = 0.95..=1.05;
/// A wheel that stands still for less of the stop than this did not lock.
const LOCKED: f32 = 0.05;
/// A wheel off the ground for less than this did not lift, seconds.
const LIFTED: f32 = 0.2;

pub fn name(test: Test) -> String {
    match test {
        Test::Corner => t!("Vehicles.Test.Corner"),
        Test::Jump => t!("Vehicles.Test.Jump"),
        Test::Brake => t!("Vehicles.Test.Brake"),
        Test::Launch => t!("Vehicles.Test.Launch"),
        Test::Hill => t!("Vehicles.Test.Hill"),
    }
    .to_string()
}

/// How the test is driven.
pub fn course(test: Test) -> String {
    let course = test.course();
    let speed = format!("{:.0}", course.speed * 3.6);
    let radius = match course.driver {
        Driver::Circle { radius, .. } => format!("{radius:.0}"),
        _ => String::new(),
    };
    match test {
        Test::Corner => t!("Vehicles.Course.Corner", radius = radius),
        Test::Jump => t!("Vehicles.Course.Jump", speed = speed),
        Test::Brake => t!("Vehicles.Course.Brake", speed = speed),
        Test::Launch => t!("Vehicles.Course.Launch"),
        Test::Hill => t!("Vehicles.Course.Hill"),
    }
    .to_string()
}

/// Which end of a vehicle with `axles` axles the axle at `index` is.
pub fn axle(index: usize, axles: usize) -> String {
    if index == 0 {
        t!("Vehicles.Axle.Front").to_string()
    } else if index + 1 == axles {
        t!("Vehicles.Axle.Rear").to_string()
    } else {
        t!("Vehicles.Axle.Middle", number = index + 1).to_string()
    }
}

/// A sentence with the part that matters marked.
#[derive(Clone, Debug, PartialEq)]
pub struct Sentence {
    pub text: String,
    /// Byte ranges of `text`.
    pub strong: Vec<std::ops::Range<usize>>,
}

impl Sentence {
    /// Reads `*...*` as strong.
    fn marked(marked: &str) -> Self {
        let mut this = Self {
            text: String::new(),
            strong: Vec::new(),
        };
        for (i, part) in marked.split('*').enumerate() {
            let from = this.text.len();
            this.text.push_str(part);
            if i % 2 == 1 {
                this.strong.push(from..this.text.len());
            }
        }
        this
    }

    pub fn element(self) -> StyledText {
        let strong = HighlightStyle {
            font_weight: Some(FontWeight::BOLD),
            ..HighlightStyle::default()
        };
        let ranges = self.strong.into_iter().map(move |range| (range, strong));
        StyledText::new(self.text).with_highlights(ranges)
    }
}

/// The axle with the largest value, when that is above `least`.
fn worst(by_axle: &[f32], least: f32) -> Option<(usize, f32)> {
    let axles = by_axle.iter().copied().enumerate();
    axles
        .filter(|(_, value)| *value > least)
        .max_by(|a, b| a.1.total_cmp(&b.1))
}

pub fn sentence(drive: &Drive) -> Sentence {
    let axles = drive.spec.axles.len();
    let text = match &drive.run.outcome {
        Outcome::Corner {
            rolled_over: true, ..
        } => t!("Vehicles.Result.RollsOver").to_string(),
        Outcome::Corner {
            grip,
            lean,
            balance,
            spun,
            lifted,
            ..
        } => {
            let grip = format!("{grip:.2}");
            let lean = format!("{:.1}", lean.to_degrees());
            let first = if *spun || *balance < *BALANCED.start() {
                t!("Vehicles.Result.RearFirst")
            } else if *balance > *BALANCED.end() {
                t!("Vehicles.Result.FrontFirst")
            } else {
                t!("Vehicles.Result.Balanced")
            };
            if *lifted > LIFTED {
                t!(
                    "Vehicles.Result.CornerLifts",
                    grip = grip,
                    first = first,
                    lean = lean
                )
            } else {
                t!(
                    "Vehicles.Result.Corner",
                    grip = grip,
                    first = first,
                    lean = lean
                )
            }
            .to_string()
        }
        Outcome::Jump { air_time, bottomed } => {
            let air = format!("{air_time:.1}");
            match worst(bottomed, 0.0) {
                Some((index, past)) => t!(
                    "Vehicles.Result.Bottoms",
                    axle = axle(index, axles),
                    past = format!("{:.0}", (past * 1000.0).max(1.0)),
                    air = air
                ),
                None => t!("Vehicles.Result.LandsClean", air = air),
            }
            .to_string()
        }
        Outcome::Brake { distance: None, .. } => t!("Vehicles.Result.NoStop").to_string(),
        Outcome::Brake {
            distance: Some(distance),
            locked,
            abs_worked,
        } => {
            let wheels = match worst(locked, LOCKED) {
                Some((index, _)) => t!("Vehicles.Result.Locks", axle = axle(index, axles)),
                None if *abs_worked => t!("Vehicles.Result.AntiLock"),
                None => t!("Vehicles.Result.NoLock"),
            };
            let distance = format!("{distance:.1}");
            t!(
                "Vehicles.Result.Stops",
                distance = distance,
                wheels = wheels
            )
            .to_string()
        }
        Outcome::Launch { .. } | Outcome::Hill { .. } if drive.spec.drive.is_none() => {
            t!("Vehicles.Result.NoEngine").to_string()
        }
        Outcome::Launch {
            seconds: Some(seconds),
            ..
        } => t!("Vehicles.Result.Launch", seconds = format!("{seconds:.1}")).to_string(),
        Outcome::Launch { speed, .. } => t!(
            "Vehicles.Result.NeverReaches",
            speed = format!("{:.0}", speed * 3.6),
            seconds = format!("{:.0}", Test::Launch.course().seconds)
        )
        .to_string(),
        Outcome::Hill { climbed, stalled } => {
            let climbed_text = format!("{climbed:.0}");
            let seconds = format!("{:.0}", Test::Hill.course().seconds);
            if *stalled {
                t!("Vehicles.Result.Stalls")
            } else if *climbed > 1.0 {
                t!(
                    "Vehicles.Result.Climbs",
                    climbed = climbed_text,
                    seconds = seconds
                )
            } else {
                t!("Vehicles.Result.NoClimb")
            }
            .to_string()
        }
    };
    Sentence::marked(&text)
}

/// Whether a run ended in something hardly any author wants.
pub fn is_bad(outcome: &Outcome) -> bool {
    match outcome {
        Outcome::Corner {
            spun, rolled_over, ..
        } => *spun || *rolled_over,
        Outcome::Jump { bottomed, .. } => worst(bottomed, 0.0).is_some(),
        Outcome::Brake {
            distance, locked, ..
        } => {
            let front = locked.first().copied().unwrap_or(0.0);
            // The rear locking first turns the vehicle round.
            distance.is_none()
                || worst(locked, LOCKED).is_some_and(|(at, most)| at > 0 && most > front)
        }
        Outcome::Launch { .. } => false,
        Outcome::Hill { climbed, stalled } => *stalled || *climbed < 0.0,
    }
}

#[cfg(test)]
mod tests {
    use super::Sentence;

    #[::core::prelude::v1::test]
    fn what_is_between_stars_is_strong() {
        let said = Sentence::marked("Holds. *Front first* (wide).");
        assert_eq!(said.text, "Holds. Front first (wide).");
        assert_eq!(&said.text[said.strong[0].clone()], "Front first");
        assert!(Sentence::marked("plain").strong.is_empty());
    }
}
