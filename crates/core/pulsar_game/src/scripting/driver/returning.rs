//! Players on other machines who leave, and find what is theirs when they come
//! back: their controller, their character, what it carries, and the variables
//! of its scripts.
//!
//! When a player leaves, their objects are captured whole, as a save would,
//! and destroyed. The record is the level's: a saved game holds it, and so does
//! a level that was left. A player who comes back is known by their identity
//! (`pulsar_net::player`). Their objects are put into the world with the ids
//! they had, and their variables are restored around `begin_play` as a loaded
//! level's are (`restore`). A thing is in one place: what stayed behind is not
//! in the record, and what the record has is not in the level.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use engine_backend::scene::{PreparedLevelFile, SceneWorldExt};
use pulsar_class::replication::{self, PlayerId};
use pulsar_events::builtin::EntitySpawned;
use pulsar_events::gamma::Channel;
use pulsar_scenedb::{Entity, World};

use super::player::PlayerSpawn;
use super::roles::SessionRole;
use super::{DriverReport, ScriptDriver};
use crate::save::capture::{capture_player, Capture, Savable};
use crate::save::encode::encode_player;
use crate::save::format::{ParentState, SaveData};
use crate::save::news::{News, Place, Places};
use crate::save::restore::{patch_level, Restore};
use crate::scripting::commands::{CommandScope, WorldCommand};

/// Objects that are in the world again, as they left it or another zone.
pub(super) struct Returning {
    /// Whose they are, if a player's.
    player: Option<PlayerId>,
    save: Arc<SaveData>,
    /// Their scripts begin in this frame.
    begins: bool,
}

/// The object whose script `script` is (`driver::config::instance_id_for`).
pub(super) fn object_of(script: &str) -> &str {
    script.split_once("::").map_or(script, |(object, _)| object)
}

impl ScriptDriver {
    /// What a save holds of the players on other machines: those who play
    /// (`present`) and those who left.
    pub(crate) fn capture_players(&self, world: &World, present: bool, capture: &mut Capture) {
        let away = self.records.iter();
        let away = away.map(|(identity, save)| (identity.clone(), Arc::clone(save)));
        capture.away.extend(away);
        let me = self.local_player_id();
        if !present {
            let here = self.players_here().iter().filter(|player| **player != me);
            let here = here.filter_map(|player| replication::identity_of(world, *player));
            capture.travelled.extend(here.map(str::to_owned));
            return;
        }
        let savable = Savable::new(world, HashSet::new());
        for (player, objects) in self.objects_by_player(world) {
            let identity = replication::identity_of(world, player).filter(|_| player != me);
            let Some(identity) = identity.map(str::to_owned) else {
                continue;
            };
            match self
                .returning
                .iter()
                .find(|back| back.player == Some(player))
            {
                // Their scripts have not begun.
                Some(back) => capture.away.push((identity, self.as_now(world, back))),
                None => {
                    let theirs = self.capture_of(world, &savable, &objects);
                    capture.players.insert(identity, theirs);
                }
            }
        }
    }

    /// Whether the scripts of `player`, who came back, have not begun.
    pub(super) fn is_returning(&self, player: PlayerId) -> bool {
        self.returning
            .iter()
            .any(|back| back.player == Some(player))
    }

    /// Whether anything that came from another zone has not begun: no cut can
    /// have it yet.
    pub(super) fn is_arriving(&self) -> bool {
        self.returning.iter().any(|back| back.player.is_none())
    }

    /// Add to `news`, of a world whose objects are at `places`, the scripts of
    /// the level and of the players, and the records of those who are away.
    pub(crate) fn add_to_news(&self, world: &World, places: &Places, news: &mut News) {
        profiling::profile_scope!("Script::add_to_news");
        let place = |object: &Entity| places.of.get(object).copied();
        let savable = Savable::new(world, HashSet::new());
        let mut of_players: HashMap<PlayerId, Vec<String>> = HashMap::new();
        let mut of_the_level = self.globals.clone();
        for (object, script) in self.bound_instances() {
            match place(&object) {
                Some(Place::Player(player)) if savable.is(object) => {
                    of_players.entry(player).or_default().push(script);
                }
                Some(Place::Session) => of_the_level.push(script),
                None if savable.is(object) => of_the_level.push(script),
                _ => {}
            }
        }
        let capture = &mut news.capture;
        let kept = |object| place(&object).is_some() || savable.is(object);
        self.capture_variables(world, of_the_level.into_iter(), &kept, capture);
        capture.spawn_serial = self.spawn_serial;
        capture.rules = self.kept_rules_state(world);
        let named = |object| world.stable_id_of(object).is_some();
        for (player, scripts) in of_players {
            let who = places.players.get(&player);
            if let Some(theirs) = who.and_then(|who| capture.players.get_mut(who)) {
                self.capture_variables(world, scripts.into_iter(), &named, theirs);
            }
        }
        let away = self.records.iter();
        let away = away.map(|(who, save)| (who.clone(), Arc::clone(save)));
        capture.away.extend(away);
        for back in &self.returning {
            let who = back
                .player
                .and_then(|player| replication::identity_of(world, player));
            if let Some(who) = who {
                capture
                    .away
                    .push((who.to_owned(), self.as_now(world, back)));
            }
        }
    }

