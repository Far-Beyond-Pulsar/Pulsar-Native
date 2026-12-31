//! What objects are relative to in a world in zones: planets, ships and what
//! else others are under or on.
//!
//! Every zone says of those it has where they are, by numbers of its own, and
//! many have the same planet. Players get one of each: known by its id, it has
//! one number here, and one zone says where it is. That is the zone that has the
//! object, or the first there is.
//!
//! The zones say so at the same time, but not of the same time: each is
//! somewhere between two of its ticks, in which a planet goes 500 m. So where
//! something is in the world is worked out here, by the place of its ground that
//! counts for all.

use pulsar_scene_model::frames::FrameKey;
use pulsar_scenedb::cells::Anchor;

use super::*;
use crate::net::frames::{in_world, Changed, Moves, NAME, POSE, TIME};
use crate::net::on::On;
use crate::net::orders::{Said, Spot};

/// How many ticks another zone says the time in before it counts, when the one
/// that said it does not.
const SILENT: u32 = 20;

/// As a zone knows it.
#[derive(Default)]
struct There {
    number: u32,
    pose: Option<Vec<u8>>,
    /// By the keys that players here know.
    anchors: BTreeMap<FrameKey, Anchor>,
}

struct Ground {
    id: String,
    by: BTreeMap<Zone, There>,
    /// Its pose as players know it.
    said: Option<Vec<u8>>,
    /// No zone has it since then.
    lost: Option<u64>,
}

impl Ground {
    /// The zone that says where it is. `has`: the one that has the object.
    fn told_by(&self, has: Option<Zone>, speaks: impl Fn(Zone) -> bool) -> Option<Zone> {
        let has = has.filter(|zone| self.by.contains_key(zone) && speaks(*zone));
        let speaking = || self.by.keys().copied().find(|zone| speaks(*zone));
        has.or_else(speaking)
            .or_else(|| self.by.keys().next().copied())
    }
}

#[derive(Default)]
pub(super) struct Grounds {
    /// By their numbers here.
    all: BTreeMap<u32, Ground>,
    ids: HashMap<String, u32>,
    /// The number here of what a zone calls so.
    numbers: HashMap<(Zone, u32), u32>,
    /// Where they are, as players were told, and since when no zone says it.
    told: HashMap<FrameKey, (Anchor, Option<u64>)>,
    /// The number the time goes by here.
    clock: Option<u32>,
    /// What time it was for each zone that said it for this tick.
    times: BTreeMap<Zone, Vec<u8>>,
    /// Whose time it is here, and for how many ticks it did not say it.
    time_of: Option<(Zone, u32)>,
}

impl Grounds {
    /// Take what `zone` said, if it is of these: the name and the pose of one, or
    /// the time. `next` is the last number that was given here.
    pub fn hear(&mut self, zone: Zone, said: &Said, next: &mut u32, news: &mut News) -> bool {
        match said.field {
            NAME => {
                let Ok(id) = std::str::from_utf8(&said.bytes) else {
                    return true;
                };
                let here = self.ids.get(id).copied().unwrap_or_else(|| {
                    *next += 1;
                    self.ids.insert(id.to_owned(), *next);
                    news.values.push(Said {
                        net: *next,
                        ..said.clone()
                    });
                    *next
                });
                let ground = self.all.entry(here).or_insert_with(|| Ground {
                    id: id.to_owned(),
                    by: BTreeMap::new(),
                    said: None,
                    lost: None,
                });
                let there = ground.by.entry(zone).or_default();
                if there.number != said.net {
                    // Another object with the id: it is made anew.
                    self.numbers.remove(&(zone, there.number));
                    *there = There {
                        number: said.net,
                        ..There::default()
                    };
                }
                self.numbers.insert((zone, said.net), here);
            }
            POSE => {
                if let Some(there) = self.there(zone, said.net) {
                    there.pose = Some(said.bytes.clone());
                }
            }
            TIME => {
                self.times.insert(zone, said.bytes.clone());
            }
            _ => return false,
        }
        true
    }

    /// Take where they are for `zone`, and which it has no more.
    pub fn take(&mut self, zone: Zone, moves: Moves) {
        let Moves { moved, ended } = moves;
        for (there, anchor) in moved {
            let key = self.key(zone, there);
            let number = On::of(FrameKey(there)).and_then(On::number);
            let ground = number.and_then(|number| self.there(zone, number));
            let Some((key, ground)) = key.zip(ground) else {
                continue;
            };
            match anchor {
                Some([origin, x, y, z]) => {
                    let axes = [x, y, z];
                    ground.anchors.insert(key, Anchor { origin, axes });
                }
                None => {
                    ground.anchors.remove(&key);
                }
            }
        }
        for number in ended {
            let here = self.numbers.remove(&(zone, number));
            if let Some(ground) = here.and_then(|here| self.all.get_mut(&here)) {
                ground.by.remove(&zone);
            }
        }
    }

