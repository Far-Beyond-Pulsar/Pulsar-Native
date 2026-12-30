//! From how far a cell is wanted: what is large or loud from further away, and
//! what a designer set a range for from there.
//!
//! A cell of a grid level is wanted from twice as far as one of the level
//! below, so a range is rounded up to the level's own, doubled or halved a
//! number of times. It says nothing of how large something is.

use std::collections::HashMap;

use serde_json::Value;

use super::StreamingSettings;
use crate::scene::level_streaming::LOAD_RANGE_PROP;

/// The grid level of what reaches further than any world.
const LARGEST: f64 = 100.0;

/// The grid level of the shortest range: an eighth of the level's. Every level
/// less halves how far a viewer moves before the cells are looked through again.
const SMALLEST: f64 = -3.0;

/// How much further than it is heard a sound is brought in.
const HEARD_EARLY: f64 = 1.25;

/// The range set for an object with these `props`, in metres. `None` for its
/// parent's, or the level's; so is one that makes no sense.
pub fn load_range_of(props: &HashMap<String, Value>) -> Option<f64> {
    let metres = props.get(LOAD_RANGE_PROP)?.as_f64()?;
    (metres.is_finite() && metres > 0.0).then_some(metres)
}

impl StreamingSettings {
    /// The range, in metres, that a small object without a sound gets in a level
    /// with these sizes when `metres` is set for it.
    pub fn range_for(self, metres: f64) -> f64 {
        let level = Wanted::of(0.0, Some(metres)).grid_level(0.0, self);
        self.load_range * level.exp2()
    }
}

/// From how far something is wanted, but for its size.
#[derive(Clone, Copy)]
pub(super) struct Wanted {
    /// From how far it matters without being seen, a sound, in metres.
    heard: f64,
    /// The furthest range that is set in it, in metres; 0 for none.
    set: f64,
    /// Something in it has the level's range.
    usual: bool,
}

impl Wanted {
    pub(super) const NOTHING: Self = Self {
        heard: 0.0,
        set: 0.0,
        usual: false,
    };

    /// Of one object with components.
    pub(super) fn of(heard: f32, set: Option<f64>) -> Self {
        Self {
            heard: f64::from(heard),
            set: set.unwrap_or(0.0),
            usual: set.is_none(),
        }
    }

    /// Of both, which come and go together.
    pub(super) fn with(self, other: Self) -> Self {
        Self {
            heard: self.heard.max(other.heard),
            set: self.set.max(other.set),
            usual: self.usual || other.usual,
        }
    }

    /// The grid level of what is wanted so and is `diagonal` metres wide: never
    /// less than its size or its sound asks for.
    pub(super) fn grid_level(self, diagonal: f64, settings: StreamingSettings) -> f64 {
        let usual = if self.usual { settings.load_range } else { 0.0 };
        let range = self.set.max(self.heard * HEARD_EARLY).max(usual);
        // What is large is seen from afar.
        (diagonal / settings.cell_size)
            .max(range / settings.load_range)
            .log2()
            .ceil()
            .clamp(SMALLEST, LARGEST)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_range_is_the_levels_doubled_or_halved() {
        let settings = StreamingSettings {
            cell_size: 64.0,
            load_range: 256.0,
        };
        for (set, given) in [
            (256.0, 256.0),
            (257.0, 512.0),
            (700.0, 1024.0),
            (100.0, 128.0),
            (1.0, 32.0),
        ] {
            assert_eq!(settings.range_for(set), given, "{set}");
        }
    }
}
