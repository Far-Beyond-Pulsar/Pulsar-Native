//! The players of a gateway, between them and the zones.

use super::*;
use crate::net::protocol::Answered;

impl Player {
    /// They control object `pawn` from now on, 0 for nothing. Returns what
    /// tells them.
    pub(super) fn control(&mut self, pawn: u32) -> ServerMessage {
        self.pawn = pawn;
        self.turn += 1;
        if pawn == 0 {
            self.view = None;
        }
        let turn = self.turn;
        ServerMessage::Controls { net: pawn, turn }
    }
}

impl Merge {
    /// Take what a player here said.
    pub fn hear_player(&mut self, heard: Heard) {
        match heard {
            Heard::Ready {
                player,
                since,
                identity,
            } => {
                // It may not have heard yet that the level is another one.
                if since.is_some_and(|since| since != self.since) || self.level.is_none() {
                    return;
                }
                self.say_all(&GatewaySays::Joined {
                    player: self.base + player,
                    identity: identity.clone(),
                });
                self.players.insert(
                    player,
                    Player {
                        identity,
                        pawn: 0,
                        turn: 0,
                        at: None,
                        view: None,
                    },
                );
            }
            Heard::Left { player } => {
                if self.players.remove(&player).is_some() {
                    let player = self.base + player;
                    self.say_all(&GatewaySays::Left { player });
                }
            }
            Heard::Call { player, mut call } => {
                let Some(object) = self.objects.get(&call.net) else {
                    return;
                };
                let zone = object.zone;
                call.net = object.there;
                call.seen = call.seen.and_then(|seen| self.slot_of(zone, seen));
                let player = self.base + player;
                self.say_to(zone, GatewaySays::Call { player, call });
            }
            Heard::Asks {
                player,
                turn,
                first,
                asks,
            } => {
                let known = self.players.get(&player).filter(|known| known.turn == turn);
                let Some((zone, turn)) = known.and_then(|known| known.at) else {
                    return;
                };
                let player = self.base + player;
                let asks = write_ask_bytes(asks.into_iter());
                let says = GatewaySays::Asks {
                    player,
                    turn,
                    first,
                    asks,
                };
                self.say_to(zone, says);
            }
            Heard::Steers {
                player,
                number,
                steered,
            } => {
                // Each goes to the zone that has the object.
                let mut by_zone: BTreeMap<Zone, Vec<Steered>> = BTreeMap::new();
                for one in steered {
                    if let Some(object) = self.objects.get(&one.net) {
                        by_zone.entry(object.zone).or_default().push(Steered {
                            net: object.there,
                            ..one
                        });
                    }
                }
                let player = self.base + player;
                for (zone, steered) in by_zone {
                    let says = GatewaySays::Steers {
                        player,
                        number,
                        steered,
                    };
                    self.say_to(zone, says);
                }
            }
            // What zones say to each other.
            Heard::Met(_) | Heard::Lost(_) | Heard::Near(..) => {}
            // Nobody plays on the machine of a gateway.
            Heard::Voice(_) => {}
            Heard::Speech(speech) => self.pass_on(speech),
        }
    }

    /// Have a zone tell the other gateways what a player here says: the one
    /// their character is in, or another while that is not there.
    fn pass_on(&mut self, mut speech: Speech) {
        let passes = |zone: &Zone| {
            let zone = self.zones.get(zone);
            zone.is_some_and(|zone| zone.speaks && zone.others)
        };
        let player = self.here(speech.player);
        let at = player.and_then(|player| self.players[&player].at);
        let at = at.map(|(zone, _)| zone).filter(passes);
        let Some(by) = at.or_else(|| self.zones.keys().copied().find(passes)) else {
            return;
        };
        let character = self.objects.get(&speech.speaks.net);
        let (zone, there) = character.map_or((by, 0), |object| (object.zone, object.there));
        speech.speaks.net = there;
        let speech = (zone.0, speech);
        self.speech.entry(by).or_default().push(speech);
    }

