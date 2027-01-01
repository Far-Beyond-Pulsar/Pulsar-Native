//! View aids of the editor's viewport that change the picture and never the
//! level: the boxes around what is selected, and a view of the selection
//! alone.
//!
//! What an object draws is what its kinds' pick shapes say
//! (`PickRegistration::shape`). An object with no shape (a light, the sky, an
//! empty) has no box, and stays in an isolated view so that what is looked at
//! is still lit.

use std::collections::HashSet;

use engine_backend::scene::hierarchy_transform::world_matrix_of;
use engine_backend::scene::pick::local_bounds;
use engine_backend::scene::SceneWorldExt;
use engine_backend::subsystems::render::helio_renderer::{OverlayDepth, OverlayLine};
use glam::DVec3;
use pulsar_scene_model::shown;
use pulsar_scenedb::{Entity, World};

use crate::state::LevelEditorState;

const BOUNDS_COLOR: [f32; 4] = [1.0, 0.75, 0.2, 1.0];

/// The objects `ids` name, each with everything under it, once each.
fn with_descendants(world: &World, ids: &[String]) -> HashSet<Entity> {
    ids.iter()
        .filter_map(|id| world.entity_for(id))
        .flat_map(|entity| std::iter::once(entity).chain(world.descendants_of(Some(entity))))
        .collect()
}

/// The edges of the box around each of `ids` and what is under them, turned
/// and sized as the object is.
pub(crate) fn bounds_lines(world: &World, ids: &[String]) -> Vec<OverlayLine> {
    let mut lines = Vec::new();
    for entity in with_descendants(world, ids) {
        let placed = local_bounds(world, entity).zip(world_matrix_of(world, entity));
        let Some(((min, max), matrix)) = placed else {
            continue;
        };
        let (min, max) = (min.as_dvec3(), max.as_dvec3());
        let corner = |at: u8| {
            let pick = |bit, low, high| if at & bit == 0 { low } else { high };
            let local = DVec3::new(
                pick(1, min.x, max.x),
                pick(2, min.y, max.y),
                pick(4, min.z, max.z),
            );
            matrix.transform_point3(local).to_array()
        };
        // An edge joins two corners that differ along one axis.
        for from in 0..8u8 {
            for bit in [1, 2, 4] {
                if from & bit == 0 {
                    lines.push(OverlayLine {
                        from: corner(from),
                        to: corner(from | bit),
                        color: BOUNDS_COLOR,
                        width: 1.0,
                        depth: OverlayDepth::OnTop,
                    });
                }
            }
        }
    }
    lines
}

/// An isolated view: what it leaves out, as the selection was when it began.
#[derive(Clone, Debug)]
pub struct Isolation {
    left_out: Vec<String>,
    level: u64,
    /// The world the list was last applied to: respawns and Play change it.
    applied: Option<(u64, u64, bool)>,
}

fn world_key(state: &LevelEditorState) -> (u64, u64, bool) {
    let scene = &state.scene;
    (scene.rebuild_epoch, scene.edit_count, scene.is_play_mode())
}

/// Look at the selection alone, or at everything again.
pub(crate) fn toggle_isolation(state: &mut LevelEditorState) {
    if state.editor.isolation.take().is_some() {
        shown::set_aside(&state.scene.world(), &[]);
        state.scene.bump_revision(false);
        return;
    }
    let selected = state.scene.selected_objects();
    if selected.is_empty() {
        state.scene.pending_notice = Some(rust_i18n::t!("LevelEditor.View.IsolateNothing").into());
        return;
    }
    let left_out = {
        let world = state.scene.world();
        let kept = with_descendants(&world, &selected);
        world
            .query::<&pulsar_scene_model::components::StableId>()
            .map(|(entity, _)| entity)
            .filter(|entity| !kept.contains(entity) && local_bounds(&world, *entity).is_some())
            .filter_map(|entity| world.stable_id_of(entity).map(str::to_string))
            .collect()
    };
    state.editor.isolation = Some(Isolation {
        left_out,
        level: state.scene.level_epoch,
        applied: None,
    });
    sync_isolation(state);
    state.scene.bump_revision(false);
}

/// Whether [`sync_isolation`] has anything to do.
pub(crate) fn isolation_is_stale(state: &LevelEditorState) -> bool {
    state.editor.isolation.as_ref().is_some_and(|isolation| {
        isolation.level != state.scene.level_epoch || isolation.applied != Some(world_key(state))
    })
}

