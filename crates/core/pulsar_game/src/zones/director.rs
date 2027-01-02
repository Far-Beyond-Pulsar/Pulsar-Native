//! Who decides where the borders of a world are and which server has which
//! zone.
//!
//! Servers that wait for work say so to the director. It gives each zone one
//! of them, splits a zone whose server has too much to do, lets one that has
//! little to do give its ground to those beside it, and gives a zone whose
//! server is gone to the next. It keeps the [`Directory`] and tells it everyone; the servers and gateways
//! talk to each other without it. So while there is no director the world is
//! played on, with the borders and servers it has.
//!
//! **Two servers never have one zone**, whatever the director believes: a
//! zone's store has one writer. The director only has to come to the truth: who
//! says it has a zone has it.
//!
//! **A zone rests** when it has nothing, no other zone has anything on the way
//! to it, and none will send it anything because all know that it has no ground.
//! What is in its logs has to be in the store of the first zone, which never
//! rests.
//! Its server looks once more before it closes the store, for what arrived
//! last.
//!
//! Nothing here knows a network, a clock or a disk: [`Director`] is told what
//! happens and when, and says what to tell whom. What it says of a directory
//! is said when that is kept.

use std::collections::BTreeMap;

use serde::Serialize;

use super::directory::{Directory, Half, Line, State};
use super::says::{DirectorSays, Report, ServerId, ServerSays};
use super::world::Rules;
use super::Zone;

/// How long after it starts a director waits for the servers there are,
/// before it gives their zones to others, in milliseconds.
const GATHER: u64 = 7_000;
/// How long a zone is left as it is after its border changed.
const CALM: u64 = 15_000;
/// How long a server that wants to stop waits for one to take its zone.
const LEAVING: u64 = 10_000;
/// How long after a server could not take a zone the next one is asked.
const RETRY: u64 = 2_000;
/// How long a report counts.
const FRESH: u64 = 5_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Job {
    Waits,
    /// It was told to take the zone.
    Takes(Zone),
    Has(Zone),
    /// It was told to give the zone back, if it has nothing or anyway.
    GivesBack(Zone, bool),
}

impl Job {
    fn zone(self) -> Option<Zone> {
        match self {
            Self::Waits => None,
            Self::Takes(zone) | Self::Has(zone) | Self::GivesBack(zone, _) => Some(zone),
        }
    }
}

struct Server {
    address: String,
    job: Job,
    /// It wants to stop, since then.
    leaves: Option<u64>,
}

/// What is known of a zone that has a server.
struct Known {
    report: Report,
    at: u64,
    /// Since when it has too much to do.
    much: Option<u64>,
}

/// What a zone and its server do, for people.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct ZoneStatus {
    pub zone: u16,
    /// `None`: no server has it yet.
    pub server: Option<String>,
    /// It has no ground.
    pub bare: bool,
    pub load: f32,
    pub players: u32,
    pub objects: u32,
    /// It would rest, but what is in its logs is not in the store of the first
    /// zone yet.
    pub logs_wait: bool,
    /// The same as in its [`Report`].
    pub parcels: u32,
    pub parcel_bytes: u64,
    pub full: u32,
    pub unread: u32,
    pub lost: u64,
    pub refused: u64,
}

/// See the module doc.
pub(crate) struct Director {
    directory: Directory,
    rules: Rules,
    began: u64,
    servers: BTreeMap<ServerId, Server>,
    known: BTreeMap<Zone, Known>,
    /// When the borders of a zone changed last.
    changed: BTreeMap<Zone, u64>,
    /// Zones that a server could not take, and when.
    refused: BTreeMap<Zone, u64>,
    /// Zones to be split, and those that wait for half of their ground.
    planned: BTreeMap<Zone, Zone>,
    /// Who gets the ground of each, in that version of the directory.
    takers: (u64, Vec<(Zone, Vec<Zone>)>),
    /// Zones that have so little to do that others can do it, since then.
    little: BTreeMap<Zone, u64>,
    says: Vec<(ServerId, DirectorSays)>,
    /// The version everyone was told.
    told: u64,
    /// Zones it said have no server.
    missed: usize,
    pub splits: u64,
    pub merges: u64,
}

