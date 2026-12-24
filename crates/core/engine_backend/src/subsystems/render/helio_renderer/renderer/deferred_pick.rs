//! Clicks and placements over geometry that may have to be read from the disk
//! first: the frame goes on, and the answer is acted on when it arrives.

use std::time::{Duration, Instant};

use glam::{DVec3, Vec3};
use parking_lot::Mutex;

use super::super::interaction::{PendingPick, PickQuery, PickedObject};
use super::HelioRenderer;
use crate::scene::lock::SceneLockExt as _;
use crate::scene::SceneWorldExt as _;

/// What a click does with the object it hit.
pub(super) enum PickAction {
    /// Selects it, or nothing over empty space.
    Select,
    /// Selects it, and what the ray hits inside it when it holds sub-objects.
    SelectInside { origin: DVec3, direction: Vec3 },
    /// Adds it to the selection, or takes it out.
    Toggle,
}

/// The last click, while its geometry is read. A newer click replaces it.
pub(super) type ClickInFlight = Option<(PendingPick, PickAction)>;

/// Placement rays: the newest still being answered, and the last answer.
#[derive(Default)]
pub(super) struct PlacementRays(Mutex<Placement>);

#[derive(Default)]
struct Placement {
    pending: Option<PendingPick>,
    last: Option<(Instant, Option<f32>)>,
}

/// How long an answer stands in for the next ray's: one drag's moves.
const STAND_IN: Duration = Duration::from_millis(250);

impl PlacementRays {
    /// The distance to the surface along a placement ray. While its geometry is
    /// read, the distance the last ray had, so an object being dragged stays on
    /// the surface it was on.
    pub fn distance(&self, query: PickQuery) -> Option<f32> {
        let mut state = self.0.lock();
        if let Some(answer) = state.pending.as_ref().and_then(PendingPick::poll) {
            state.pending = None;
            state.last = Some((Instant::now(), answer.map(|hit| hit.distance)));
        }
        // One read at a time: rays of a fast drag do not queue up.
        if state.pending.is_none() {
            match query.resolve_soon() {
                Ok(answer) => {
                    let distance = answer.map(|hit| hit.distance);
                    state.last = Some((Instant::now(), distance));
                    return distance;
                }
                Err(pending) => state.pending = Some(pending),
            }
        }
        state
            .last
            .filter(|(at, _)| at.elapsed() < STAND_IN)
            .and_then(|(_, distance)| distance)
    }
}

impl HelioRenderer {
    /// Does `action` with what `query` hits: now, or in the frame its answer
    /// arrives in ([`Self::finish_click`]).
    pub(super) fn act_on_pick(&mut self, query: PickQuery, action: PickAction) {
        self.click_in_flight = None;
        match query.resolve_soon() {
            Ok(picked) => self.apply_pick(picked, action),
            Err(pending) => {
                self.click_in_flight = Some((pending, action));
                self.gizmo_dirty = true;
            }
        }
    }

    /// Acts on a click whose geometry has been read. Every frame, before new
    /// pointer events; a click in flight keeps the frames coming.
    pub(super) fn finish_click(&mut self) {
        let Some((pending, _)) = &self.click_in_flight else {
            return;
        };
        self.gizmo_dirty = true;
        if let Some(picked) = pending.poll() {
            if let Some((_, action)) = self.click_in_flight.take() {
                self.apply_pick(picked, action);
            }
        }
    }

    fn apply_pick(&mut self, picked: Option<PickedObject>, action: PickAction) {
        let id = picked.map(|picked| picked.id);
        match action {
            PickAction::Select => {
                self.select_object_atomic(id);
            }
            PickAction::SelectInside { origin, direction } => {
                self.select_inside(id, origin, direction);
            }
            PickAction::Toggle => {
                let mut store = self.scene_store.write_traced();
                let world = &mut store.world;
                let Some(hit) = id.and_then(|id| world.entity_for(&id)) else {
                    return;
                };
                let mut selection = world.selection();
                match selection.iter().position(|entity| *entity == hit) {
                    Some(at) => {
                        selection.remove(at);
                    }
                    None => selection.push(hit),
                }
                world.select_all(&selection);
                crate::scene::pick::clear_instance_selection(world);
                drop(store);
                self.gizmo_dirty = true;
            }
        }
    }

    /// Selects the object `id` and what the ray hits inside it, when it holds
    /// sub-objects (a layer's plants).
    fn select_inside(&mut self, id: Option<String>, origin: DVec3, direction: Vec3) {
        let handle = match (&self.inner, id.as_deref()) {
            (Some(inner), Some(id)) => inner.interaction.pick_sub_object(
                &self.scene_store.read_traced().world,
                origin,
                direction,
                id,
            ),
            _ => None,
        };
        self.select_object_atomic(id.clone());
        if let (Some(handle), Some(id)) = (handle, id) {
            let mut scene = self.scene_store.write_traced();
            if let Some(entity) = scene.world.entity_for(&id) {
                scene.world.insert(
                    entity,
                    crate::scene::InstanceSelection {
                        set: crate::scene::HandleSet::single(handle),
                        truncated: false,
                    },
                );
                crate::scene::pick::sync_instance_proxy(&mut scene.world);
            }
        }
    }
}
