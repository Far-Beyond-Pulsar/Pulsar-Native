//! Clips on a timeline.
//!
//! A sequence lays stretches of assets (a sound, an animation, an effect) out
//! in time. Whoever runs the sequence knows when each stretch is and how much
//! of it there is, and nothing of what is in it. Whoever owns the kind of
//! asset knows what is in it, and nothing of sequences. They meet here: the
//! owner's plugin adds a [`DriverRegistration`] from its root, and the runner
//! finds it by its name ([`driver`]) or by the asset's ([`driver_for`]), so
//! neither names the other.
//!
//! # Clips and keys
//!
//! A clip that is under the playhead is a [`ClipSample`], and its [`ClipKey`]
//! says that it is the same one as last time. A key is **live** from the first
//! sample of it until it is given to [`TimelineDriver::release`]. The driver
//! keeps what it needs for a live key (a voice, a pose layer) with the world,
//! so two worlds never share it and it goes when the world does.
//!
//! The runner's side of it:
//!
//! - Every live key is sampled **every time the runner updates**, also while
//!   the sequence stands still (with a [`ClipSample::rate`] of 0).
//! - A key that is no longer under the playhead, or whose sequence stopped or
//!   went, is released. A driver can not tell that a key was forgotten.
//! - A key is sampled by one driver only. A clip that changes to another
//!   driver's asset is released from the first.
//! - All of a driver's samples of an update go in one call, and all its
//!   releases in one.
//!
//! # Time
//!
//! [`ClipSample::local_time`] is where in the asset the clip is, in seconds:
//! the runner has already applied where the clip starts, what it trims off the
//! front and how it loops. It may lie before the start of the asset or past
//! its end, and the driver then has nothing to show there.
//!
//! The driver does not keep its own clock in place of this one. It may run a
//! voice or a simulation on by itself between updates, and then it compares
//! what it has with `local_time` and corrects it. A jump is a seek.
//!
//! # Modes
//!
//! - [`EvalMode::Playing`]: time runs, at `rate`.
//! - [`EvalMode::Scrubbing`]: somebody drags the playhead. Time goes where the
//!   hand goes, in either direction, and may stay. A driver shows what is at
//!   `local_time` (a sound is heard as a short grain of it).
//! - [`EvalMode::Baking`]: the sequence is stepped to be written down, not in
//!   real time. What a driver does depends on the sample alone, not on how
//!   fast or in what order samples come, and it does nothing outside the world
//!   (no sound).
//!
//! # Assets
//!
//! An asset is named by its path, relative to the project. Reading one takes
//! time, so what a driver knows of it may not be there at first:
//! [`TimelineDriver::length`], [`TimelineDriver::ready`] and
//! [`TimelineDriver::peaks`] never block. Asking starts the reading, so ask
//! again.

use pulsar_scenedb::{Entity, World};

/// Which clip a sample is of. The runner chooses both numbers, so that no two
/// live clips of a world share a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ClipKey {
    /// The thing running the sequence: two that run the same sequence differ
    /// here.
    pub player: u64,
    /// The clip in it.
    pub clip: u64,
}

/// What the runner is doing with time ("Modes" in the [crate]'s page).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EvalMode {
    #[default]
    Playing,
    Scrubbing,
    Baking,
}

/// A clip under the playhead, at one update.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ClipSample<'a> {
    pub key: ClipKey,
    /// The object the clip's track is bound to: where a sound comes from, what
    /// an animation moves. None for a track of the sequence itself.
    pub object: Option<Entity>,
    /// Its path, relative to the project.
    pub asset: &'a str,
    /// Seconds into the asset.
    pub local_time: f64,
    /// How much of it there is, 0 to 1: the clip's fades and blends.
    pub weight: f32,
    /// Seconds of `local_time` for each second that passes. 0 while it stands
    /// still, negative backwards.
    pub rate: f32,
    pub mode: EvalMode,
}