/// Keep the isolated view true to the world: another level ends it, a game
/// being played draws everything, and an object that an undo or Stop spawned
/// again is left out again.
pub(crate) fn sync_isolation(state: &mut LevelEditorState) {
    if !isolation_is_stale(state) {
        return;
    }
    let key = world_key(state);
    let level = state.scene.level_epoch;
    let Some(isolation) = &mut state.editor.isolation else {
        return;
    };
    let world = state.scene.world();
    if isolation.level != level {
        shown::set_aside(&world, &[]);
        drop(world);
        state.editor.isolation = None;
        return;
    }
    let playing = key.2;
    let entities: Vec<Entity> = isolation
        .left_out
        .iter()
        .filter(|_| !playing)
        .filter_map(|id| world.entity_for(id))
        .collect();
    shown::set_aside(&world, &entities);
    isolation.applied = Some(key);
}

#[cfg(test)]
mod tests {
    use engine_backend::scene::components::NotShown;
    use engine_backend::scene::{SpawnObject, TransformValue};

    use super::super::framing::tests::Cube;
    use super::*;

    fn place(state: &LevelEditorState, x: f64, cube: bool, parent: Option<Entity>) -> Entity {
        let mut world = state.scene.world_mut();
        let transform = TransformValue {
            position: [x, 0.0, 0.0],
            scale: [2.0, 1.0, 1.0],
            ..Default::default()
        };
        let spec = SpawnObject::new("object")
            .with_parent(parent)
            .with_transform(transform);
        let entity = world.spawn_object(spec).unwrap();
        if cube {
            world.insert(entity, Cube(1.0));
        }
        entity
    }

    fn id(state: &LevelEditorState, entity: Entity) -> String {
        state
            .scene
            .world()
            .stable_id_of(entity)
            .unwrap()
            .to_string()
    }

    /// Which of `entities` the renderer is told not to draw.
    fn left_out(state: &LevelEditorState, entities: &[Entity]) -> Vec<bool> {
        let mut world = state.scene.world_mut();
        shown::publish(&mut world);
        entities
            .iter()
            .map(|&it| world.get::<NotShown>(it).is_some())
            .collect()
    }

    #[test]
    fn a_box_is_drawn_around_what_the_selection_draws() {
        let state = LevelEditorState::new();
        let parent = place(&state, 10.0, true, None);
        place(&state, 5.0, true, Some(parent));
        let empty = place(&state, 0.0, false, None);
        let world_ids = [id(&state, parent), id(&state, empty)];
        let world = state.scene.world();
        let lines = bounds_lines(&world, &world_ids);
        assert_eq!(lines.len(), 24, "12 edges for the parent and for its child");
        assert!(bounds_lines(&world, &world_ids[1..]).is_empty());
        // The parent's box follows its place and scale.
        let xs: Vec<f64> = bounds_lines(&world, &world_ids[..1])
            .iter()
            .flat_map(|line| [line.from[0], line.to[0]])
            .collect();
        assert!(xs.contains(&8.0) && xs.contains(&12.0), "{xs:?}");
    }

    #[test]
    fn an_isolated_view_leaves_out_the_rest_and_changes_no_level_data() {
        let mut state = LevelEditorState::new();
        let chosen = place(&state, 0.0, true, None);
        let under = place(&state, 1.0, true, Some(chosen));
        let other = place(&state, 5.0, true, None);
        let light = place(&state, 9.0, false, None);
        let all = [chosen, under, other, light];

        toggle_isolation(&mut state);
        assert!(state.editor.isolation.is_none(), "nothing was selected");
        assert!(state.scene.pending_notice.take().is_some());

        let chosen_id = id(&state, chosen);
        state.scene.select_object(Some(chosen_id));
        let edits = state.scene.edit_count;
        toggle_isolation(&mut state);
        assert_eq!(left_out(&state, &all), [false, false, true, false]);
        assert_eq!(state.scene.edit_count, edits);
        assert!(
            state.scene.world().is_shown(other),
            "only the picture changes"
        );

        // The list stays as it was when the selection moves on.
        let other_id = id(&state, other);
        state.scene.select_object(Some(other_id));
        sync_isolation(&mut state);
        assert_eq!(left_out(&state, &all), [false, false, true, false]);

        toggle_isolation(&mut state);
        assert_eq!(left_out(&state, &all), [false; 4]);

        // Another level ends the view.
        toggle_isolation(&mut state);
        state.scene.level_epoch += 1;
        sync_isolation(&mut state);
        assert!(state.editor.isolation.is_none());
        assert_eq!(left_out(&state, &all), [false; 4]);
    }
}
