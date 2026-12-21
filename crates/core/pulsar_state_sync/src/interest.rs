//! Interest management: which entities a peer is told about, and how much
//! each is worth when the budget is scarce.
//!
//! The vocabulary follows SceneDB's `RelevanceSet` (a viewer, a spatial
//! filter, always-relevant and owner conditions) without depending on it:
//! this crate knows no scene. A host keeps one [`InterestMap`] (where each
//! entity is, how much it matters, who owns it) and one [`PeerInterest`] per
//! peer; [`PeerInterest::update`] is O(entities) and is meant to run at a
//! modest rate (10 Hz), not every frame.
//!
//! Relevance has hysteresis (enter inside `enter_radius`, leave outside
//! `exit_radius`) so an entity on the border does not flap. Every change is
//! reported as a [`Change`]: the host tells the peer about an exit on its
//! reliable path (the peer drops the entity), and the entity is sent in full
//! on re-entry.

use std::collections::{HashMap, HashSet};

use crate::wire::StateKey;

pub type Pos = [f32; 3];

fn dist2(a: Pos, b: Pos) -> f32 {
    let (x, y, z) = (a[0] - b[0], a[1] - b[1], a[2] - b[2]);
    x * x + y * y + z * z
}

/// Who a peer is, to the owner condition.
pub type PeerId = u32;

#[derive(Clone, Copy, Debug)]
struct Ent {
    pos: Pos,
    priority: f32,
    owner: Option<PeerId>,
}

/// Where every replicated entity is and how much it matters (shared by all peers).
pub struct InterestMap<K: StateKey> {
    ents: HashMap<K, Ent>,
}

impl<K: StateKey> Default for InterestMap<K> {
    fn default() -> Self {
        InterestMap {
            ents: HashMap::new(),
        }
    }
}

impl<K: StateKey> InterestMap<K> {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn len(&self) -> usize {
        self.ents.len()
    }
    pub fn is_empty(&self) -> bool {
        self.ents.is_empty()
    }
    pub fn set_pos(&mut self, key: &K, pos: Pos) {
        match self.ents.get_mut(key) {
            Some(e) => e.pos = pos,
            None => {
                self.ents.insert(
                    key.clone(),
                    Ent {
                        pos,
                        priority: 1.0,
                        owner: None,
                    },
                );
            }
        }
    }
    /// Base priority (default 1): a boss, a projectile and a rock differ here.
    pub fn set_priority(&mut self, key: &K, priority: f32) {
        if let Some(e) = self.ents.get_mut(key) {
            e.priority = priority;
        }
    }
    pub fn set_owner(&mut self, key: &K, owner: Option<PeerId>) {
        if let Some(e) = self.ents.get_mut(key) {
            e.owner = owner;
        }
    }
    pub fn remove(&mut self, key: &K) {
        self.ents.remove(key);
    }
}

/// Explicit per-peer conditions that override distance.
#[derive(Clone, Debug)]
pub struct RelevanceSet<K: StateKey> {
    /// Relevant wherever they are (a team mate, the match state).
    pub always: HashSet<K>,
    /// Never sent (hidden from this peer).
    pub never: HashSet<K>,
}

impl<K: StateKey> Default for RelevanceSet<K> {
    fn default() -> Self {
        RelevanceSet {
            always: HashSet::new(),
            never: HashSet::new(),
        }
    }
}

/// The peer's point of view and the rules of its spatial filter.
#[derive(Clone, Copy, Debug)]
pub struct Viewer {
    pub pos: Pos,
    /// An entity within this distance becomes relevant.
    pub enter_radius: f32,
    /// A relevant entity beyond this distance stops being (>= `enter_radius`).
    pub exit_radius: f32,
    /// At most this many spatially relevant entities (the nearest win).
    pub max_entities: usize,
    /// Distance at which priority has halved: weight = priority / (1 + (d / falloff)^2).
    pub falloff: f32,
    /// Priority multiplier for entities this peer owns (its own avatar first).
    pub owner_boost: f32,
}

impl Default for Viewer {
    fn default() -> Self {
        Viewer {
            pos: [0.0; 3],
            enter_radius: 100.0,
            exit_radius: 115.0,
            max_entities: 4096,
            falloff: 30.0,
            owner_boost: 8.0,
        }
    }
}

/// An entity entering or leaving a peer's interest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change<K> {
    pub key: K,
    pub entered: bool,
}

/// Most undelivered changes kept (the oldest are dropped and counted).
pub const MAX_CHANGES: usize = 65_536;

/// One peer's interest state.
pub struct PeerInterest<K: StateKey> {
    pub peer: PeerId,
    pub viewer: Viewer,
    pub set: RelevanceSet<K>,
    state: HashMap<K, f32>,
    changes: Vec<Change<K>>,
    dropped_changes: u64,
}

