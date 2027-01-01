//! Game code as it is written in a project's `src/`: it reads and changes a
//! component, spawns objects, takes keys and saves.
//!
//! Put the Collector class in a level and play it. C collects a coin and leaves
//! a marker, F5 saves, and F9 loads the save.

use pulsar::events::builtin::KeyDown;
use pulsar::events::keycodes;
use pulsar::prelude::*;
use pulsar::scene::{SceneWorldExt, SpawnObject, Transform, TransformValue};

/// A component with only data. `#[property]` fields are saved.
#[pulsar::class]
pub struct Wallet {
    #[property]
    pub coins: i32,
}

impl Class for Wallet {}

#[pulsar::class(requires(Wallet))]
pub struct Collector {
    /// The keys pressed since the last frame.
    keys: Heard<KeyDown>,
}

impl Class for Collector {
    fn begin_play(&mut self, cx: &mut Cx) {
        self.keys = cx.listen();
    }

    fn tick(&mut self, cx: &mut Cx, _delta_seconds: f32) {
        for KeyDown { key } in self.keys.take() {
            let pressed = |name| keycodes::info_for_name(name).is_some_and(|k| k.code == key);
            if pressed("KeyC") {
                collect(cx);
            } else if pressed("F5") {
                cx.save_game("quick");
            } else if pressed("F9") {
                cx.load_game("quick");
            }
        }
    }
}

/// Add a coin to the object's wallet, and spawn a marker where it stands.
fn collect(cx: &mut Cx) {
    let Some(coins) = cx.edit::<Wallet, _>(|wallet| {
        wallet.coins += 1;
        wallet.coins
    }) else {
        return;
    };
    let position = cx
        .world
        .get::<Transform>(cx.entity)
        .map_or([0.0; 3], |transform| transform.load().position);
    match cx
        .world
        .spawn_object(SpawnObject::new(format!("Coin {coins}")))
    {
        Ok(marker) => {
            let transform = Transform::new(TransformValue {
                position,
                rotation: [0.0; 3],
                scale: [0.25; 3],
            });
            cx.world.insert(marker, transform);
        }
        Err(error) => tracing::warn!("no marker: {error}"),
    }
}