    fn there(&mut self, zone: Zone, number: u32) -> Option<&mut There> {
        let here = self.numbers.get(&(zone, number))?;
        self.all.get_mut(here)?.by.get_mut(&zone)
    }

    /// `zone` begins again: what it said is over.
    pub fn begin(&mut self, zone: Zone) {
        self.numbers.retain(|(of, _), _| *of != zone);
        for ground in self.all.values_mut() {
            ground.by.remove(&zone);
        }
        self.times.remove(&zone);
    }

    /// What players here call that which `zone` calls `there`; `None`: it did
    /// not say what that is.
    pub fn key(&self, zone: Zone, there: u64) -> Option<FrameKey> {
        let here = |number: u32| self.numbers.get(&(zone, number)).copied();
        let on = match On::of(FrameKey(there))? {
            On::Level => On::Level,
            On::Under(number) => On::Under(here(number)?),
            On::Aboard(number) => On::Aboard(here(number)?),
            On::Ground(number) => On::Ground(here(number)?),
        };
        Some(on.key())
    }

    /// Where `spot`, by a key of here, is in the world.
    pub fn in_world(&self, spot: Spot) -> Option<[f64; 3]> {
        let key = FrameKey(spot.on);
        if key == LEVEL_FRAME {
            return Some(spot.at);
        }
        let (anchor, _) = self.told.get(&key)?;
        Some(in_world(anchor, spot.at))
    }

    /// A tick begins here. `has` says which zone has an object, by its id.
    /// Returns what is new of where they are.
    pub fn publish(
        &mut self,
        now: u64,
        has: impl Fn(&str) -> Option<Zone>,
        speaks: impl Fn(Zone) -> bool,
        next: &mut u32,
        news: &mut News,
    ) -> Changed {
        let is_over = |since: Option<u64>| since.is_some_and(|since| now > since + GRACE_US);
        let mut ended = Vec::new();
        let mut places = BTreeMap::new();
        for (number, ground) in &mut self.all {
            let Some(by) = ground.told_by(has(&ground.id), &speaks) else {
                ground.lost.get_or_insert(now);
                if is_over(ground.lost) {
                    ended.push(*number);
                }
                continue;
            };
            ground.lost = None;
            let first = ground.by.get(&by).into_iter();
            for there in first.chain(ground.by.values()) {
                for (key, anchor) in &there.anchors {
                    places.entry(*key).or_insert(*anchor);
                }
            }
            let pose = ground.by.get(&by).and_then(|there| there.pose.as_ref());
            if let Some(pose) = pose.filter(|pose| ground.said.as_ref() != Some(*pose)) {
                news.values.push(said(*number, POSE, pose.clone()));
                ground.said = Some(pose.clone());
            }
        }
        for number in &ended {
            if let Some(ground) = self.all.remove(number) {
                self.ids.remove(&ground.id);
            }
        }
        self.tell_time(&speaks, next, news);

        let mut moved = Vec::new();
        for (key, place) in &places {
            if self.told.get(key).map(|(told, _)| told) != Some(place) {
                moved.push((*key, Some(*place)));
            }
            self.told.insert(*key, (*place, None));
        }
        // What is on one may be on its way to another zone.
        self.told.retain(|key, (_, silent)| {
            if places.contains_key(key) {
                return true;
            }
            let of = On::of(*key).and_then(On::number);
            silent.get_or_insert(now);
            let stays = !is_over(*silent) && of.is_some_and(|of| !ended.contains(&of));
            if !stays {
                moved.push((*key, None));
            }
            stays
        });
        Changed { moved, ended }
    }

    /// Say the time of one zone: they differ by parts of a tick.
    fn tell_time(&mut self, speaks: impl Fn(Zone) -> bool, next: &mut u32, news: &mut News) {
        let mut times = std::mem::take(&mut self.times);
        let Some(first) = times.keys().next().copied() else {
            return;
        };
        let (zone, silent) = self.time_of.get_or_insert((first, 0));
        if times.contains_key(zone) {
            *silent = 0;
        } else {
            *silent += 1;
            if *silent < SILENT && speaks(*zone) {
                return;
            }
            (*zone, *silent) = (first, 0);
        }
        let Some(time) = times.remove(zone) else {
            return;
        };
        let clock = *self.clock.get_or_insert_with(|| {
            *next += 1;
            *next
        });
        news.values.push(said(clock, TIME, time));
    }
}

fn said(net: u32, field: u16, bytes: Vec<u8>) -> Said {
    Said {
        net,
        field,
        to: To::Everyone,
        bytes,
    }
}
