//! A client's side: mirror what the server says into the local world.

use engine_backend::scene::lock::SceneLockExt as _;
use std::collections::HashMap;

use engine_backend::scene::{SceneWorldExt, SpawnObject};
use pulsar_scene_model::Transform;
use pulsar_scenedb::{Entity, World};

use super::protocol::ServerMessage;
use super::remote::Remote;
use super::{lanes_of, session_config, transform_of, Lanes};
use crate::tick::TickLoop;

struct Mirrored {
    entity: Entity,
    /// Made here because the server said so (not part of the level).
    created: bool,
}

pub(super) struct Client {
    remote: Remote,
    objects: HashMap<u32, Mirrored>,
}

impl Client {
    pub fn new(connection: pulsar_net::game::Client) -> Self {
        Self {
            remote: Remote::new(connection),
            objects: HashMap::new(),
        }
    }

    pub fn counts(&self) -> (usize, usize) {
        (usize::from(self.remote.joined()), self.objects.len())
    }

    fn remove(game: &mut TickLoop, world: &mut World, entity: Entity) {
        if !world.is_alive(entity) {
            return;
        }
        match &game.scripts {
            Some(driver) => {
                let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
                driver.destroy_mirrored(world, entity);
            }
            None => world.despawn_tree(entity),
        }
    }

    /// Make the object a spawn message names, or find the level's.
    fn spawn(
        game: &mut TickLoop,
        world: &mut World,
        stable_id: String,
        name: String,
        class: &str,
        lanes: &Lanes,
    ) -> Option<Mirrored> {
        if let Some(entity) = world.entity_for(&stable_id) {
            return Some(Mirrored {
                entity,
                created: false,
            });
        }
        let entity = match (&game.scripts, class.is_empty()) {
            (Some(driver), false) => {
                let entity = world.spawn();
                let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
                driver.spawn_mirrored(
                    world,
                    entity,
                    class,
                    stable_id,
                    [lanes[0], lanes[1], lanes[2]],
                );
                world.is_alive(entity).then_some(entity)?
            }
            _ => world
                .spawn_object(
                    SpawnObject::new(name)
                        .with_id(stable_id)
                        .with_transform(transform_of(lanes)),
                )
                .map_err(|error| tracing::warn!("Could not mirror an object: {error}"))
                .ok()?,
        };
        Some(Mirrored {
            entity,
            created: true,
        })
    }

    /// Apply queued messages, in order, until one needs a level loaded.
    fn apply(&mut self, game: &mut TickLoop) {
        let store = game.scene_store.clone();
        while !game.level_load_pending() {
            let Some(message) = self.remote.next_message() else {
                break;
            };
            match message {
                ServerMessage::Level { level } => {
                    // The load replaces the world's objects.
                    self.objects.clear();
                    self.remote.states.clear();
                    if game.current_level() != Some(level.as_str()) {
                        game.request_level(level);
                    }
                }
                ServerMessage::Spawn {
                    net,
                    tick,
                    stable_id,
                    name,
                    class,
                    lanes,
                } => {
                    if self.objects.contains_key(&net) {
                        continue;
                    }
                    let mut store = store.write_traced();
                    if let Some(object) =
                        Self::spawn(game, &mut store.world, stable_id, name, &class, &lanes)
                    {
                        self.objects.insert(net, object);
                        self.remote.start_from(net, tick, lanes);
                    }
                }
                ServerMessage::Hide { net } => {
                    self.remote.states.remove(&net);
                    if let Some(object) = self.objects.remove(&net) {
                        if object.created {
                            Self::remove(game, &mut store.write_traced().world, object.entity);
                        }
                    }
                }
                ServerMessage::Despawn { net, stable_id } => {
                    if let Some(net) = net {
                        self.remote.states.remove(&net);
                        self.objects.remove(&net);
                    }
                    let mut store = store.write_traced();
                    if let Some(entity) = store.world.entity_for(&stable_id) {
                        Self::remove(game, &mut store.world, entity);
                    }
                }
                ServerMessage::Refused { reason } => {
                    tracing::error!("The server refused: {reason}")
                }
                ServerMessage::Bye => tracing::info!("The server closed the session"),
                ServerMessage::Welcome { .. } => {}
            }
        }
    }

    /// The server's state wins: write it wherever the local world differs.
    fn enforce(&self, world: &mut World) {
        let Some(step) = self.remote.position_step() else {
            return;
        };
        let schema = session_config(step).groups.remove(0).schema;
        for (net, object) in &self.objects {
            let Some((_, lanes)) = self.remote.states.get(net) else {
                continue;
            };
            let Some(local) = world
                .get::<Transform>(object.entity)
                .map(|t| pulsar_scenedb::SharedCell::load(t))
            else {
                continue;
            };
            let local = lanes_of(&local);
            if (0..9).any(|i| schema.quantise(i, local[i]) != schema.quantise(i, lanes[i])) {
                if let Some(mut transform) = world.get_mut::<Transform>(object.entity) {
                    *transform.get_mut() = transform_of(lanes);
                }
            }
        }
    }

    fn report_view(&mut self, game: &TickLoop, now: u64) {
        if !self.remote.view_due(now) {
            return;
        }
        let store = game.scene_store.read_traced();
        let camera =
            crate::camera_selection::select_world_camera(&store, game.view_targets().local());
        if let Some(camera) = camera {
            self.remote
                .report_view(camera.position.to_array().map(|v| v as f32));
        }
    }

    pub fn tick(&mut self, game: &mut TickLoop, now: u64, loading: bool) {
        self.remote.receive(now);
        if !loading {
            self.apply(game);
            if !game.level_load_pending() {
                self.enforce(&mut game.scene_store.write_traced().world);
            }
            self.report_view(game, now);
        }
        self.remote.send(now);
    }

    pub fn close(&mut self, now: u64) {
        self.remote.close(now);
    }
}