    /// What is `back`, as it is in the world by now, for its scripts have not
    /// begun and others may have given it something, or taken it.
    fn as_now(&self, world: &World, back: &Returning) -> Arc<SaveData> {
        let objects = match back.player {
            Some(player) => self.objects_by_player(world).remove(&player),
            None => {
                let ids = back.save.objects.keys();
                Some(ids.filter_map(|id| world.entity_for(id)).collect())
            }
        };
        let savable = Savable::new(world, HashSet::new());
        let objects = capture_player(&savable, &objects.unwrap_or_default());
        Arc::new(SaveData {
            scripts: back.save.scripts.clone(),
            ..encode_player(&objects, &self.registry)
        })
    }

    pub(super) fn capture_of(
        &self,
        world: &World,
        savable: &Savable,
        objects: &HashSet<Entity>,
    ) -> Capture {
        let mut capture = capture_player(savable, objects);
        let scripts = objects.iter().filter(|object| savable.is(**object));
        let scripts = scripts.filter_map(|object| self.tracked.get(object)?.instance.clone());
        let named = |entity| world.stable_id_of(entity).is_some();
        self.capture_variables(world, scripts, &named, &mut capture);
        capture
    }

    /// `player` leaves, and their objects are about to go: what they are, and
    /// who the player is. `None` for one who cannot be told from others.
    pub(super) fn begin_record(
        &mut self,
        world: &World,
        player: PlayerId,
    ) -> Option<(String, Capture)> {
        let identity = replication::identity_of(world, player)?.to_owned();
        let of_theirs = |back: &Returning| back.player == Some(player);
        let back = self.returning.iter().position(of_theirs);
        if let Some(back) = back {
            // Their scripts have not begun: the variables are as they were.
            let back = self.returning.swap_remove(back);
            let record = self.as_now(world, &back);
            self.records.insert(identity, record);
            return None;
        }
        let objects = self.objects_by_player(world).remove(&player)?;
        let savable = Savable::new(world, HashSet::new());
        let capture = self.capture_of(world, &savable, &objects);
        Some((identity, capture))
    }

    /// The objects of the player went, but for what a script took from them
    /// as they did: that is not theirs any more.
    pub(super) fn finish_record(&mut self, world: &World, identity: String, mut capture: Capture) {
        let went = |id: &str| world.entity_for(id).is_none();
        capture.objects.retain(|id, _| went(id));
        capture.scripts.retain(|(id, _)| went(object_of(id)));
        let record = encode_player(&capture, &self.registry);
        self.records.insert(identity, Arc::new(record));
    }

    /// Put the objects of `player` into the world as they left, if they were
    /// here before, or in another zone. Their scripts begin when the lifecycle says so, like
    /// those of any object that was spawned.
    pub(super) fn bring_back(
        &mut self,
        world: &mut World,
        player: PlayerId,
        report: &mut DriverReport,
    ) {
        let identity = replication::identity_of(world, player).filter(|_| self.authority);
        let Some(identity) = identity.map(str::to_owned) else {
            return;
        };
        self.used_record(&identity);
        let aboard = self.take_aboard(&identity);
        let Some(record) = self.records.remove(&identity) else {
            return;
        };
        let objects = record.objects.len();
        let owner = |_: &str| Some(player);
        if self.put_in(
            world,
            SaveData::clone(&record),
            Some(player),
            &owner,
            report,
        ) {
            self.put_on_frames(world, &identity);
            if let Some(place) = aboard {
                self.put_aboard(world, &place, player);
            }
            tracing::info!(player, objects, "A player came back");
        }
    }

