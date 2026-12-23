//! Which instances of a class are live, without scanning the class each frame.

use pulsar_component_lifecycle::ActorTable;
use pulsar_hot_code::current;
use pulsar_scene_model::journal_follower::{Behind, JournalFollower};
use pulsar_scene_model::ComponentOwner;
use pulsar_scenedb::{Entity, World};
use std::collections::BTreeMap;

/// The live instances of one class in one session: those that began and have
/// not ended, each with its owner object, in entity order.
///
/// It follows the journals of the class's component (whose value can switch
/// an instance off) and of [`ComponentOwner`] (which holds the enabled flag),
/// so a frame looks at the instances that were written, not at all of them.
#[derive(Default)]
pub(super) struct LiveInstances {
    follower: JournalFollower,
    rows: Rows,
    /// Ended by something other than [`Self::catch_up`], whose journal entry
    /// may be read already: they begin again if they are still there.
    recheck: Vec<Entity>,
}

/// `(entity bits, owner)` sorted by entity. A row [`LiveInstances::end`] took
/// out has no owner until the next [`LiveInstances::catch_up`] drops it, so
/// ending every instance one by one moves nothing.
#[derive(Default)]
struct Rows {
    sorted: Vec<(u64, Option<Entity>)>,
}

/// What [`LiveInstances::catch_up`] found, by entity bits, with the owner.
#[derive(Default)]
pub(super) struct Changed {
    /// What became live.
    pub(super) began: BTreeMap<u64, Entity>,
    /// What stopped being live.
    pub(super) ended: BTreeMap<u64, Entity>,
}

impl Rows {
    /// Where `bits` is. `guess` is tried first: writes come mostly in the
    /// order the instances ticked, so the row after the last one found is
    /// usually the next.
    fn find(&self, bits: u64, guess: usize) -> Option<usize> {
        match self.sorted.get(guess) {
            Some((at_guess, _)) if *at_guess == bits => Some(guess),
            _ => self.sorted.binary_search_by_key(&bits, |row| row.0).ok(),
        }
    }

    fn apply(&mut self, changed: &Changed) {
        for bits in changed.ended.keys() {
            if let Some(at) = self.find(*bits, 0) {
                self.sorted[at].1 = None;
            }
        }
        self.sorted.retain(|(_, owner)| owner.is_some());
        let begin = changed.began.iter();
        self.sorted
            .extend(begin.map(|(bits, owner)| (*bits, Some(*owner))));
        // Two sorted runs: the stable sort merges them in one pass.
        self.sorted.sort_by_key(|row| row.0);
    }
}

impl LiveInstances {
    /// Bring the set up to date with the world.
    pub(super) fn catch_up(&mut self, world: &World, table: &ActorTable) -> Changed {
        let Self {
            follower,
            rows,
            recheck,
        } = self;
        let mut changed = Changed::default();
        let (instances, is_instance) = (current(table.instances), current(table.is_instance));
        let mut next = 0;
        let mut check = |rows: &mut Rows, instance: Entity| {
            let bits = instance.bits();
            let now = is_instance(world, instance)
                .then(|| Self::owner_if_enabled(world, instance))
                .flatten();
            let at = rows.find(bits, next);
            next = at.map_or(next, |at| at + 1);
            let was = at.and_then(|at| rows.sorted[at].1);
            match (was, now) {
                (None, Some(owner)) => {
                    changed.began.insert(bits, owner);
                }
                (Some(owner), None) => {
                    changed.ended.insert(bits, owner);
                }
                (Some(_), Some(_)) => {
                    if let Some(at) = at {
                        rows.sorted[at].1 = now;
                    }
                }
                (None, None) => {}
            }
        };
        follower.catch_up(
            world,
            |world| {
                vec![
                    world.open_change_cursor_id((table.component_type)()),
                    world.open_change_cursor::<ComponentOwner>(),
                ]
            },
            |behind| match behind {
                Behind::Entities(entities) => entities.for_each(|instance| check(rows, instance)),
                Behind::Everything => {
                    let live = rows.sorted.iter().map(|row| Entity::from_bits(row.0));
                    let mut all: Vec<Entity> = live.collect();
                    instances(world, &mut all);
                    all.into_iter().for_each(|instance| check(rows, instance));
                }
            },
        );
        for instance in recheck.iter() {
            check(rows, *instance);
        }
        if !(changed.began.is_empty() && changed.ended.is_empty() && recheck.is_empty()) {
            rows.apply(&changed);
        }
        recheck.clear();
        changed
    }

    /// The owner object of an instance that is attached and enabled.
    pub(super) fn owner_if_enabled(world: &World, instance: Entity) -> Option<Entity> {
        world
            .get::<ComponentOwner>(instance)
            .filter(|link| link.is_enabled())
            .map(ComponentOwner::entity)
    }

    /// Take `instance` out: something else ended it. Returns its owner.
    pub(super) fn end(&mut self, instance: Entity) -> Option<Entity> {
        let at = self.rows.find(instance.bits(), 0)?;
        let owner = self.rows.sorted[at].1.take()?;
        self.recheck.push(instance);
        Some(owner)
    }

    pub(super) fn contains(&self, instance: Entity) -> bool {
        let at = self.rows.find(instance.bits(), 0);
        at.is_some_and(|at| self.rows.sorted[at].1.is_some())
    }

    pub(super) fn is_empty(&self) -> bool {
        self.iter().next().is_none()
    }

    /// `(instance, owner)`, in entity order.
    pub(super) fn iter(&self) -> impl Iterator<Item = (Entity, Entity)> + '_ {
        self.rows
            .sorted
            .iter()
            .filter_map(|(bits, owner)| Some((Entity::from_bits(*bits), (*owner)?)))
    }
}