impl<K: StateKey> PeerInterest<K> {
    pub fn new(peer: PeerId, viewer: Viewer) -> Self {
        PeerInterest {
            peer,
            viewer,
            set: RelevanceSet::default(),
            state: HashMap::new(),
            changes: Vec::new(),
            dropped_changes: 0,
        }
    }

    pub fn relevant(&self, key: &K) -> bool {
        self.state.contains_key(key)
    }

    pub fn relevant_count(&self) -> usize {
        self.state.len()
    }

    /// Priority per frame of a relevant entity (0 when not relevant).
    pub fn weight(&self, key: &K) -> f32 {
        self.state.get(key).copied().unwrap_or(0.0)
    }

    pub fn dropped_changes(&self) -> u64 {
        self.dropped_changes
    }

    /// Changes since the last call (enter and exit), oldest first.
    pub fn drain_changes(&mut self) -> Vec<Change<K>> {
        std::mem::take(&mut self.changes)
    }

    fn note(&mut self, key: &K, entered: bool) {
        if self.changes.len() >= MAX_CHANGES {
            self.changes.remove(0);
            self.dropped_changes += 1;
        }
        self.changes.push(Change {
            key: key.clone(),
            entered,
        });
    }

    /// Whether an entity at `pos` is a candidate for this peer, judged against
    /// the *previous* state (read only, so many threads may call it for
    /// different entities at once). `Some((distance^2, weight, always))` if it
    /// is relevant by the rules except the `max_entities` cap.
    pub fn decide(
        &self,
        key: &K,
        pos: Pos,
        priority: f32,
        owner: Option<PeerId>,
    ) -> Option<Candidate> {
        let v = &self.viewer;
        if self.set.never.contains(key) {
            return None;
        }
        let owned = owner == Some(self.peer);
        let always = owned || self.set.always.contains(key);
        let d2 = dist2(pos, v.pos);
        let r = if self.state.contains_key(key) {
            v.exit_radius.max(v.enter_radius)
        } else {
            v.enter_radius
        };
        if !always && d2 > r * r {
            return None;
        }
        let boost = if owned { v.owner_boost } else { 1.0 };
        let w = (priority * boost / (1.0 + d2 / (v.falloff * v.falloff).max(1e-6))).max(1e-3);
        Some(Candidate {
            d2,
            weight: w,
            always,
        })
    }

    /// Replace the relevant set with `cands` (applying the nearest-first cap)
    /// and return the entered/left changes (also queued).
    pub fn commit(&mut self, mut cands: Vec<(K, Candidate)>) -> Vec<Change<K>> {
        let cap = self.viewer.max_entities;
        let near = cands.iter().filter(|(_, c)| !c.always).count();
        if near > cap {
            // Keep every always-relevant entity and the nearest `cap` others.
            let mut order: Vec<usize> = (0..cands.len()).filter(|&i| !cands[i].1.always).collect();
            order.select_nth_unstable_by(cap, |&a, &b| cands[a].1.d2.total_cmp(&cands[b].1.d2));
            let drop: HashSet<usize> = order[cap..].iter().copied().collect();
            let mut i = 0;
            cands.retain(|_| {
                let keep = !drop.contains(&i);
                i += 1;
                keep
            });
        }
        let mut next: HashMap<K, f32> = HashMap::with_capacity(cands.len());
        for (k, c) in cands {
            next.insert(k, c.weight);
        }
        let mut out = Vec::new();
        for k in next.keys() {
            if !self.state.contains_key(k) {
                out.push(Change {
                    key: k.clone(),
                    entered: true,
                });
            }
        }
        for k in self.state.keys() {
            if !next.contains_key(k) {
                out.push(Change {
                    key: k.clone(),
                    entered: false,
                });
            }
        }
        self.state = next;
        for c in &out {
            self.note(&c.key, c.entered);
        }
        out
    }

    /// Re-evaluate every entity of `map` (one thread). Returns the changes.
    pub fn update(&mut self, map: &InterestMap<K>) -> Vec<Change<K>> {
        let cands: Vec<(K, Candidate)> = map
            .ents
            .iter()
            .filter_map(|(k, e)| {
                self.decide(k, e.pos, e.priority, e.owner)
                    .map(|c| (k.clone(), c))
            })
            .collect();
        self.commit(cands)
    }
}

/// A relevant entity's numbers (see [`PeerInterest::decide`]).
#[derive(Clone, Copy, Debug)]
pub struct Candidate {
    pub d2: f32,
    pub weight: f32,
    pub always: bool,
}
