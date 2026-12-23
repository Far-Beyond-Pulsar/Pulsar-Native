//! A client's side: mirror what the server says into the local world.

use engine_backend::scene::lock::SceneLockExt as _;
use std::collections::HashMap;

use engine_backend::scene::{SceneWorldExt, SpawnObject};
use pulsar_scene_model::Transform;
use pulsar_scenedb::{Entity, World};

use super::protocol::ServerMessage;
use super::remote::Remote;
use super::shown::Shown;
use super::{lanes_of, transform_of, Lanes};
use crate::tick::TickLoop;

struct Mirrored {
    entity: Entity,
    /// Made here because the server said so (not part of the level).
    created: bool,
}

/// An object the server introduced whose state is not here yet.
struct Expected {
    stable_id: String,
    name: String,
    class: String,
}

pub(super) struct Client {
    remote: Remote,
    expected: HashMap<u32, Expected>,
    objects: HashMap<u32, Mirrored>,
    /// Since this side joined.
    shown: Option<Shown>,
}

impl Client {
    pub fn new(connection: pulsar_net::game::Client) -> Self {
        Self {
            remote: Remote::new(connection),
            expected: HashMap::new(),
            objects: HashMap::new(),
            shown: None,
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
        object: Expected,
        lanes: &Lanes,
    ) -> Option<Mirrored> {
        let Expected {
            stable_id,
            name,
            class,
        } = object;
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
                    &class,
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
                ServerMessage::Level { level, .. } => self.change_level(game, level),
                ServerMessage::Spawn {
                    net,
                    stable_id,
                    name,
                    class,
                } => {
                    self.remote.follow(net);
                    let object = Expected {
                        stable_id,
                        name,
                        class,
                    };
                    self.expected.insert(net, object);
                }
                ServerMessage::Left { objects, .. } => {
                    for net in objects {
                        self.remote.unfollow(net);
                        self.expected.remove(&net);
                        if let Some(shown) = &mut self.shown {
                            shown.forget(net);
                        }
                        if let Some(object) = self.objects.remove(&net).filter(|o| o.created) {
                            Self::remove(game, &mut store.write_traced().world, object.entity);
                        }
                    }
                }
                ServerMessage::Destroyed { stable_id } => {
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

    /// Every mirrored object is gone; the load of `level` replaces the world.
    fn change_level(&mut self, game: &mut TickLoop, level: Option<String>) {
        self.expected.clear();
        self.shown = None;
        self.remote.unfollow_all();
        let objects = std::mem::take(&mut self.objects);
        match level {
            Some(level) if game.current_level() != Some(level.as_str()) => {
                game.request_level(level);
            }
            Some(_) => {}
            None => {
                let store = game.scene_store.clone();
                let mut store = store.write_traced();
                for object in objects.into_values().filter(|o| o.created) {
                    Self::remove(game, &mut store.world, object.entity);
                }
            }
        }
    }

    /// Make the expected objects whose state has arrived.
    fn spawn_arrived(&mut self, game: &mut TickLoop) {
        let remote = &self.remote;
        let arrived: Vec<_> = self
            .expected
            .extract_if(|net, _| remote.state(*net).is_some())
            .collect();
        if arrived.is_empty() {
            return;
        }
        let store = game.scene_store.clone();
        let mut store = store.write_traced();
        for (net, object) in arrived {
            let Some((_, lanes)) = self.remote.state(net) else {
                continue;
            };
            if let Some(object) = Self::spawn(game, &mut store.world, object, lanes) {
                self.objects.insert(net, object);
            }
        }
    }

    /// The server's state wins: write it wherever the local world differs.
    fn enforce(&mut self, world: &mut World, now: u64) {
        let Some(rules) = self.remote.rules() else {
            return;
        };
        let schema = &rules.schema;
        let shown = self
            .shown
            .get_or_insert_with(|| Shown::new(schema.clone(), rules.send_hz));
        for net in self.objects.keys() {
            if let Some((tick, lanes)) = self.remote.state(*net) {
                shown.hear(*net, *tick, lanes);
            }
        }
        shown.advance(now);
        for (net, object) in &self.objects {
            let Some(lanes) = shown.place(*net) else {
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
                    *transform.get_mut() = transform_of(&lanes);
                }
            }
        }
    }

    fn look(&mut self, game: &TickLoop) {
        let store = game.scene_store.read_traced();
        let camera =
            crate::camera_selection::select_world_camera(&store, game.view_targets().local());
        if let Some(camera) = camera {
            self.remote.look_from(camera.position.to_array());
        }
    }

    pub fn tick(&mut self, game: &mut TickLoop, now: u64, loading: bool) {
        self.remote.receive(now);
        if !loading {
            self.apply(game);
            if !game.level_load_pending() {
                self.spawn_arrived(game);
                self.enforce(&mut game.scene_store.write_traced().world, now);
            }
            self.look(game);
        }
        self.remote.send(now);
    }

    pub fn close(&mut self, now: u64) {
        self.remote.close(now);
    }
}
