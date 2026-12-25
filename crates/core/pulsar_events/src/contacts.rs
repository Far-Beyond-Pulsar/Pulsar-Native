//! Contacts between objects, published as the built-in [`BeginOverlap`],
//! [`EndOverlap`] and [`Hit`] events.
//!
//! The contract between whatever simulates contact and whoever listens. A
//! producer (named by its registration origin) tells the hub which shapes of
//! which objects started and stopped touching
//! ([`EventHub::report_contacts`]); the hub publishes each event once per
//! pair of objects, however many shapes and producers report it, on both
//! objects' channels, and only where someone listens. Nothing here runs
//! unless a contact changes.

use std::collections::HashMap;

use gamma::Event;

use crate::builtin::{BeginOverlap, EndOverlap, Hit};
use crate::channel::entity_channel;
use crate::hub::EventHub;

/// The script names of the events only a contact producer raises.
pub const EVENT_NAMES: [&str; 3] = ["Hit", "BeginOverlap", "EndOverlap"];

/// How two solid objects met, as seen by the first one.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Impact {
    /// Magnitude of the contact impulse.
    pub impulse: f64,
    /// Where they touched, in the world (z is 0 in a 2D simulation).
    pub point: [f64; 3],
    /// Unit normal of the surface hit, pointing from the other object into
    /// the first.
    pub normal: [f64; 3],
    /// Metres per second at which they came together, along the normal.
    pub speed: f64,
    /// The surfaces that the physics materials of the first and the second
    /// name; empty where the simulation has no such names.
    pub surfaces: [&'static str; 2],
}

/// One pair of shapes starting or stopping to touch. `a` and `b` are the
/// entity handle bits of the two objects the shapes belong to; a producer
/// reports every `...Began` / `Hit` it later reports the end of.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ContactChange {
    /// A shape of one entered a shape of the other, at least one a trigger.
    OverlapBegan { a: u64, b: u64 },
    /// They came apart. `removed`: because a shape was taken away, so a
    /// replacement reported in the same batch keeps the overlap going.
    OverlapEnded { a: u64, b: u64, removed: bool },
    /// Two solid shapes started touching.
    Hit { a: u64, b: u64, impact: Impact },
    /// Two solid shapes stopped touching.
    TouchEnded { a: u64, b: u64 },
}

