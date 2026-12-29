//! What moves the world while a movie renders. The host knows nothing about
//! what a driver plays; a plugin registers one
//! (`inventory::submit!(MovieDriverRegistration { .. })`, or
//! `PluginBuilder::add`) and a job names it by id.

use pulsar_scenedb::{Entity, World};

/// The picture at a time: what the host needs besides the world.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pose {
    /// The camera to look through. `None`: the one the game would pick.
    pub camera: Option<Entity>,
    /// This time is in another shot than the time of the previous
    /// [`MovieDriver::pose`] call. The host then draws the job's cut warm-up
    /// frames before it keeps one, and does not mix two shots in a frame.
    pub cut: bool,
}

/// Puts the world at a time.
///
/// The host calls [`prepare`](Self::prepare) once, then [`pose`](Self::pose)
/// with times that never decrease, each after it has ticked the game up to
/// that time (so what a pose writes is what the frame shows), then
/// [`finish`](Self::finish).
pub trait MovieDriver {
    /// The level is loaded and no tick has run. Load what the driver plays,
    /// and stop whatever would play it on its own while the game ticks.
    fn prepare(&mut self, world: &mut World) -> Result<(), String>;

    /// The length in seconds, valid after [`prepare`](Self::prepare).
    fn length(&self) -> f64;

    /// Put the world as it is `time` seconds in (0 to [`length`](Self::length)).
    fn pose(&mut self, world: &mut World, time: f64) -> Result<Pose, String>;

    /// After the last frame.
    fn finish(&mut self, _world: &mut World) {}
}

/// Makes a driver from the job's `driver_input`.
pub type CreateDriver = fn(&serde_json::Value) -> Result<Box<dyn MovieDriver>, String>;

/// A driver a plugin offers.
pub struct MovieDriverRegistration {
    /// The registering package (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// What a job names (`MovieJob::driver`).
    pub id: &'static str,
    /// What an editor shows.
    pub label: &'static str,
    pub create: CreateDriver,
}

impl pulsar_plugins::Contribution for MovieDriverRegistration {
    const CATEGORY: &'static str = "movie.driver";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.id.to_owned()
    }

    fn label(&self) -> String {
        self.label.to_owned()
    }
}

pulsar_plugins::registration!(MovieDriverRegistration);

/// The driver a job names, made from its input.
pub fn create(id: &str, input: &serde_json::Value) -> Result<Box<dyn MovieDriver>, String> {
    let mut known = Vec::new();
    for registration in pulsar_plugins::registered::<MovieDriverRegistration>() {
        if registration.id == id {
            return (registration.create)(input);
        }
        known.push(registration.id);
    }
    Err(format!(
        "no movie driver `{id}` in this program (is its plugin enabled?); it has: {}",
        if known.is_empty() {
            "none".to_owned()
        } else {
            known.join(", ")
        }
    ))
}

/// The id of the built-in driver that lets the game play.
pub const PLAY_DRIVER: &str = "pulsar.movie.play";

/// Records the game as it plays by itself, through its own camera, for
/// `driver_input.seconds` seconds. Poses nothing.
struct Play {
    seconds: f64,
}

impl Play {
    fn create(input: &serde_json::Value) -> Result<Box<dyn MovieDriver>, String> {
        let seconds = input
            .get("seconds")
            .and_then(serde_json::Value::as_f64)
            .filter(|seconds| seconds.is_finite() && *seconds > 0.0)
            .ok_or_else(|| {
                format!("`{PLAY_DRIVER}` needs driver_input.seconds, a number above 0")
            })?;
        Ok(Box::new(Self { seconds }))
    }
}

impl MovieDriver for Play {
    fn prepare(&mut self, _world: &mut World) -> Result<(), String> {
        Ok(())
    }

    fn length(&self) -> f64 {
        self.seconds
    }

    fn pose(&mut self, _world: &mut World, _time: f64) -> Result<Pose, String> {
        Ok(Pose::default())
    }
}

inventory::submit! {
    MovieDriverRegistration {
        origin: pulsar_plugins::engine_origin!(),
        id: PLAY_DRIVER,
        label: "Play the game",
        create: Play::create,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_play_driver_is_found_and_wants_a_length() {
        let driver = create(PLAY_DRIVER, &serde_json::json!({"seconds": 2.0})).unwrap();
        assert_eq!(driver.length(), 2.0);
        assert!(create(PLAY_DRIVER, &serde_json::Value::Null).is_err());
        let unknown = create("nope", &serde_json::Value::Null).err().unwrap();
        assert!(unknown.contains(PLAY_DRIVER), "{unknown}");
    }
}
