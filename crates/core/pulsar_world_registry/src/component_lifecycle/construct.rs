//! The construct pump: delivering `construct` to new and changed instances.

use super::session::{PendingConstruct, Session};
use super::tick::lifecycles;
use crate::pulsar_scene_model::level_instances::despawn_orphan_parts;
use pulsar_component_lifecycle::{ActorCx, ActorRegistration, ConstructInfo, ConstructReason};
use pulsar_events::EventHub;
use pulsar_hot_code::current;
use pulsar_scenedb::{ChangeRead, ComponentChangeKind, Entity, World};

/// The classes with a `construct`, in the frame's order.
fn constructible() -> Vec<&'static ActorRegistration> {
    lifecycles()
        .iter()
        .map(|lifecycle| lifecycle.0)
        .filter(|registration| registration.table.construct.is_some())
        .collect()
}

/// Every enabled instance of `registration`'s class is to construct.
fn full_scan(world: &World, state: &mut Session, registration: &ActorRegistration) {
    let table = &registration.table;
    let mut instances = Vec::new();
    current(table.instances)(world, &mut instances);
    let pending = state
        .construct
        .pending
        .entry((table.component_type)())
        .or_default();
    pending.clear();
    for entity in instances {
        pending.insert(
            entity.bits(),
            PendingConstruct {
                entity,
                reason: ConstructReason::Rescan,
            },
        );
    }
}

/// Read the class's construct cursor into the pending set, skipping what
/// `own` accepts (the framework's own callbacks' writes). Returns whether the
/// journal overflowed, which needs a full scan.
pub(super) fn absorb_construct_changes(
    world: &World,
    state: &mut Session,
    registration: &ActorRegistration,
    own: impl Fn(Entity) -> bool,
) -> bool {
    let component_type = (registration.table.component_type)();
    let construct = &mut state.construct;
    let Some(cursor) = construct.cursors.get_mut(&component_type) else {
        return false;
    };
    state.scratch.clear();
    if world.read_changes(cursor, &mut state.scratch) == ChangeRead::Overflowed {
        return true;
    }
    let pending = construct.pending.entry(component_type).or_default();
    let removed = &mut construct.removed;
    for change in &state.scratch {
        match change.kind {
            ComponentChangeKind::Removed => {
                pending.remove(&change.entity.bits());
                removed.push(change.entity);
            }
            kind => {
                if own(change.entity) {
                    continue;
                }
                let reason = if kind == ComponentChangeKind::Inserted {
                    ConstructReason::Added
                } else {
                    ConstructReason::Changed
                };
                pending
                    .entry(change.entity.bits())
                    .and_modify(|entry| entry.reason = entry.reason.max(reason))
                    .or_insert(PendingConstruct {
                        entity: change.entity,
                        reason,
                    });
            }
        }
    }
    false
}

/// Deliver `construct` for what was written since the last pump: the one
/// fixed pump point. Per instance, once: a hundred writes to one component
/// since the last pump are one call. A write a `construct` makes to its own
/// component is read past, not delivered again. The first pump of a session,
/// a requested rescan ([`Session::request_rescan`]) and an overflowed change
/// journal each scan every live instance once; that is one rescan
/// ([`ConstructStats::rescans`](crate::ConstructStats::rescans)), whatever the instance count.
///
/// Returns the `construct` calls made. Nothing is delivered while the pump is
/// suspended ([`Session::set_construct_suspended`]).
///
/// The editor drives it each frame for a [`SessionKind::Editor`](pulsar_component_lifecycle::SessionKind::Editor) session
/// (`engine_backend::scene::construct_pump`); a play session's
/// [`tick_live_components`](crate::tick_live_components) calls it at the start of the `pulsar.components`
/// step.
pub fn pump_construct(world: &mut World, events: &EventHub, state: &mut Session) -> usize {
    if state.construct.suspended {
        return 0;
    }
    profiling::profile_scope!("Lifecycle::pump_construct");
    let registrations = constructible();
    if registrations.is_empty() {
        return 0;
    }

    let mut scanned = false;
    if std::mem::take(&mut state.construct.rescan) {
        // A restore or load may have taken instances away with no journal to read.
        despawn_orphan_parts(world);
        // The content changed wholesale: forget what was pending and read
        // fresh from the head of every journal.
        state.construct.cursors.clear();
        state.construct.pending.clear();
        state.construct.named.clear();
    }
    for &registration in &registrations {
        let component_type = (registration.table.component_type)();
        if let std::collections::hash_map::Entry::Vacant(e) =
            state.construct.cursors.entry(component_type)
        {
            // Open before scanning: a write between the two is read next
            // pump (a harmless second construct), never lost.
            let cursor = world.open_change_cursor_id(component_type);
            e.insert(cursor);
            full_scan(world, state, registration);
            scanned = true;
        } else if absorb_construct_changes(world, state, registration, |_| false) {
            full_scan(world, state, registration);
            scanned = true;
        }
    }
    if scanned {
        state.construct.stats.rescans += 1;
    }
    // The generated parts of the instances removed since the last pump.
    if !std::mem::take(&mut state.construct.removed).is_empty() {
        despawn_orphan_parts(world);
    }

    let mut delivered = 0;
    for registration in registrations {
        let table = &registration.table;
        let Some(construct) = table.construct.map(current) else {
            continue;
        };
        let component_type = (table.component_type)();
        let batch = match state.construct.pending.get_mut(&component_type) {
            Some(pending) if !pending.is_empty() => std::mem::take(pending),
            _ => continue,
        };
        for pending in batch.into_values() {
            let instance = pending.entity;
            if !current(table.is_instance)(world, instance) {
                continue;
            }
            let Some(link) = world
                .get::<crate::pulsar_scene_model::ComponentOwner>(instance)
                .copied()
            else {
                continue;
            };
            let changed = state
                .construct
                .named
                .remove(&instance)
                .map(|names| names.into_iter().collect())
                .unwrap_or_default();
            let mut cx = ActorCx::new(link.entity(), Some(instance), events, &mut state.scope);
            cx.construct = Some(ConstructInfo {
                reason: pending.reason,
                changed,
            });
            {
                let _scope =
                    profiling::interned_scope("Lifecycle::construct::", registration.class_name);
                construct(world, &mut cx, instance);
            }
            delivered += 1;
            state.construct.stats.delivered += 1;
            // Its own writes are not changes (D4): read them past. Others'
            // writes it made stay pending for the next pump.
            if absorb_construct_changes(world, state, registration, |entity| entity == instance) {
                full_scan(world, state, registration);
                state.construct.stats.rescans += 1;
            }
        }
    }
    delivered
}
