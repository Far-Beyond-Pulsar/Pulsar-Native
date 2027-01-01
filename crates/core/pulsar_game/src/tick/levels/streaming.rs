//! The cells of a streaming level, in and out of the world around the viewer.
//! See the parent module and `engine_backend::scene::level_streaming`.

use std::collections::HashSet;
use std::time::Duration;

use engine_backend::scene::hierarchy_transform::world_transform_of;
use engine_backend::scene::level_streaming::{
    events, layers, sources, AreaState, LevelStreaming, Shared, StreamedCells, UnitNow,
};
use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::{resolve_level_assets, sublevel_display};
use pulsar_scenedb::{Entity, World};
use pulsar_settings::project::{SceneryDistance, Watch};

use super::pace::Who;
use super::{Incoming, STREAMING_BUDGET};
use crate::save::sublevels;
use crate::scripting::driver::StreamedScripts;
use crate::tick::TickLoop;
use crate::view_target::ViewTargets;

/// Where the level is seen from: the viewer, and the local player's view
/// target.
pub(in crate::tick) fn viewed_from(world: &World, targets: &ViewTargets) -> Vec<[f64; 3]> {
    let viewers = viewers(world, targets);
    viewers.map(|(_, position)| position).collect()
}

fn viewers(world: &World, targets: &ViewTargets) -> impl Iterator<Item = (Who, [f64; 3])> {
    let target = targets.local().and_then(|target| place_of(world, target));
    std::iter::once((Who::Viewer, world.asset_focus())).chain(target)
}

fn place_of(world: &World, object: Entity) -> Option<(Who, [f64; 3])> {
    let transform = world_transform_of(world, object)?;
    Some((Who::Object(object), transform.position))
}

/// Scenery comes in from as far as the project says now.
fn follow_scenery_distance(streaming: &mut LevelStreaming) {
    let settings = engine_state::settings::global_config();
    streaming.set_scenery_distance(SceneryDistance::from_config(settings).part());
}

impl TickLoop {
    /// Bring in the cells around where the level starts. `true` when they are
    /// in.
    pub(super) fn stream_surroundings(&mut self, incoming: &Incoming) -> bool {
        let budget = self.hydration_budget();
        let Some(streaming) = &mut self.levels.streaming else {
            return true;
        };
        // A saved game goes on where it was seen from.
        let saved = incoming.saved.as_ref();
        let sources = match saved.map(|saved| saved.save.viewed_from.as_slice()) {
            Some([_, ..]) => saved.map_or_else(Vec::new, |saved| saved.save.viewed_from.clone()),
            _ => vec![incoming
                .editor_camera
                .map_or([0.0; 3], |camera| camera.position)],
        };
        let mut store = self.scene_store.write_in_turn();
        // Until this level's first frame is drawn the viewer is where it
        // starts, not where the last level's camera was.
        store.world.set_asset_focus(sources[0]);
        streaming.follow_frames(&store.world, Duration::ZERO);
        streaming.follow_bodies(&store.world);
        streaming.step(&mut store.world, &sources, budget)
    }

    /// Bring the level's cells near the viewer and the player's view target in
    /// and take the others out. Physics never steps a body over ground that is
    /// out: what one may reach before the next tick's cells are solid comes in
    /// here, over the budget if it has to. A body whose ground is still being
    /// read stays where it is until that is there, and nothing else waits.
    pub(in crate::tick) fn stream_level(&mut self, step: Duration) {
        profiling::profile_scope!("TickLoop::stream_level");
        let characters = self.scripts.as_ref().map(|driver| {
            let driver = driver.lock().unwrap_or_else(|p| p.into_inner());
            driver.characters().map(|(_, it)| it).collect::<Vec<_>>()
        });
        if let Some(streaming) = &mut self.levels.streaming {
            if self.levels.blocking {
                streaming.wait_for_far();
            }
        }
        let wanted = {
            // Most ticks change nothing: the renderer reads on meanwhile.
            let store = self.scene_store.read_traced();
            // On a server, what is around each player on another machine.
            let others = characters.into_iter().flatten();
            let others = others.filter_map(|it| place_of(&store.world, it));
            let places = viewers(&store.world, &self.view_targets).chain(others);
            let wanted = self.levels.paces.follow(step, places);
            let wanted = sources::collect(&store.world, wanted);
            let Some(streaming) = &mut self.levels.streaming else {
                // All of it is there, and none of it can go with its layer.
                layers::settled(&store.world);
                sources::tell_areas(&store.world, |_| AreaState::Ready);
                return;
            };
            // As the world was when the scripts looked.
            for warning in streaming.missed(&store.world) {
                tracing::warn!("{warning}");
            }
            self.saves
                .follow_unloads(&store.world, streaming, &mut self.zoned);
            // It may change while the level plays.
            let config = engine_state::settings::global_config();
            let settings = self.levels.streaming_settings.get_or_insert_with(|| {
                Watch::new(config, pulsar_settings::project::streaming::OWNER)
            });
            if settings.take() {
                follow_scenery_distance(streaming);
            }
            streaming.follow_layers(&store.world);
            streaming.follow_frames(&store.world, step);
            streaming.follow_bodies(&store.world);
            let settled = streaming.is_settled(&wanted);
            let far_settled = streaming.follow_far(&store.world);
            // Or there is nothing to do but wait for the disk.
            if far_settled && (settled || !self.levels.blocking && streaming.is_reading()) {
                self.saves.follow(&store.world);
                streaming.follow(&store.world);
                streaming.hold_bodies(&store.world);
                sources::tell_areas(&store.world, |id| streaming.area(id));
                // What came in while the level started.
                let changes = streaming.changes();
                events::tell(&store.world, self.component_runtime.scope_mut(), &changes);
                return;
            }
            wanted
        };
        let Some(streaming) = &mut self.levels.streaming else {
            return;
        };
        let mut store = self.scene_store.write_in_turn();
        let world = &mut store.world;
        let budget = if self.levels.blocking {
            Duration::MAX
        } else {
            STREAMING_BUDGET
        };
        self.saves.around_streaming(
            world,
            streaming,
            |world, streaming| {
                streaming.secure_bodies(world);
                streaming.step(world, &wanted, budget);
            },
            |_, streaming, id| streaming.is_streamed_out(id),
            |streaming, id| streaming.has_come_back_changed(id),
        );
        self.saves.follow_unloads(world, streaming, &mut self.zoned);
        streaming.hold_bodies(world);
        sources::tell_areas(world, |id| streaming.area(id));
        let changes = streaming.changes();
        events::tell(world, self.component_runtime.scope_mut(), &changes);
    }

