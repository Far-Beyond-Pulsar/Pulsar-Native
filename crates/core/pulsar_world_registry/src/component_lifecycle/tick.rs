//! Per-frame lifecycle: begin, tick and end of live components, and processing their removals.

use super::construct::{absorb_construct_changes, pump_construct};
use super::live::LiveInstances;
use super::session::{ComponentInstanceKey, ComponentRuntimeState, RegistrationKey, Session};
use pulsar_component_lifecycle::{ActorCx, ActorRegistration, SessionScope};
use pulsar_events::EventHub;
use pulsar_hot_code::current;
use pulsar_scenedb::{ChangeRead, ComponentChangeKind, ComponentId, Entity, World};
use std::sync::{Arc, Mutex, PoisonError};

/// One class's lifecycle: its registered table.
#[derive(Clone, Copy)]
pub(super) struct Lifecycle(pub(super) &'static ActorRegistration);

impl Lifecycle {
    pub(super) fn key(self) -> RegistrationKey {
        RegistrationKey {
            component_type: (self.0.table.component_type)(),
            type_name: self.0.table.type_name,
        }
    }

    /// The teardown, if the class has one. A world-form `end_play` needs
    /// `world`; without one it does not run and this returns `false` (the
    /// caller may queue it for a point that has one).
    pub(super) fn end_play(
        self,
        world: Option<&mut World>,
        instance: Entity,
        owner: Entity,
        events: &EventHub,
        scope: &mut SessionScope,
    ) -> bool {
        let table = &self.0.table;
        let _scope = profiling::interned_scope("Lifecycle::end_play::", self.0.class_name);
        if let Some(end_play) = table.end_play_world {
            let Some(world) = world else {
                return false;
            };
            current(end_play)(
                world,
                &mut ActorCx::new(owner, Some(instance), events, scope),
            );
        } else if let Some(end_play) = table.end_play {
            current(end_play)(&mut ActorCx::new(owner, None, events, scope));
        }
        true
    }
}

/// Every class's lifecycle in the frame's deterministic order (type name),
/// sorted again only when the registered classes change.
pub(super) fn lifecycles() -> Arc<[Lifecycle]> {
    type Ordered = ((usize, usize), Arc<[Lifecycle]>);
    static ORDERED: Mutex<Option<Ordered>> = Mutex::new(None);
    let actors = crate::runtime::actors();
    let key = (actors.as_ptr() as usize, actors.len());
    let mut ordered = ORDERED.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some((_, all)) = ordered.as_ref().filter(|(known, _)| *known == key) {
        return all.clone();
    }
    let mut all: Vec<Lifecycle> = actors.iter().copied().map(Lifecycle).collect();
    all.sort_by_key(|lifecycle| {
        let key = lifecycle.key();
        (key.type_name, key.component_type)
    });
    let all: Arc<[Lifecycle]> = all.into();
    *ordered = Some((key, all.clone()));
    all
}

/// Run the frame's gameplay step: the registered classes' systems
/// (`crate::systems`, in their labelled order) around each registered
/// component's live typed query, reconciling lifecycle transitions against
/// the preceding tick.
///
/// Each class's table is driven over the live enabled instances in entity
/// order: `begin_play` only for rows absent from the previous frame's set,
/// then the queued handler events, then `tick`. Removed/disabled/despawned rows are ended after
/// the typed query has released its mutable borrow.
///
/// `scene_identity` is the address of the shared `SceneDb` allocation held by
/// the `TickLoop`. Replacing that allocation ends all activation state before
/// a new scene is allowed to start component lifecycles.
pub fn tick_live_components(
    world: &mut World,
    events: &EventHub,
    delta_seconds: f32,
    scene_identity: usize,
    state: &mut ComponentRuntimeState,
) {
    profiling::profile_scope!("Lifecycle::tick_live_components");
    if state
        .scene_identity
        .is_some_and(|identity| identity != scene_identity)
    {
        state.end_all(events);
    }
    state.scene_identity = Some(scene_identity);

    // An editing session never plays (the editor pump).
    if !state.kind().is_playing() {
        pump_construct(world, events, state);
        step_while_editing(world, events, delta_seconds, state);
        return;
    }

    process_component_removals_mut(world, events, state);

    let registrations = lifecycles();
    end_withdrawn(world, events, &registrations, state);
    for lifecycle in registrations.iter() {
        let component_type = lifecycle.key().component_type;
        state
            .removal_cursors
            .entry(component_type)
            .or_insert_with(|| world.open_change_cursor_id(component_type));
    }

    for step in steps(state) {
        match step {
            crate::systems::Step::Components => {
                profiling::profile_scope!("Lifecycle::Step::pulsar.components");
                // The fixed pump point: every `construct` of the frame's
                // writes, before any `begin_play` or `tick`.
                pump_construct(world, events, state);
                tick_component_lifecycles(world, events, delta_seconds, &registrations, state)
            }
            crate::systems::Step::System(registration) => {
                run(registration, world, events, delta_seconds, state);
            }
        }
    }
}

/// End what is live of a class that is no longer among `registrations`: its
/// plugin was turned off mid-session. Without this its instances would never
/// get `end_play` and would keep their event subscriptions until the session
/// ends.
fn end_withdrawn(
    world: &mut World,
    events: &EventHub,
    registrations: &[Lifecycle],
    state: &mut ComponentRuntimeState,
) {
    let registered = |key: &RegistrationKey| registrations.iter().any(|l| l.key() == *key);
    if state.active.keys().all(registered) {
        return;
    }
    for &actor in crate::runtime::all_actors() {
        let lifecycle = Lifecycle(actor);
        let key = lifecycle.key();
        if registered(&key) {
            continue;
        }
        let Some(live) = state.active.remove(&key) else {
            continue;
        };
        for (instance, owner) in live.iter() {
            lifecycle.end_play(Some(&mut *world), instance, owner, events, &mut state.scope);
            state.unsubscribe_instance(ComponentInstanceKey {
                component_type: key.component_type,
                entity: instance,
            });
        }
    }
}

/// The registered classes' systems around the component lifecycles, in their
/// labelled order (`crate::systems`).
fn steps(state: &mut ComponentRuntimeState) -> Vec<crate::systems::Step> {
    let systems = crate::runtime::systems();
    let key = (systems.as_ptr() as usize, systems.len());
    if state
        .order
        .as_ref()
        .is_none_or(|(cached, _)| *cached != key)
    {
        let (steps, problems) = crate::systems::order(systems);
        for problem in problems {
            tracing::error!("{problem}");
        }
        state.order = Some((key, steps));
    }
    let order = state.order.as_ref();
    order.map(|(_, steps)| steps.clone()).unwrap_or_default()
}

fn run(
    registration: &crate::SystemRegistration,
    world: &mut World,
    events: &EventHub,
    delta_seconds: f32,
    runtime: &mut ComponentRuntimeState,
) {
    let _scope = profiling::interned_scope("Lifecycle::System::", registration.system.label);
    (registration.system.run)(&mut crate::systems::SystemContext {
        world,
        events,
        delta_seconds,
        runtime,
    });
}

/// Whether a system that also runs in a level that is edited waits for something
/// there ([`crate::System::while_editing`]).
pub fn waits_while_editing(world: &World) -> bool {
    let mut systems = crate::runtime::systems().iter();
    systems.any(|registration| {
        registration
            .system
            .while_editing
            .is_some_and(|waits| waits(world))
    })
}

/// The systems that also run in a level that is edited, `delta_seconds` of real
/// time later, and the `construct`s of what they wrote.
pub fn step_while_editing(
    world: &mut World,
    events: &EventHub,
    delta_seconds: f32,
    state: &mut ComponentRuntimeState,
) {
    if state.construct.suspended {
        return;
    }
    let revision = world.revision();
    for step in steps(state) {
        match step {
            crate::systems::Step::System(registration)
                if registration.system.while_editing.is_some() =>
            {
                run(registration, world, events, delta_seconds, state);
            }
            _ => {}
        }
    }
    if world.revision() != revision {
        pump_construct(world, events, state);
    }
}

/// Every native component class's `begin_play`/`tick`/`end_play` over its
/// enabled instances: the [`crate::systems::COMPONENTS`] step.
fn tick_component_lifecycles(
    world: &mut World,
    events: &EventHub,
    delta_seconds: f32,
    registrations: &[Lifecycle],
    state: &mut ComponentRuntimeState,
) {
    profiling::profile_scope!("Lifecycle::tick_component_lifecycles");
    for &lifecycle in registrations {
        let key = lifecycle.key();
        let registration = lifecycle.0;
        // Out of the session while its callbacks run with the session's scope.
        let mut live = state.active.remove(&key).unwrap_or_default();
        let ended = tick_actor_class(world, events, delta_seconds, registration, &mut live, state);
        // What `begin_play` and `tick` wrote to their own components is not a
        // change for `construct` (D4): read it past.
        if registration.table.construct.is_some() {
            absorb_construct_changes(world, state, registration, |entity| live.contains(entity));
        }
        state.active.insert(key, live);

        for &(instance, owner) in &ended {
            lifecycle.end_play(Some(&mut *world), instance, owner, events, &mut state.scope);
        }
        for (entity, _) in ended {
            state.unsubscribe_instance(ComponentInstanceKey {
                component_type: key.component_type,
                entity,
            });
        }
    }
}

/// One `ActorTable` class over its enabled instances, in entity order:
/// `begin_play` for those that just became live, then the queued native
/// handler events, then `tick`. Returns the instances that stopped being
/// live, in entity order, for the caller to end.
///
/// A class with neither `tick` nor handler events only visits what became
/// live, so a frame in which none of its instances changed costs the same for
/// ten of them as for a million.
fn tick_actor_class(
    world: &mut World,
    events: &EventHub,
    delta_seconds: f32,
    registration: &ActorRegistration,
    live: &mut LiveInstances,
    state: &mut Session,
) -> Vec<(Entity, Entity)> {
    let table = &registration.table;
    let begin_play = table.begin_play.map(current);
    let event = table.event.map(current);
    let tick = table.tick.map(current);
    let mut changed = live.catch_up(world, table);
    let mut lapsed = Vec::new();
    {
        let mut visit = |instance: Entity, begins: bool| {
            // As it is now: an earlier instance's callback may have disabled
            // this one.
            let Some(owner) = LiveInstances::owner_if_enabled(world, instance) else {
                lapsed.push(instance);
                return;
            };
            let key = ComponentInstanceKey {
                component_type: (table.component_type)(),
                entity: instance,
            };
            if begins {
                // Subscribed before `begin_play`, so an event it provokes is seen.
                state.subscribe_instance(key, owner, events, table.handler_events);
            }
            let queued = if table.event.is_some() {
                state.take_events(key)
            } else {
                Vec::new()
            };
            let mut cx = ActorCx::new(owner, Some(instance), events, &mut state.scope);
            if begins {
                if let Some(begin_play) = begin_play {
                    let _scope = profiling::interned_scope(
                        "Lifecycle::begin_play::",
                        registration.class_name,
                    );
                    begin_play(world, &mut cx, instance);
                }
            }
            if let Some(event) = event {
                for queued_event in queued {
                    let _scope =
                        profiling::interned_scope("Lifecycle::event::", registration.class_name);
                    event(
                        world,
                        &mut cx,
                        instance,
                        &queued_event.name,
                        &queued_event.fields,
                    );
                }
            }
            if let Some(tick) = tick {
                let _scope =
                    profiling::interned_scope("Lifecycle::tick::", registration.class_name);
                tick(world, &mut cx, instance, delta_seconds);
            }
        };
        if table.tick.is_some() || table.event.is_some() {
            for (instance, _) in live.iter() {
                visit(instance, changed.began.contains_key(&instance.bits()));
            }
        } else {
            for &bits in changed.began.keys() {
                visit(Entity::from_bits(bits), true);
            }
        }
    }
    for instance in lapsed {
        if let Some(owner) = live.end(instance) {
            // One that lapsed before its `begin_play` has nothing to end.
            if !changed.began.contains_key(&instance.bits()) {
                changed.ended.insert(instance.bits(), owner);
            }
        }
    }
    let ended = changed.ended.into_iter();
    ended
        .map(|(bits, owner)| (Entity::from_bits(bits), owner))
        .collect()
}

/// Read the removals of registered component types since the last call,
/// from this session's own change cursors, and end any active native
/// component instances they name. Call this after mutation phases as well
/// as before component ticks: actors and scripts can remove components
/// after the native component phase has already run. An overflowed or
/// replaced history ends nothing here; the next tick's reconciliation ends
/// whatever is no longer live.
///
/// With only a `&World` this cannot run a world-form class's
/// [`pulsar_component_lifecycle::WorldActor::end_play`]: that end is queued
/// and runs at the next call with a mutable world
/// ([`process_component_removals_mut`], the next tick, or the session end).
/// A `TickLoop` calls the mutable form.
pub fn process_component_removals(
    world: &World,
    events: &EventHub,
    state: &mut ComponentRuntimeState,
) -> usize {
    profiling::profile_scope!("Lifecycle::process_component_removals");
    let removals = collect_removals(world, state);
    end_removed(None, events, state, removals)
}

/// [`process_component_removals`] with a mutable world: the queued world-form
/// ends run first, and a removal's world-form `end_play` runs now.
pub fn process_component_removals_mut(
    world: &mut World,
    events: &EventHub,
    state: &mut ComponentRuntimeState,
) -> usize {
    profiling::profile_scope!("Lifecycle::process_component_removals");
    state.run_deferred_ends(world, events);
    let removals = collect_removals(world, state);
    end_removed(Some(world), events, state, removals)
}

fn collect_removals(world: &World, state: &mut Session) -> Vec<(Entity, ComponentId)> {
    let mut removals = Vec::new();
    for (&component_type, cursor) in &mut state.removal_cursors {
        state.scratch.clear();
        if world.read_changes(cursor, &mut state.scratch) == ChangeRead::Complete {
            removals.extend(
                state
                    .scratch
                    .iter()
                    .filter(|change| change.kind == ComponentChangeKind::Removed)
                    .map(|change| (change.entity, component_type)),
            );
        }
    }
    removals
}

fn end_removed(
    mut world: Option<&mut World>,
    events: &EventHub,
    state: &mut Session,
    removals: Vec<(Entity, ComponentId)>,
) -> usize {
    if removals.is_empty() {
        return 0;
    }
    profiling::profile_scope!("Lifecycle::end_removed");

    let registrations = lifecycles();
    let mut ended = 0;
    for (entity, component_type) in removals {
        let Some(lifecycle) = registrations
            .iter()
            .copied()
            .find(|lifecycle| lifecycle.key().component_type == component_type)
        else {
            continue;
        };
        let key = lifecycle.key();
        let ended_owner = state.active.get_mut(&key).and_then(|live| live.end(entity));
        if let Some(owner) = ended_owner {
            if !lifecycle.end_play(
                world.as_deref_mut(),
                entity,
                owner,
                events,
                &mut state.scope,
            ) {
                state.deferred_ends.push((lifecycle, entity, owner));
            }
            state.unsubscribe_instance(ComponentInstanceKey {
                component_type,
                entity,
            });
            ended += 1;
        }
    }
    ended
}

/// End the running callbacks for every live registered component while the
/// SceneDB allocation is still available, then clear its activation state.
///
/// This has **no world**: only the entity-only ends run (see
/// [`Session::end_all`]). A session ending with its world alive calls
/// [`end_session`].
pub fn end_live_components(state: &mut ComponentRuntimeState, events: &EventHub) {
    state.end_all(events);
}

/// End the session with its world alive: `end_play` for every live instance
/// (world-form ones with `&mut World`), then its resources and bookkeeping
/// are dropped. See [`Session::end_session`].
pub fn end_session(world: &mut World, events: &EventHub, state: &mut ComponentRuntimeState) {
    state.end_session(world, events);
}

// ── The construct pump (D4) ─────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// With the registered classes and systems unchanged, a frame reuses the
    /// order computed before instead of sorting them again.
    #[test]
    fn the_order_is_computed_once() {
        // Tests beside this one register classes, which rightly sorts anew, so
        // one quiet pair of calls is enough. Without the cache no pair is one list.
        assert!((0..1000).any(|_| Arc::ptr_eq(&lifecycles(), &lifecycles())));

        let mut state = ComponentRuntimeState::default();
        let first = steps(&mut state);
        assert!(!first.is_empty());
        // Emptied under the same key: a frame that recomputed would fill it.
        let (key, order) = state.order.as_mut().expect("kept");
        let key = *key;
        order.clear();
        assert!(steps(&mut state).is_empty(), "the kept order is used");

        // Another key stands for classes that changed.
        state.order = Some(((key.0, key.1 + 1), Vec::new()));
        assert_eq!(steps(&mut state).len(), first.len());
    }

    struct Withdrawn;

    static ENDED: AtomicUsize = AtomicUsize::new(0);

    impl pulsar_component_lifecycle::Actor for Withdrawn {
        fn end_play(_: &mut ActorCx<'_>) {
            ENDED.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn a_class_that_is_withdrawn_is_ended_once() {
        crate::runtime::register_actor_for_test(Box::leak(Box::new(ActorRegistration {
            origin: "test",
            class_name: "Withdrawn",
            table: pulsar_component_lifecycle::ActorTable::of::<Withdrawn>(),
        })));
        let mut world = World::new();
        world.attach_change_tracker(pulsar_scenedb::SharedChangeTracker::new());
        let events = EventHub::new();
        let mut state = ComponentRuntimeState::default();
        let owner = world.spawn();
        let instance = world.spawn();
        world.insert(instance, Withdrawn);
        world.insert(
            instance,
            pulsar_scene_model::ComponentOwner::new(owner, true),
        );
        tick_live_components(&mut world, &events, 0.0, 1, &mut state);

        // Still registered: nothing ends.
        end_withdrawn(&mut world, &events, &lifecycles(), &mut state);
        assert_eq!(ENDED.load(Ordering::SeqCst), 0);
        // Its plugin turned off: no registration is handed out for it.
        end_withdrawn(&mut world, &events, &[], &mut state);
        assert_eq!(ENDED.load(Ordering::SeqCst), 1);
        end_withdrawn(&mut world, &events, &[], &mut state);
        assert_eq!(ENDED.load(Ordering::SeqCst), 1);
    }
}