impl Director {
    pub fn new(directory: Directory, rules: Rules, now: u64) -> Self {
        Self {
            directory,
            rules,
            began: now,
            servers: BTreeMap::new(),
            known: BTreeMap::new(),
            changed: BTreeMap::new(),
            refused: BTreeMap::new(),
            planned: BTreeMap::new(),
            takers: (0, Vec::new()),
            little: BTreeMap::new(),
            says: Vec::new(),
            told: 0,
            missed: 0,
            splits: 0,
            merges: 0,
        }
    }

    pub fn servers(&self) -> impl Iterator<Item = ServerId> + '_ {
        self.servers.keys().copied()
    }

    pub fn directory(&self) -> &Directory {
        &self.directory
    }

    /// What there is to say, once the directory is kept. The text is for every
    /// server and gateway, before the rest.
    pub fn take_says(&mut self) -> (Option<String>, Vec<(ServerId, DirectorSays)>) {
        let version = self.directory.version();
        let new = std::mem::replace(&mut self.told, version) != version;
        let text = new.then(|| self.directory.write());
        (text, std::mem::take(&mut self.says))
    }

    pub fn hear(&mut self, id: ServerId, says: ServerSays, now: u64) {
        match says {
            ServerSays::Hello { address, zone, has } => {
                self.met(id, address, zone.map(Zone), has);
            }
            ServerSays::Has(zone) => self.has(id, Zone(zone)),
            ServerSays::Report(report) => self.report(id, report, now),
            ServerSays::Rests { why } => self.rests(id, &why, now),
            ServerSays::Stays => {
                if let Some(server) = self.servers.get_mut(&id) {
                    if let Job::GivesBack(zone, true) = server.job {
                        server.job = Job::Has(zone);
                        // What it said before does not hold.
                        self.known.remove(&zone);
                    }
                }
            }
            ServerSays::Leaves => {
                if let Some(server) = self.servers.get_mut(&id) {
                    server.leaves.get_or_insert(now);
                }
            }
            // Gateways have no zone; the office keeps what they say.
            ServerSays::Gateway(_) => {}
        }
    }

    fn met(&mut self, id: ServerId, address: String, zone: Option<Zone>, has: bool) {
        let text = self.directory.write();
        self.says.push((id, DirectorSays::Directory(text)));
        let server = Server {
            address,
            job: Job::Waits,
            leaves: None,
        };
        self.servers.insert(id, server);
        match zone {
            Some(zone) if has => self.has(id, zone),
            Some(zone) => {
                let other = self.server_of(zone).is_some();
                if let Some(server) = self.servers.get_mut(&id) {
                    server.job = Job::Takes(zone);
                }
                if other || self.directory.state(zone) == State::Rests {
                    self.give_back(id, zone, false);
                }
            }
            None => {}
        }
    }

    /// The server `id` has the store of `zone`, so no other has.
    fn has(&mut self, id: ServerId, zone: Zone) {
        let other = self.server_of(zone).filter(|other| *other != id);
        if let Some(other) = other {
            self.give_back(other, zone, false);
        }
        let Some(server) = self.servers.get_mut(&id) else {
            return;
        };
        // One that was told meanwhile to give it back will.
        if !matches!(server.job, Job::GivesBack(..)) {
            server.job = Job::Has(zone);
        }
        let address = server.address.clone();
        if self.directory.state(zone) == State::Rests {
            // It was let rest: this server did not hear it.
            self.give_back(id, zone, false);
        } else {
            self.directory.set_address(zone, &address);
        }
    }

    fn report(&mut self, id: ServerId, report: Report, now: u64) {
        let zone = Zone(report.zone);
        let job = self.servers.get(&id).map(|server| server.job);
        if job.and_then(Job::zone) != Some(zone) {
            return;
        }
        let before = self.known.get(&zone);
        if report.logs_wait && !before.is_some_and(|known| known.report.logs_wait) {
            tracing::info!(
                zone = zone.0,
                "The zone stays until the store of the first zone has what is in its logs"
            );
        }
        let much = before.and_then(|known| known.much);
        let much = (report.load > self.rules.split_above).then(|| much.unwrap_or(now));
        let known = Known {
            report,
            at: now,
            much,
        };
        self.known.insert(zone, known);
    }

    fn rests(&mut self, id: ServerId, why: &str, now: u64) {
        let Some(server) = self.servers.get_mut(&id) else {
            return;
        };
        let job = std::mem::replace(&mut server.job, Job::Waits);
        let Some(zone) = job.zone() else {
            return;
        };
        if !why.is_empty() {
            tracing::warn!(
                zone = zone.0,
                server = server.address,
                "It has no server: {why}"
            );
            self.refused.insert(zone, now);
        }
        if self.server_of(zone).is_some() {
            return;
        }
        self.known.remove(&zone);
        if job == Job::GivesBack(zone, true) {
            tracing::info!(zone = zone.0, "The zone rests");
            self.directory.let_rest(zone);
        }
    }

    /// The server `id` is not there any more.
    pub fn lost(&mut self, id: ServerId) {
        let Some(server) = self.servers.remove(&id) else {
            return;
        };
        let Some(zone) = server
            .job
            .zone()
            .filter(|zone| self.server_of(*zone).is_none())
        else {
            return;
        };
        tracing::warn!(zone = zone.0, server = server.address, "A server is gone");
        self.known.remove(&zone);
    }

    /// Which server has `zone`, or is on its way to it.
    fn server_of(&self, zone: Zone) -> Option<ServerId> {
        let mut servers = self.servers.iter();
        let of = servers.find(|(_, server)| match server.job {
            Job::Takes(it) | Job::Has(it) | Job::GivesBack(it, _) => it == zone,
            Job::Waits => false,
        });
        of.map(|(id, _)| *id)
    }

    fn tell(&mut self, id: ServerId, says: DirectorSays) {
        self.says.push((id, says));
    }

    fn give_back(&mut self, id: ServerId, zone: Zone, empty: bool) {
        if let Some(server) = self.servers.get_mut(&id) {
            server.job = Job::GivesBack(zone, empty);
            self.tell(id, DirectorSays::GiveBack { empty });
        }
    }

    /// Decide what is to be done now. Call it a few times a second.
    pub fn step(&mut self, now: u64) {
        self.let_leave(now);
        self.let_rest(now);
        self.share_out(now);
        self.plan_split(now);
        self.split(now);
        self.merge(now);
    }

    fn waiting(&self) -> impl Iterator<Item = ServerId> + '_ {
        let waits = |server: &Server| server.job == Job::Waits && server.leaves.is_none();
        let servers = self.servers.iter();
        servers
            .filter(move |(_, server)| waits(server))
            .map(|(id, _)| *id)
    }

    /// The zones that need a server and have none.
    fn without(&self) -> Vec<Zone> {
        let zones = self.directory.zones();
        let needs = zones.filter(|(_, state)| *state != State::Rests);
        needs
            .map(|(zone, _)| zone)
            .filter(|zone| self.server_of(*zone).is_none())
            .collect()
    }

    fn share_out(&mut self, now: u64) {
        self.refused.retain(|_, at| now < *at + RETRY);
        let mut without = self.without();
        without.retain(|zone| !self.refused.contains_key(zone));
        // At first the servers there are may not all have said so.
        if without.is_empty() || (now < self.began + GATHER && self.directory.version() > 1) {
            return;
        }
        let waiting: Vec<ServerId> = self.waiting().collect();
        if without.len() > waiting.len() && self.missed != without.len() {
            tracing::error!(
                zones = without.len(),
                servers = waiting.len(),
                "Zones without a server: start more"
            );
        }
        self.missed = without.len().saturating_sub(waiting.len());
        for (zone, id) in without.into_iter().zip(waiting) {
            if let Some(server) = self.servers.get_mut(&id) {
                server.job = Job::Takes(zone);
                tracing::info!(
                    zone = zone.0,
                    server = server.address,
                    "A server takes the zone"
                );
                self.tell(id, DirectorSays::Take(zone.0));
            }
        }
    }

    fn let_leave(&mut self, now: u64) {
        let leaving = self.servers.iter();
        let leaving = leaving.filter_map(|(id, server)| Some((*id, server.job, server.leaves?)));
        let leaving: Vec<_> = leaving.collect();
        let mut spares = self.waiting().count().saturating_sub(self.without().len());
        for (id, job, since) in leaving {
            match job {
                Job::Has(zone) | Job::Takes(zone) if spares > 0 => {
                    spares -= 1;
                    self.give_back(id, zone, false);
                }
                Job::Has(_) | Job::Takes(_) if now < since + LEAVING => {}
                Job::GivesBack(..) => {}
                _ => {
                    self.tell(id, DirectorSays::Stop);
                    self.lost(id);
                }
            }
        }
    }

    /// Whether what `zone` said last is worth something.
    fn fresh(&self, zone: Zone, now: u64) -> Option<&Report> {
        let known = self.known.get(&zone)?;
        (now < known.at + FRESH).then_some(&known.report)
    }

    fn let_rest(&mut self, now: u64) {
        let zones: Vec<(Zone, State)> = self.directory.zones().collect();
        let needs = |zone: &&(Zone, State)| zone.1 != State::Rests;
        for (zone, state) in &zones {
            let planned = self.planned.values().any(|other| other == zone);
            if *state != State::Bare
                || planned
                || !self.fresh(*zone, now).is_some_and(|it| it.empty)
            {
                continue;
            }
            // Whoever has not heard yet that it has no ground may send to it.
            let done = |other: &(Zone, State)| {
                other.0 == *zone
                    || self.fresh(other.0, now).is_some_and(|report| {
                        report.version >= self.directory.version()
                            && !report.waits_for.contains(&zone.0)
                    })
            };
            if !zones.iter().filter(needs).all(done) {
                continue;
            }
            let server = self.server_of(*zone);
            let has = |id: &ServerId| self.servers[id].job == Job::Has(*zone);
            if let Some(id) = server.filter(has) {
                self.give_back(id, *zone, true);
            }
        }
    }

    fn is_calm(&self, zone: Zone, now: u64) -> bool {
        let changed = self.changed.get(&zone);
        changed.is_none_or(|changed| now >= changed + CALM)
    }

    /// Whether `zone` has had too much to do for long, and can be split.
    fn is_crowded(&self, zone: Zone, now: u64) -> bool {
        let long = (self.rules.split_after_s * 1e3) as u64;
        let much = self.known.get(&zone).and_then(|known| known.much);
        self.directory.state(zone) == State::Has
            && self.is_calm(zone, now)
            && much.is_some_and(|since| now >= since + long)
            && self
                .fresh(zone, now)
                .is_some_and(|report| report.line.is_some())
    }

    /// Have a zone with a server ready for half of each crowded one, so that
    /// nobody waits for it when the border changes.
    fn plan_split(&mut self, now: u64) {
        let planned = std::mem::take(&mut self.planned);
        let still = |(zone, other): &(Zone, Zone)| {
            self.is_crowded(*zone, now) && self.directory.state(*other) == State::Bare
        };
        self.planned = planned.into_iter().filter(still).collect();
        let needed = self.directory.zones();
        let mut needed = needed.filter(|(_, state)| *state != State::Rests).count();
        let kept = self.without().len() + self.rules.spares;
        let mut spares = self.waiting().count().saturating_sub(kept);
        let crowded = self.known.keys().copied();
        let crowded = crowded.filter(|zone| !self.planned.contains_key(zone));
        let crowded = crowded.filter(|zone| self.is_crowded(*zone, now));
        #[expect(
            clippy::needless_collect,
            reason = "the loop adds to `planned`, which the filter reads"
        )]
        for zone in crowded.collect::<Vec<_>>() {
            if spares == 0 || needed >= self.rules.most_zones {
                break;
            }
            if let Some(other) = self.directory.wake() {
                self.planned.insert(zone, other);
                (spares, needed) = (spares - 1, needed + 1);
            }
        }
    }

    fn split(&mut self, now: u64) {
        for (zone, other) in self.planned.clone() {
            // It has its store open, and the others know where it is.
            let ready = self.fresh(other, now).is_some();
            let line = self.fresh(zone, now).and_then(|report| report.line);
            let Some((x, at, above)) = line.filter(|_| ready) else {
                continue;
            };
            let goes = if above { Half::Above } else { Half::Below };
            self.planned.remove(&zone);
            if self.directory.split(zone, Line { x, at, goes }, other) {
                tracing::info!(zone = zone.0, other = other.0, x, at, "A zone is split");
                self.splits += 1;
                for zone in [zone, other] {
                    self.changed.insert(zone, now);
                    self.known.remove(&zone);
                }
            }
        }
    }

    fn merge(&mut self, now: u64) {
        let long = (self.rules.merge_after_s * 1e3) as u64;
        if self.takers.0 != self.directory.version() {
            self.takers = (self.directory.version(), self.directory.takers());
        }
        let load = |zone: &Zone| {
            // Until then the half it got may still be on its way.
            let calm = self.is_calm(*zone, now);
            Some(self.fresh(*zone, now).filter(|_| calm)?.load)
        };
        let mut little = BTreeMap::new();
        let mut one: Option<(f32, Zone, Vec<Zone>)> = None;
        for (zone, takers) in &self.takers.1 {
            let most = takers.iter().map(load).try_fold(0.0, |most, load| {
                let load: f32 = load?;
                Some(load.max(most))
            });
            let (Some(own), Some(most)) = (load(zone), most) else {
                continue;
            };
            if own + most > self.rules.merge_below {
                continue;
            }
            let since = self.little.get(zone).copied().unwrap_or(now);
            little.insert(*zone, since);
            // The one with the least to do has the least to send.
            if now >= since + long && one.as_ref().is_none_or(|(least, ..)| own < *least) {
                one = Some((own, *zone, takers.clone()));
            }
        }
        self.little = little;
        let Some((_, zone, takers)) = one else {
            return;
        };
        if self.directory.give_away(zone) {
            tracing::info!(zone = zone.0, to = ?takers, "A zone gives its ground away");
            self.merges += 1;
            for zone in takers.into_iter().chain([zone]) {
                self.changed.insert(zone, now);
            }
        }
    }

    /// The servers that wait for work, and what the zones do.
    pub fn status(&self) -> (usize, Vec<ZoneStatus>) {
        let zones = self
            .directory
            .zones()
            .filter(|(_, state)| *state != State::Rests);
        let zones = zones.map(|(zone, state)| {
            let report = self.known.get(&zone).map(|known| &known.report);
            let has = |id: &ServerId| self.servers[id].job != Job::Takes(zone);
            let server = self
                .server_of(zone)
                .filter(has)
                .map(|id| self.servers[&id].address.clone());
            ZoneStatus {
                zone: zone.0,
                server,
                bare: state == State::Bare,
                load: report.map_or(0.0, |report| report.load),
                players: report.map_or(0, |report| report.players),
                objects: report.map_or(0, |report| report.objects),
                logs_wait: report.is_some_and(|report| report.logs_wait),
                parcels: report.map_or(0, |report| report.parcels),
                parcel_bytes: report.map_or(0, |report| report.parcel_bytes),
                full: report.map_or(0, |report| report.full),
                unread: report.map_or(0, |report| report.unread),
                lost: report.map_or(0, |report| report.lost),
                refused: report.map_or(0, |report| report.refused),
            }
        });
        (self.waiting().count(), zones.collect())
    }
}

#[cfg(test)]
#[path = "director_tests.rs"]
mod tests;