    /// The object `stable_id` of the level, which stays in the world from now
    /// on wherever the players are: it is not only scenery any more.
    pub(crate) fn keep_from_streaming(&mut self, world: &mut World, stable_id: &str) {
        if let Some(streaming) = &mut self.levels.streaming {
            // Before it brings something in that is in another zone.
            self.saves.follow_unloads(world, streaming, &mut self.zoned);
            streaming.keep(world, stable_id);
        }
    }

    /// The server has an object `stable_id`, which is the level's or takes its
    /// place: whatever is in the world under that name from now on stays there.
    pub(crate) fn mirror_from_streaming(&mut self, world: &mut World, stable_id: &str) {
        if let Some(streaming) = &mut self.levels.streaming {
            streaming.give_way(world, stable_id);
            streaming.keep(world, stable_id);
        }
    }

    /// What play changed in the scenery of the level, for the players
    /// ([`LevelStreaming::share`]).
    pub(crate) fn share_scenery(
        &mut self,
        anew: bool,
        most: usize,
        is_told_of: &dyn Fn(&str) -> bool,
    ) -> Vec<Shared> {
        let Some(streaming) = &mut self.levels.streaming else {
            return Vec::new();
        };
        let store = self.scene_store.read_traced();
        self.saves
            .follow_unloads(&store.world, streaming, &mut self.zoned);
        streaming.share(&store.world, anew, most, is_told_of)
    }

    /// The scenery with the object `unit` is as `now` on the server; `None`: as
    /// the level has it. `false`: not yet ([`LevelStreaming::hear_shared`]).
    pub(crate) fn mirror_scenery(
        &mut self,
        unit: &str,
        now: Option<&UnitNow>,
    ) -> Result<bool, String> {
        let Some(streaming) = &mut self.levels.streaming else {
            return Err("the level here does not stream".to_owned());
        };
        let mut store = self.scene_store.write_in_turn();
        streaming.hear_shared(&mut store.world, unit, now)
    }

    /// The server destroyed the object `stable_id` of the level, which is not
    /// here, or not any more.
    pub(crate) fn destroyed_elsewhere(&mut self, world: &World, stable_id: &str) {
        if let Some(streaming) = &mut self.levels.streaming {
            streaming.destroy(world, stable_id);
        }
    }

    /// Show what the level's displays ask for now, and take the rest out: the
    /// tick does it, so a sublevel never changes under a tick or a load.
    pub(in crate::tick) fn sync_sublevels(&mut self) {
        if !self.levels.active
            || !sublevel_display::needs_level_instance_sync(&self.scene_store.read_traced().world)
        {
            return;
        }
        profiling::profile_scope!("TickLoop::sync_sublevels");
        let mut store = self.scene_store.write_in_turn();
        let blocking = self.levels.blocking;
        self.saves.around_streaming(
            &mut store.world,
            &mut (),
            |world, ()| {
                if blocking {
                    sublevel_display::sync_level_instances(world);
                    resolve_level_assets(world);
                } else {
                    sublevel_display::sync_level_instances_deferred(world);
                }
            },
            |world, (), id| sublevels::is_hidden(world, id),
            |(), _| false,
        );
    }

    /// Whether this loop says when sublevels come and go, and not the renderer
    /// that draws its world.
    pub(in crate::tick) fn pace_sublevels(&self, paced: bool) {
        sublevel_display::set_game_paced(&self.scene_store.read_traced().world, paced);
    }

    /// The streaming of a level that is about to begin.
    pub(super) fn streaming_of(&self, cells: StreamedCells) -> LevelStreaming {
        let mut streaming = LevelStreaming::new(cells);
        // Before the surroundings come in, which are not to bring in more.
        follow_scenery_distance(&mut streaming);
        // What players share is kept in the world one by one
        // (`Self::keep_from_streaming`), and a kept world asks for what is out.
        streaming.let_changed_leave();
        streaming.leave_with_scripts(StreamedScripts::new(self.scripts.clone()));
        let scripts = self.scripts.clone();
        streaming.ask_what_is_held(move |world| {
            let driver = scripts.as_ref().map(|driver| driver.lock());
            driver.map_or_else(HashSet::new, |driver| {
                let driver = driver.unwrap_or_else(|poisoned| poisoned.into_inner());
                driver.held_entities(world)
            })
        });
        streaming
    }

    /// The cells of the level in the world; `None` when it does not stream.
    pub fn level_streaming(&self) -> Option<&LevelStreaming> {
        self.levels.streaming.as_ref()
    }
}
