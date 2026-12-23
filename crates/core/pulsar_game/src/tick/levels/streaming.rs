//! The cells of a streaming level, in and out of the world around the viewer.
//! See the parent module and `engine_backend::scene::level_streaming`.

use std::time::Duration;

use engine_backend::scene::hierarchy_transform::world_transform_of;
use engine_backend::scene::level_streaming::LevelStreaming;
use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::{resolve_level_assets, sublevel_display};
use pulsar_scenedb::World;

use super::{Incoming, STREAMING_BUDGET};
use crate::save::sublevels;
use crate::tick::TickLoop;
use crate::view_target::ViewTargets;

/// Where the level is seen from: the viewer, and the player's view target.
pub(in crate::tick) fn viewed_from(world: &World, targets: &ViewTargets) -> Vec<[f64; 3]> {
    let mut sources = vec![world.asset_focus()];
    sources.extend(
        targets
            .local()
            .and_then(|target| world_transform_of(world, target))
            .map(|transform| transform.position),
    );
    sources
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
        let mut store = self.scene_store.write_traced();
        // Until this level's first frame is drawn the viewer is where it
        // starts, not where the last level's camera was.
        store.world.set_asset_focus(sources[0]);
        streaming.step(&mut store.world, &sources, budget)
    }

    /// Bring the level's cells near the viewer and the player's view target in
    /// and take the others out.
    pub(in crate::tick) fn stream_level(&mut self) {
        // TEST ONLY (streaming check)
        let began = std::time::Instant::now();
        self.stream_level_now();
        if crate::streaming_check::active() {
            use engine_backend::scene::SceneWorldExt as _;
            let took = began.elapsed();
            let store = self.scene_store.read_traced();
            let world = &store.world;
            let streaming = self.levels.streaming.as_ref();
            let cells = streaming.map(|s| (s.cells(), s.nearest_missing(world.asset_focus())));
            let objects =
                crate::streaming_check::wants_count().then(|| world.descendants_of(None).len());
            crate::streaming_check::tick(took, cells, world.asset_work_pending(), objects);
        }
    }

    fn stream_level_now(&mut self) {
        let Some(streaming) = &mut self.levels.streaming else {
            return;
        };
        profiling::profile_scope!("TickLoop::stream_level");
        let sources = {
            // Most ticks change nothing: the renderer reads on meanwhile.
            let store = self.scene_store.read_traced();
            let sources = viewed_from(&store.world, &self.view_targets);
            if streaming.is_settled(&sources) {
                self.saves.follow(&store.world);
                return;
            }
            sources
        };
        let mut store = self.scene_store.write_traced();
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
                streaming.step(world, &sources, budget);
            },
            |_, streaming, id| streaming.is_streamed_out(id),
        );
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
        let mut store = self.scene_store.write_traced();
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
        );
    }

    /// Whether this loop says when sublevels come and go, and not the renderer
    /// that draws its world.
    pub(in crate::tick) fn pace_sublevels(&self, paced: bool) {
        sublevel_display::set_game_paced(&self.scene_store.read_traced().world, paced);
    }

    /// The cells of the level in the world; `None` when it does not stream.
    pub fn level_streaming(&self) -> Option<&LevelStreaming> {
        self.levels.streaming.as_ref()
    }
}
