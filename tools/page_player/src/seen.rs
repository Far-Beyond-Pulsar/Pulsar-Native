//! What a player sees, as the page tells the server of the page.

use engine_backend::scene::{SceneWorldExt, Transform};
use pulsar_core::TickMode;
use pulsar_game::tick::TickLoop;
use serde::{Deserialize, Serialize};

/// Ends the name of each object of the world.
pub const NAME: &str = "mover";
/// How many there are.
pub const OBJECTS: usize = 200;

/// One look.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Seen {
    pub joined: bool,
    /// Where each object is that is there, by its number.
    pub objects: Vec<(usize, [f64; 3])>,
    /// How long the last step of the game took, in milliseconds.
    pub step_ms: f64,
}

impl Seen {
    /// What there is in `game`.
    pub fn by(game: &TickLoop) -> Self {
        let store = game.scene_store.read();
        let place = |index: usize| {
            let entity = store.world.entity_for(&format!("{NAME}{index}"))?;
            let transform = store.world.get::<Transform>(entity)?;
            Some((index, transform.load().position))
        };
        Self {
            joined: game.net_status().peers > 0,
            objects: (0..OBJECTS).filter_map(place).collect(),
            step_ms: 0.0,
        }
    }
}

/// A game with an empty world.
pub fn game() -> TickLoop {
    pulsar_settings::register_all_settings(engine_state::settings::global_config());
    let dt = std::time::Duration::from_millis(16);
    TickLoop::new(TickMode::Fixed { dt }, 1)
}