/// The lowest and highest sample of a stretch of a sound, each from -1 to 1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Peak {
    pub min: f32,
    pub max: f32,
}

/// Plays one kind of asset on a timeline.
///
/// It has no state of its own: what it keeps for a clip it keeps with the
/// world ([`World::extension`]).
pub trait TimelineDriver: Send + Sync {
    /// The clips under the playhead now, each with where it is. Keys it has
    /// not seen start; keys it has seen go on from where they are.
    fn evaluate(&self, world: &mut World, samples: &[ClipSample<'_>]);

    /// These clips are over: what is kept for them goes. A key that is not
    /// live is skipped.
    fn release(&self, world: &mut World, keys: &[ClipKey]);

    /// How long `asset` is, in seconds. None while that is not known yet, and
    /// for what can not be read or has no length of its own.
    fn length(&self, asset: &str) -> Option<f64>;

    /// Whether a sample of `asset` would be shown at once. A runner that must
    /// not miss the start of a clip asks ahead of it; one that bakes waits.
    fn ready(&self, asset: &str) -> bool;

    /// The shape of `asset` for drawing it: the whole of it in `columns`
    /// stretches of equal length, in place of what was in `out`. False, with
    /// `out` empty, while it is not known yet, and from a driver whose assets
    /// have no such shape, as unless it says otherwise.
    fn peaks(&self, _asset: &str, _columns: usize, out: &mut Vec<Peak>) -> bool {
        out.clear();
        false
    }
}

/// A plugin's driver for one kind of asset.
pub struct DriverRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// Stable id of the kind of track, unlike every other driver's: what a
    /// saved sequence names it by.
    pub name: &'static str,
    /// What people call a track of it ("Audio").
    pub label: &'static str,
    /// The endings of the files it takes, without the dot, in lower case.
    pub extensions: &'static [&'static str],
    pub driver: &'static dyn TimelineDriver,
}

impl DriverRegistration {
    /// Whether `asset` is a file of one of its [`Self::extensions`].
    pub fn takes(&self, asset: &str) -> bool {
        let Some((_, ending)) = asset.rsplit_once('.') else {
            return false;
        };
        self.extensions
            .iter()
            .any(|known| known.eq_ignore_ascii_case(ending))
    }
}

impl pulsar_plugins::Contribution for DriverRegistration {
    const CATEGORY: &'static str = "timeline.drivers";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(DriverRegistration);

/// The drivers of the enabled plugins.
pub fn drivers() -> impl Iterator<Item = &'static DriverRegistration> {
    pulsar_plugins::registered::<DriverRegistration>()
}

/// The driver called `name`. None while its plugin is disabled or absent.
pub fn driver(name: &str) -> Option<&'static DriverRegistration> {
    drivers().find(|driver| driver.name == name)
}

/// The driver that takes `asset`, by its ending.
pub fn driver_for(asset: &str) -> Option<&'static DriverRegistration> {
    drivers().find(|driver| driver.takes(asset))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Quiet;

    impl TimelineDriver for Quiet {
        fn evaluate(&self, _world: &mut World, _samples: &[ClipSample<'_>]) {}
        fn release(&self, _world: &mut World, _keys: &[ClipKey]) {}
        fn length(&self, _asset: &str) -> Option<f64> {
            None
        }
        fn ready(&self, _asset: &str) -> bool {
            true
        }
    }

    #[test]
    fn a_driver_takes_its_endings_in_any_case() {
        let registration = DriverRegistration {
            origin: pulsar_plugins::origin!(),
            name: "quiet",
            label: "Quiet",
            extensions: &["wav", "ogg"],
            driver: &Quiet,
        };
        assert!(registration.takes("sounds/a.WAV"));
        assert!(registration.takes("a.b.ogg"));
        assert!(!registration.takes("a.mp3"));
        assert!(!registration.takes("wav"));
        let mut out = vec![Peak::default()];
        assert!(!registration.driver.peaks("a.wav", 8, &mut out));
        assert!(out.is_empty());
    }
}