    /// Put `save` into the world: what is `player`'s, or came from another
    /// zone. `owner` says who owns what is under nothing else of it. `false`:
    /// it could not be done, and nothing of it is there.
    pub(super) fn put_in(
        &mut self,
        world: &mut World,
        mut save: SaveData,
        player: Option<PlayerId>,
        owner: &dyn Fn(&str) -> Option<PlayerId>,
        report: &mut DriverReport,
    ) -> bool {
        profiling::profile_scope!("Script::put_in");
        // The real ones come.
        self.drop_copies(world, save.objects.keys());
        self.leave_out(world, &mut save);
        let mut objects = PreparedLevelFile::empty(&self.registry);
        patch_level(&mut objects, &save);
        if let Err(error) = objects.add_to(world) {
            let message = match player {
                Some(_) => format!("A player who came back starts over: {error}"),
                None => format!("What came from another zone is lost: {error}"),
            };
            tracing::error!("{message}");
            report.failures.push(message);
            for id in save.objects.keys() {
                if let Some(entity) = world.entity_for(id) {
                    world.despawn_tree(entity);
                }
            }
            return false;
        }
        self.note_came(&save);
        let save = Arc::new(save);
        Restore::begin(world, Arc::clone(&save), false).step(world, Duration::MAX);
        for (id, state) in &save.objects {
            let (Some(entity), Some(spawned)) = (world.entity_for(id), &state.spawned) else {
                continue;
            };
            if player.is_some() {
                report.spawned.push(entity);
                let bits = entity.bits();
                self.publish(Channel::Global, EntitySpawned { entity: bits });
            }
            let under_theirs = matches!(&state.parent,
                Some(ParentState::Object(parent)) if save.objects.contains_key(parent));
            if under_theirs {
                continue;
            }
            // Before its script begins.
            replication::set_owner(world, entity, owner(id));
            if player.is_none() {
                continue;
            }
            match spawned.role.as_deref().and_then(pulsar_traits::roles::role) {
                Some(role) => self.role_entities.push(SessionRole {
                    role: role.id,
                    player,
                    entity,
                }),
                None => world.insert(entity, PlayerSpawn),
            }
        }
        self.returning.push(Returning {
            player,
            save,
            begins: false,
        });
        true
    }

    /// Take out of `save`, a player's, what is in the world already, and a
    /// controller or a character that is not of the class the level gives now,
    /// with what is under it.
    fn leave_out(&mut self, world: &World, save: &mut SaveData) {
        let mut out: HashSet<String> = HashSet::new();
        for (id, state) in &save.objects {
            let role = state.spawned.as_ref().and_then(|s| s.role.as_deref());
            let other_class = role.is_some_and(|role| {
                let wanted = self.world_roles.clone();
                let wanted = wanted.usable(role).and_then(|b| self.resolve_role_class(b));
                let class = state.spawned.as_ref().and_then(|s| s.class.as_ref());
                let class = class.and_then(|c| serde_json::from_value(c.clone()).ok());
                let class = class.and_then(|instance| self.resolve(&instance));
                !matches!((wanted, class), (Some(w), Some(c)) if w.id == c.id)
            });
            if other_class || world.entity_for(id).is_some() {
                tracing::warn!(object = %id, other_class, "Not given back to its player");
                out.insert(id.clone());
            }
        }
        if out.is_empty() {
            return;
        }
        let parent_of = |id: &str| match &save.objects.get(id)?.parent {
            Some(ParentState::Object(parent)) => Some(parent.clone()),
            Some(ParentState::None) => None,
            // One its class generated, where the class puts it.
            None => Some(id.rsplit_once('#')?.0.to_owned()),
        };
        let is_under = |id: &&String| {
            // No longer than there are objects, whatever the file says.
            std::iter::successors(Some((*id).clone()), |id| parent_of(id))
                .take(save.objects.len() + 1)
                .any(|id| out.contains(&id))
        };
        let gone: HashSet<String> = save.objects.keys().filter(is_under).cloned().collect();
        save.objects.retain(|id, _| !gone.contains(id));
        save.scripts
            .retain(|script, _| !gone.contains(object_of(script)));
    }

    /// The controller or the character `player` came back with.
    pub(super) fn returned_role(&self, role: &str, player: PlayerId) -> Option<Entity> {
        (self.returning.iter())
            .any(|back| back.player == Some(player))
            .then(|| self.role_of(role, Some(player)))?
    }

    /// Give the players whose scripts begin in this frame their variables.
    pub(super) fn restore_returning(&mut self, world: &World) {
        for at in 0..self.returning.len() {
            let save = Arc::clone(&self.returning[at].save);
            let begins = save.objects.keys().all(|id| {
                let entity = world.entity_for(id);
                entity.is_none_or(|entity| {
                    pulsar_class::world::class_instance_of(world, entity).is_none()
                        || self.tracked.contains_key(&entity)
                })
            });
            if begins {
                self.restore_scripts(world, &save);
                // What `begin_play` changes is put back to this.
                let now = self.as_now(world, &self.returning[at]);
                let back = &mut self.returning[at];
                (back.save, back.begins) = (now, true);
            }
        }
    }

    /// Their scripts began: put back what `begin_play` changed, and drop what
    /// it spawned.
    pub(super) fn finish_returning(&mut self, world: &mut World, scope: &mut CommandScope) {
        let (began, wait) = std::mem::take(&mut self.returning)
            .into_iter()
            .partition(|back| back.begins);
        self.returning = wait;
        let began: Vec<Returning> = began;
        for back in began {
            let theirs = |world: &World, command: &WorldCommand| match command {
                WorldCommand::Spawn { by: Some(by), .. } => match back.player {
                    Some(player) => replication::owner_of(world, *by) == Some(player),
                    None => {
                        let by = world.stable_id_of(*by);
                        by.is_some_and(|by| back.save.objects.contains_key(by))
                    }
                },
                _ => false,
            };
            self.restore_again(world, scope, &back.save, &theirs);
        }
    }
}
