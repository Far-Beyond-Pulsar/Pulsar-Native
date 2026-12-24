//! A world in which things go round, and the server of it.

use std::net::SocketAddr;

use engine_backend::scene::{SceneWorldExt, SpawnObject, Transform, TransformValue};
use pulsar_game::net::Certificate;
use pulsar_game::tick::TickLoop;
use pulsar_scenedb::Entity;

use crate::seen::{game, NAME, OBJECTS};
use crate::Result;

/// What players must know.
pub const PASSWORD: &str = "page";

pub struct Server {
    pub game: TickLoop,
    pub address: SocketAddr,
    /// Of the certificate that browsers see.
    pub hash: String,
    movers: Vec<Entity>,
    round: u32,
}

/// Where an object is after so many steps.
fn place(index: usize, round: u32) -> [f64; 3] {
    let far = 5.0 + index as f64 * 0.35;
    let angle = index as f64 * 2.4 + f64::from(round) * 0.4 / far;
    [far * angle.cos(), 0.0, far * angle.sin()]
}

impl Server {
    pub fn open(port: u16) -> Result<Self> {
        let mut game = game();
        let address = game.host(([127, 0, 0, 1], port).into(), Some(PASSWORD))?;
        let hash = game.admit_browsers(Certificate::MadeHere)?;
        let mut movers = Vec::new();
        for index in 0..OBJECTS {
            let object = SpawnObject::new("Mover")
                .with_id(format!("{NAME}{index}"))
                .with_transform(TransformValue {
                    position: place(index, 0),
                    ..TransformValue::default()
                });
            let entity = game.scene_store.write().world.spawn_object(object)?;
            game.replicate(entity);
            movers.push(entity);
        }
        Ok(Self {
            game,
            address,
            hash,
            movers,
            round: 0,
        })
    }

    /// Move everything a little.
    pub fn go_on(&mut self) {
        self.round += 1;
        let mut store = self.game.scene_store.write();
        for (index, &entity) in self.movers.iter().enumerate() {
            if let Some(mut transform) = store.world.get_mut::<Transform>(entity) {
                transform.get_mut().position = place(index, self.round);
            }
        }
    }

    /// End so many objects, from the last.
    pub fn end(&mut self, count: usize) {
        let mut store = self.game.scene_store.write();
        for entity in self.movers.drain(self.movers.len() - count..) {
            store.world.despawn(entity);
        }
    }
}