    /// Players at another gateway say something. Where they are is known here
    /// too, and in a flying planet's way further than when they said it.
    pub(super) fn take_speech(&mut self, speech: Vec<(u16, Speech)>) {
        let speech = speech.into_iter().map(|(zone, mut speech)| {
            // 0 is no character.
            let net = self.number(Zone(zone), speech.speaks.net);
            speech.speaks.net = net.unwrap_or(0);
            let spot = net.and_then(|net| self.objects.get(&net)?.spot);
            let at = spot.and_then(|spot| self.grounds.in_world(spot));
            if speech.at.is_some() && at.is_some() {
                speech.at = at;
            }
            speech
        });
        let order = Order::Speech(speech.collect());
        self.orders.push(order);
    }

    pub(super) fn say_to(&mut self, zone: Zone, says: GatewaySays) {
        if self.zones.get(&zone).is_some_and(|zone| zone.speaks) {
            self.say.push((zone, says));
        }
    }

    /// The player here whom the zones call `player`.
    pub(super) fn here(&self, player: u32) -> Option<u32> {
        let here = player.checked_sub(self.base)?;
        self.players.contains_key(&here).then_some(here)
    }

    pub(super) fn take_players(
        &mut self,
        zone: Zone,
        views: Vec<(u32, Spot)>,
        stood: Vec<(u32, crate::net::protocol::Stood)>,
    ) {
        for (player, spot) in views {
            let place = self.spot(zone, spot);
            let player = self.here(player).and_then(|p| self.players.get_mut(&p));
            if let Some(player) = player {
                player.view = place.or(player.view);
            }
        }
        for (player, mut stood) in stood {
            let Some(here) = self.here(player) else {
                continue;
            };
            let player = &self.players[&here];
            if player.at == Some((zone, stood.turn)) {
                stood.turn = player.turn;
                self.next.stood.retain(|(other, _)| *other != here);
                self.next.stood.push((here, stood));
            }
        }
    }

    /// How what the players here steer goes, which the zone that has it says.
    pub(super) fn take_answers(&mut self, zone: Zone, answers: Vec<(u32, Answered)>) {
        for (player, answered) in answers {
            let here = self.here(player).zip(self.number(zone, answered.net));
            let Some((here, net)) = here else {
                continue;
            };
            // It went on in another zone.
            let is_there = self.objects.get(&net).is_some_and(|it| it.zone == zone);
            if is_there {
                let told = &mut self.next.answers;
                told.retain(|(player, other)| (*player, other.net) != (here, net));
                told.push((here, Answered { net, ..answered }));
            }
        }
    }

    /// Who may hear the players here, which the zone their character is in
    /// says.
    pub(super) fn take_speaks(&mut self, zone: Zone, speaks: Vec<(u32, Option<Speaks>)>) {
        for (player, speaks) in speaks {
            let Some(here) = self.here(player) else {
                continue;
            };
            let is_there = self.players[&here].at.is_some_and(|(at, _)| at == zone);
            let speaks = speaks.map(|speaks| Speaks {
                net: self.number(zone, speaks.net).unwrap_or(0),
                ..speaks
            });
            if is_there {
                self.next.speaks.retain(|(other, _)| *other != here);
                self.next.speaks.push((here, speaks));
            }
        }
    }

    /// `zone` has `message` for the player `here`.
    pub(super) fn tell(&mut self, zone: Zone, here: u32, message: ServerMessage) {
        let message = match message {
            ServerMessage::Owns { net, yours } => {
                let Some(net) = self.number(zone, net) else {
                    return;
                };
                let Some(object) = self.objects.get_mut(&net) else {
                    return;
                };
                if (object.owner == Some(here)) == yours {
                    return;
                }
                object.owner = yours.then_some(here);
                ServerMessage::Owns { net, yours }
            }
            ServerMessage::Controls { net, turn } => {
                let pawn = self.number(zone, net).unwrap_or(0);
                let Some(player) = self.players.get_mut(&here) else {
                    return;
                };
                let elsewhere = player.at.is_some_and(|(at, _)| at != zone);
                if pawn == 0 && elsewhere {
                    return;
                }
                player.at = Some((zone, turn));
                if pawn == player.pawn {
                    return;
                }
                player.control(pawn)
            }
            // Of an object that is this player's alone: said when it ends.
            ServerMessage::Gone { .. } => return,
            message => message,
        };
        self.next.tell(here, message);
    }
}
