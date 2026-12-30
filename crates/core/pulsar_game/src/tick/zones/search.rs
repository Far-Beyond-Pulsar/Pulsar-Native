//! Players who went on from here, when a zone lost its store since: whether
//! they are anywhere (`crate::zones::search`). Who is not begins anew.

use engine_backend::scene::lock::SceneLockExt as _;

use crate::save::keep::{unpack, HasAsk};
use crate::scripting::driver::Bundle;
use crate::tick::TickLoop;
use crate::zones::moves::Word;
use crate::zones::search::{Ask, Search, Watches};
use crate::zones::Zone;

#[derive(Default)]
pub(super) struct Finding {
    search: Search,
    watches: Watches,
    /// What this zone said to itself.
    to_me: Vec<Ask>,
    /// Those that were found, for the store: they need not be looked for again
    /// until another zone loses its store.
    found: Vec<String>,
}

impl Finding {
    pub fn met(&mut self, zone: Zone) {
        self.search.met(zone);
    }

    pub fn lost(&mut self, zone: Zone) {
        self.search.lost(zone);
        self.watches.lost(zone);
    }

    pub fn hear(&mut self, from: Zone, ask: Ask) {
        self.search.hear(from, &ask);
        self.watches.hear(from, ask);
    }

    /// `player` came to this zone or went on from it.
    pub fn saw(&mut self, player: &str) {
        self.watches.saw(player);
    }

    /// Another zone lost its store.
    pub fn began_anew(&mut self) {
        self.found.clear();
    }

    pub fn take_found(&mut self) -> Vec<String> {
        std::mem::take(&mut self.found)
    }
}

impl TickLoop {
    /// Go on with the searches of this zone and of the others. Everything that
    /// came is in the world.
    pub(super) fn advance_search(&mut self) {
        let (Some(zoned), Some(driver)) = (&mut self.zoned, &self.scripts) else {
            return;
        };
        let me = zoned.me;
        for ask in std::mem::take(&mut zoned.finding.to_me) {
            zoned.finding.hear(me, ask);
        }
        let mut driver = driver.lock().unwrap_or_else(|p| p.into_inner());
        let mut says = Vec::new();
        let mut say = |zone: Zone, ask: Ask| says.push((zone, ask));
        let Finding {
            search,
            watches,
            found,
            ..
        } = &mut zoned.finding;
        if watches.any_begins() {
            let mut here = driver.has_here(&self.scene_store.read_traced().world);
            for parcel in zoned.moves.parcels() {
                // One that cannot be read is told of where it arrives.
                let bundle = unpack::<Bundle>("a parcel", parcel);
                here.extend(bundle.into_iter().flat_map(|it| it.players.into_keys()));
            }
            watches.begin(|player| here.contains(player), &mut say);
        }
        watches.answer(zoned.map.version(), &mut say);
        search.want(driver.sought());
        for (player, is_somewhere) in search.advance(&zoned.map, me, &mut say) {
            if !is_somewhere {
                tracing::info!("A player who was in a zone that lost its store begins anew");
            } else {
                found.push(player.clone());
            }
            driver.searched(player, is_somewhere);
        }
        let to_ask = watches.ask_store();
        drop(driver);
        for (zone, ask) in says {
            if zone == me {
                zoned.finding.to_me.push(ask);
            } else {
                zoned.wire.say(zone, Word::Search(ask));
            }
        }
        for (by, number, players) in to_ask {
            self.ask_who_is_kept(HasAsk {
                by,
                number,
                players,
            });
        }
    }

    /// The store has these of the players a zone asked for; `None`: it could not
    /// be read.
    pub(in crate::tick) fn hear_who_is_kept(
        &mut self,
        by: Zone,
        number: u64,
        has: Option<Vec<String>>,
    ) {
        if let Some(zoned) = &mut self.zoned {
            zoned.finding.watches.hear_store(by, number, has);
        }
    }
}
