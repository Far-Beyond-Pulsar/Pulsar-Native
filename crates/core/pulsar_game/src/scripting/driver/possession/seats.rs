//! Who plays in this game: players of the session who come, leave, or go on in
//! another zone.

use super::*;

impl Players {
    /// `player` went on in another zone, or is there already.
    pub(in crate::scripting::driver) fn plays_elsewhere(&mut self, player: PlayerId) {
        self.elsewhere.insert(player);
        self.seated.remove(&player);
    }

    /// Those who play elsewhere may not any more.
    pub(in crate::scripting::driver) fn look_again(&mut self) {
        self.seated.append(&mut self.elsewhere);
    }

    /// `player` came from another zone, if they were in one.
    pub(in crate::scripting::driver) fn plays_here(&mut self, player: PlayerId) {
        if self.elsewhere.remove(&player) {
            self.seated.insert(player);
        }
    }
}

impl ScriptDriver {
    /// Who on other machines plays the level: those who are new get a
    /// controller and a character at the next frame, those who are not named
    /// any more leave. A level that ends forgets them.
    pub(crate) fn seat_players(&mut self, players: &BTreeSet<PlayerId>) {
        let Players {
            seated, elsewhere, ..
        } = &mut self.players;
        elsewhere.retain(|player| players.contains(player));
        let same = seated.len() + elsewhere.len() == players.len() && seated.is_subset(players);
        if !same {
            *seated = players.difference(elsewhere).copied().collect();
        }
    }

    /// The players on other machines who play.
    pub(in crate::scripting::driver) fn players_here(&self) -> &[PlayerId] {
        &self.players.remote
    }

    /// The connection of `player` ended: who they were is forgotten, once
    /// scripts heard of it.
    pub(crate) fn part_with(&mut self, player: PlayerId) {
        self.players.ended.push(player);
    }

    /// Bring who plays in line with who should (`seat_players`), once the
    /// level's roles are there, and a saved level is as it was.
    pub(in crate::scripting::driver) fn admit_players(
        &mut self,
        world: &mut World,
        report: &mut DriverReport,
    ) {
        let ended = std::mem::take(&mut self.players.ended);
        for player in std::mem::replace(&mut self.players.ended_before, ended) {
            replication::set_identity(world, player, None);
            if self.zone.is_some() {
                // They may own something here and have played elsewhere.
                let theirs = world.query::<&replication::Owner>();
                let theirs = theirs.filter(|(_, owner)| owner.0 == player);
                #[expect(
                    clippy::needless_collect,
                    reason = "the loop changes the world the query borrows"
                )]
                for object in theirs.map(|(object, _)| object).collect::<Vec<_>>() {
                    replication::set_owner(world, object, None);
                }
            }
        }
        let Players { seated, remote, .. } = &self.players;
        let same = seated.len() == remote.len() && remote.iter().all(|p| seated.contains(p));
        if same || !self.roles_started || self.roles_held || self.saved_level.is_some() {
            return;
        }
        let gone = remote.iter().filter(|player| !seated.contains(player));
        let come = seated.iter().filter(|player| !remote.contains(player));
        let (gone, come): (Vec<_>, Vec<_>) = (gone.copied().collect(), come.copied().collect());
        for player in gone {
            self.see_off(world, player, false, report);
        }
        for player in come {
            if self.awaits_record(world, player) {
                continue;
            }
            if self.plays_elsewhere(world, player) {
                self.players.plays_elsewhere(player);
                self.forget_answer(world, player);
                continue;
            }
            if self.awaits_search(world, player) {
                continue;
            }
            self.players.remote.push(player);
            self.start_player(world, player, report);
        }
    }

    /// `player` leaves: what is theirs is captured (`returning`) and goes.
    /// `moves`: they go on in another zone, and own what they own.
    pub(in crate::scripting::driver) fn see_off(
        &mut self,
        world: &mut World,
        player: PlayerId,
        moves: bool,
        report: &mut DriverReport,
    ) {
        self.players.remote.retain(|other| *other != player);
        self.players.pending.remove(&player);
        // Numbers may be given again: a newcomer must not inherit it.
        self.player_spawn_points.remove(&player);
        self.end_possession_of(world, player, report);
        let record = self.begin_record(world, player);
        if let Some(state) = self.role_entity(GAME_STATE_ROLE) {
            let id = Value::Int(player);
            self.queue_hook(state, GAME_STATE_TRAIT_ID, "on_player_removed", vec![id]);
        }
        self.publish(Channel::Global, PlayerLeft { player });
        for role in [PLAYER_CHARACTER_ROLE, PLAYER_CONTROLLER_ROLE] {
            if let Some(entity) = self.role_of(role, Some(player)) {
                self.role_entities.retain(|owned| owned.entity != entity);
                self.apply_destroy(world, entity, report);
            }
        }
        // What else was theirs is the server's now, but for what came with
        // their character.
        let theirs = world.query::<&replication::Owner>();
        let theirs = theirs.filter(|(_, owner)| owner.0 == player);
        #[expect(
            clippy::needless_collect,
            reason = "the loop changes the world the query borrows"
        )]
        for object in theirs.map(|(object, _)| object).collect::<Vec<_>>() {
            if world.get::<PlayerSpawn>(object).is_some() {
                self.apply_destroy(world, object, report);
            } else if !moves {
                replication::set_owner(world, object, None);
            }
        }
        if let Some((identity, record)) = record {
            self.finish_record(world, identity, record);
        }
    }
}