/// Lower handle first, so both reports of a pair meet.
type Pair = (u64, u64);
/// The pair and whether it overlaps (else it is solid contact), with how many
/// shape pairs each producer has in it.
pub(crate) type Contacts = HashMap<(Pair, bool), Vec<(&'static str, u32)>>;

fn pair(a: u64, b: u64) -> Pair {
    (a.min(b), a.max(b))
}

/// Count one more; true when the pair was not touching before.
fn add(contacts: &mut Contacts, key: (Pair, bool), producer: &'static str) -> bool {
    let counts = contacts.entry(key).or_default();
    let first = counts.is_empty();
    match counts.iter_mut().find(|(name, _)| *name == producer) {
        Some((_, count)) => *count += 1,
        None => counts.push((producer, 1)),
    }
    first
}

/// Count one less; true when nothing of the pair touches any more.
fn take(contacts: &mut Contacts, key: (Pair, bool), producer: &'static str) -> bool {
    let Some(counts) = contacts.get_mut(&key) else {
        return false;
    };
    let Some(index) = counts.iter().position(|(name, _)| *name == producer) else {
        return false;
    };
    counts[index].1 -= 1;
    if counts[index].1 == 0 {
        counts.swap_remove(index);
    }
    let last = counts.is_empty();
    if last {
        contacts.remove(&key);
    }
    last
}

enum Publish {
    Begin(u64, u64),
    End(u64, u64),
    Hit(u64, u64, Impact),
}

impl EventHub {
    /// Take what `producer` saw change, in the order it happened, and publish
    /// the events it amounts to.
    pub fn report_contacts(&self, producer: &'static str, changes: &[ContactChange]) {
        if changes.is_empty() {
            return;
        }
        let mut publish = Vec::new();
        {
            let mut contacts = self.contacts();
            // Overlaps a removed shape ended, held until the batch is read: a
            // shape rebuilt in place reports its replacement right after.
            let mut removed_pairs: Vec<Pair> = Vec::new();
            for change in changes {
                match *change {
                    ContactChange::OverlapBegan { a, b } => {
                        if add(&mut contacts, (pair(a, b), true), producer) {
                            match removed_pairs.iter().position(|&p| p == pair(a, b)) {
                                Some(index) => {
                                    removed_pairs.swap_remove(index);
                                }
                                None => publish.push(Publish::Begin(a, b)),
                            }
                        }
                    }
                    ContactChange::OverlapEnded { a, b, removed } => {
                        if take(&mut contacts, (pair(a, b), true), producer) {
                            if removed {
                                removed_pairs.push(pair(a, b));
                            } else {
                                publish.push(Publish::End(a, b));
                            }
                        }
                    }
                    ContactChange::Hit { a, b, impact } => {
                        if add(&mut contacts, (pair(a, b), false), producer) {
                            publish.push(Publish::Hit(a, b, impact));
                        }
                    }
                    ContactChange::TouchEnded { a, b } => {
                        take(&mut contacts, (pair(a, b), false), producer);
                    }
                }
            }
            publish.extend(removed_pairs.into_iter().map(|(a, b)| Publish::End(a, b)));
        }
        self.publish_contacts(publish);
    }

    /// Forget everything `producer` has touching, ending the overlaps nobody
    /// else reports. A producer whose simulation goes away calls it.
    pub fn end_contacts(&self, producer: &'static str) {
        let mut ended = Vec::new();
        self.contacts().retain(|&((a, b), overlap), counts| {
            counts.retain(|(name, _)| *name != producer);
            if counts.is_empty() && overlap {
                ended.push((a, b));
            }
            !counts.is_empty()
        });
        ended.sort_unstable();
        self.publish_contacts(ended.into_iter().map(|(a, b)| Publish::End(a, b)).collect());
    }

    fn publish_contacts(&self, publish: Vec<Publish>) {
        for event in publish {
            match event {
                Publish::Begin(a, b) => {
                    for (entity, other) in [(a, b), (b, a)] {
                        self.publish_heard(entity, BeginOverlap { entity, other });
                    }
                }
                Publish::End(a, b) => {
                    for (entity, other) in [(a, b), (b, a)] {
                        self.publish_heard(entity, EndOverlap { entity, other });
                    }
                }
                Publish::Hit(a, b, impact) => {
                    let [point_x, point_y, point_z] = impact.point;
                    let into_b = impact.normal.map(|v| -v);
                    let [of_a, of_b] = impact.surfaces;
                    for (entity, other, [normal_x, normal_y, normal_z], surfaces) in [
                        (a, b, impact.normal, [of_a, of_b]),
                        (b, a, into_b, [of_b, of_a]),
                    ] {
                        let [surface, other_surface] = surfaces.map(str::to_owned);
                        self.publish_heard(
                            entity,
                            Hit {
                                entity,
                                other,
                                impulse: impact.impulse,
                                point_x,
                                point_y,
                                point_z,
                                normal_x,
                                normal_y,
                                normal_z,
                                speed: impact.speed,
                                surface,
                                other_surface,
                            },
                        );
                    }
                }
            }
        }
    }

    /// Publish on `entity`'s channel if anyone (or the debug tap) hears it.
    fn publish_heard<T: Event + Send>(&self, entity: u64, event: T) {
        let channel = entity_channel(entity);
        if self.tap_enabled() || self.subscriber_count(T::stable_type_id(), channel) > 0 {
            self.publish(channel, event);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use gamma::{DynValue, SubscribeOptions};

    use super::*;
    use crate::FlushPoint;

    type Heard = Arc<Mutex<Vec<(&'static str, u64, u64)>>>;

    /// Records what objects `entities` hear.
    fn listen(hub: &EventHub, entities: &[u64]) -> (Heard, Vec<gamma::SyncSubscription>) {
        let heard: Heard = Arc::default();
        let mut handles = Vec::new();
        for name in EVENT_NAMES {
            let id = hub.descriptor_by_name(name).unwrap().id;
            for &entity in entities {
                let log = heard.clone();
                handles.push(hub.bus().subscribe_dyn(
                    id,
                    SubscribeOptions::channel(entity_channel(entity)),
                    move |event| {
                        if let DynValue::U64(other) = event.fields[1] {
                            log.lock().unwrap().push((name, entity, other));
                        }
                    },
                ));
            }
        }
        (heard, handles)
    }

    fn drain(hub: &EventHub, heard: &Heard) -> Vec<(&'static str, u64, u64)> {
        hub.flush(FlushPoint::AfterSystems);
        std::mem::take(&mut heard.lock().unwrap())
    }

    #[test]
    fn a_pair_is_told_once_however_many_shapes_and_producers_report_it() {
        let hub = EventHub::new();
        let (heard, _subscriptions) = listen(&hub, &[1, 2]);
        let began = ContactChange::OverlapBegan { a: 1, b: 2 };
        let ended = ContactChange::OverlapEnded {
            a: 2,
            b: 1,
            removed: false,
        };
        hub.report_contacts("flat", &[began, began]);
        hub.report_contacts("solid", &[began]);
        assert_eq!(
            drain(&hub, &heard),
            [("BeginOverlap", 1, 2), ("BeginOverlap", 2, 1)]
        );
        hub.report_contacts("flat", &[ended, ended]);
        assert!(drain(&hub, &heard).is_empty());
        hub.report_contacts("solid", &[ended]);
        assert_eq!(
            drain(&hub, &heard),
            [("EndOverlap", 2, 1), ("EndOverlap", 1, 2)]
        );
    }

    #[test]
    fn a_shape_rebuilt_in_place_keeps_the_overlap_and_a_removed_one_ends_it() {
        let hub = EventHub::new();
        let (heard, _subscriptions) = listen(&hub, &[1]);
        let began = ContactChange::OverlapBegan { a: 1, b: 2 };
        let removed = ContactChange::OverlapEnded {
            a: 1,
            b: 2,
            removed: true,
        };
        hub.report_contacts("solid", &[began]);
        assert_eq!(drain(&hub, &heard), [("BeginOverlap", 1, 2)]);
        hub.report_contacts("solid", &[removed, began]);
        assert!(drain(&hub, &heard).is_empty());
        hub.report_contacts("solid", &[removed]);
        assert_eq!(drain(&hub, &heard), [("EndOverlap", 1, 2)]);
    }

    #[test]
    fn a_producer_that_goes_away_ends_its_overlaps() {
        let hub = EventHub::new();
        let (heard, _subscriptions) = listen(&hub, &[1]);
        hub.report_contacts("solid", &[ContactChange::OverlapBegan { a: 1, b: 2 }]);
        drain(&hub, &heard);
        hub.end_contacts("solid");
        assert_eq!(drain(&hub, &heard), [("EndOverlap", 1, 2)]);
    }

    #[test]
    fn nothing_is_queued_for_objects_nobody_listens_to() {
        let hub = EventHub::new();
        hub.report_contacts("solid", &[ContactChange::OverlapBegan { a: 1, b: 2 }]);
        assert_eq!(hub.queued_len(), 0);
    }
}
