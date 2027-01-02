//! The stages of a level load, one after the other: prepared on a worker,
//! hydrated within the tick's budget, a saved game's values restored, the
//! cells around the start brought in, its assets waited for behind a loading
//! screen, and begun. See the parent module.

use std::sync::mpsc::{Receiver, TryRecvError};
use std::sync::Arc;
use std::time::Duration;

use engine_backend::scene::frames::frame_time;
use engine_backend::scene::level_streaming::{layers, missed, StreamingSettings};
use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::{HydrationProgress, LevelHydration};
use pulsar_scene_model::camera_cuts;
use pulsar_solids::absent;

use super::loading::AssetWait;
use super::{level_name, prepare, Incoming, Prepared, Request, Shape, Stage, HYDRATION_BUDGET};
use crate::game_control::LevelEvent;
use crate::save::restore::Restore;
use crate::save::sublevels;
use crate::tick::TickLoop;
use crate::zones::map::FIRST;

/// What the tick does after a stage took its turn.
enum Turn {
    /// On to the stage that is set now.
    Next,
    /// Nothing more this tick, and gameplay runs.
    Play,
    /// Nothing more this tick, and gameplay waits: the level is partly in the
    /// world.
    Hold,
}

impl TickLoop {
    /// Advance the level requests at a tick boundary. `true` while a level is
    /// partly in the world: the tick must run nothing of gameplay.
    pub(in crate::tick) fn advance_level_flow(&mut self) -> bool {
        let holds = self.advance_stages();
        self.tell_load_progress();
        holds
    }

    fn advance_stages(&mut self) -> bool {
        loop {
            let turn = match std::mem::take(&mut self.levels.stage) {
                Stage::Idle => self.start_requested(),
                Stage::Preparing { request, result } => self.receive_prepared(request, result),
                Stage::Hydrating {
                    incoming,
                    hydration,
                } => self.hydrate(incoming, hydration),
                Stage::Restoring { incoming, restore } => self.restore(incoming, restore),
                Stage::Surroundings { incoming } => self.surroundings(incoming),
                Stage::Assets { incoming, wait } => self.wait_for_assets(incoming, wait),
            };
            match turn {
                Turn::Next => {}
                // A blocking load goes on until nothing is asked for.
                Turn::Play if self.levels.blocking && self.level_load_pending() => {}
                Turn::Hold if self.levels.blocking => {}
                Turn::Play => return false,
                Turn::Hold => return true,
            }
        }
    }

    fn start_requested(&mut self) -> Turn {
        let wait = match &self.levels.requested {
            // The save asked for may be the one being written.
            Some(Request::SavedGame(_, _)) => self.saves.busy(),
            Some(Request::Level(_)) => self
                .requested_level()
                .is_some_and(|level| self.is_leaving(&level)),
            Some(Request::KeptWorld(_)) | None => false,
        };
        if wait {
            if !self.levels.blocking {
                return Turn::Play;
            }
            self.poll_save_jobs(true);
        }
        let level = self.requested_level();
        match self.levels.requested.take() {
            Some(request) => {
                self.levels.loading.begin(level.unwrap_or_default());
                // When it fails at once, a newer request may be waiting.
                self.start_preparing(request);
                Turn::Next
            }
            None => Turn::Play,
        }
    }

    fn receive_prepared(
        &mut self,
        request: Request,
        result: Receiver<Result<Prepared, String>>,
    ) -> Turn {
        // A newer request replaces this one: its result is dropped.
        if self.levels.requested.is_some() {
            return Turn::Next;
        }
        let received = if self.levels.blocking {
            result.recv().map_err(|_| TryRecvError::Disconnected)
        } else {
            result.try_recv()
        };
        match received {
            Ok(Ok(prepared)) => self.commit_level(prepared),
            Ok(Err(error)) => self.request_failed(request, error),
            Err(TryRecvError::Disconnected) => {
                self.request_failed(request, "the loader thread ended without a result".into())
            }
            Err(TryRecvError::Empty) => {
                self.levels.stage = Stage::Preparing { request, result };
                return Turn::Play;
            }
        }
        Turn::Next
    }

    fn hydrate(&mut self, mut incoming: Incoming, mut hydration: Box<LevelHydration>) -> Turn {
        let budget = self.hydration_budget();
        let stepped = hydration.step(&mut self.scene_store.write_in_turn().world, budget);
        match stepped {
            Ok(HydrationProgress::More) => {
                self.levels.loading.hydrated(hydration.fraction());
                self.levels.stage = Stage::Hydrating {
                    incoming,
                    hydration,
                };
                return Turn::Hold;
            }
            Ok(HydrationProgress::Done(extras)) => {
                incoming.editor_camera = extras.editor_camera;
                if let Some(saved) = &incoming.saved {
                    let world = &mut self.scene_store.write_traced().world;
                    if let Some(streaming) = &mut self.levels.streaming {
                        if !streaming.bring_what_is_kept(world, budget) {
                            // The next step finds the hydration done and goes on
                            // here.
                            self.levels.stage = Stage::Hydrating {
                                incoming,
                                hydration,
                            };
                            return Turn::Hold;
                        }
                    }
                    sublevels::show(world, &saved.sublevels);
                    let restore = Restore::begin(world, Arc::clone(&saved.save), false);
                    self.levels.stage = Stage::Restoring { incoming, restore };
                    return Turn::Hold;
                }
                return self.surroundings(incoming);
            }
            Err(error) => {
                self.levels.streaming = None;
                // The old level is gone already (what validation cannot see
                // failed): the game runs with what loaded.
                let error = error.to_string();
                if let Some(game) = incoming.saved.take().and_then(|saved| saved.game) {
                    self.game_not_loaded(game.slot, error.clone());
                }
                self.level_failed(incoming.level.clone(), error);
            }
        }
        self.finish_level(incoming);
        Turn::Play
    }

    fn restore(&mut self, incoming: Incoming, mut restore: Restore) -> Turn {
        let budget = self.hydration_budget();
        let done = restore.step(&mut self.scene_store.write_in_turn().world, budget);
        self.not_restored(restore.take_problems());
        if done {
            self.logs_not_restored(restore.failed());
        }
        self.levels.stage = if done {
            Stage::Surroundings { incoming }
        } else {
            Stage::Restoring { incoming, restore }
        };
        Turn::Hold
    }

    fn surroundings(&mut self, incoming: Incoming) -> Turn {
        self.settle_frames();
        if self.stream_surroundings(&incoming) {
            self.levels.loading.hydrated(1.0);
            if self.levels.loading.is_shown_for_levels() && !self.levels.blocking {
                let wait = self.begin_asset_wait();
                self.levels.stage = Stage::Assets { incoming, wait };
                return Turn::Next;
            }
            self.finish_level(incoming);
            Turn::Play
        } else {
            self.levels.stage = Stage::Surroundings { incoming };
            Turn::Hold
        }
    }

    fn wait_for_assets(&mut self, incoming: Incoming, mut wait: AssetWait) -> Turn {
        if self.is_ready_to_begin(&mut wait) {
            self.finish_level(incoming);
            return Turn::Play;
        }
        self.levels.stage = Stage::Assets { incoming, wait };
        Turn::Hold
    }

    pub(super) fn hydration_budget(&self) -> Duration {
        if self.levels.blocking {
            return Duration::MAX;
        }
        #[cfg(test)]
        if self.levels.is_slow {
            return Duration::ZERO;
        }
        HYDRATION_BUDGET
    }

    fn start_preparing(&mut self, mut request: Request) {
        let Some(content) = self.content_for_levels() else {
            return self.request_failed(request, "no game content is installed".into());
        };
        if self.zoned.is_some() && self.levels.active {
            // Every zone would have to leave it at once, with what is on its
            // way between them.
            let error = "a world that is divided into zones stays in its level";
            return self.request_failed(request, error.into());
        }
        if let Request::Level(level) = &mut request {
            match level_name(content.root(), level) {
                Ok(name) => *level = name,
                Err(error) => return self.request_failed(request, error),
            }
        }
        let left = match &request {
            Request::Level(level) => self.left_level(level),
            Request::SavedGame(..) | Request::KeptWorld(_) => None,
        };
        let sources = self.levels.sources.clone();
        let saves = self.save_store();
        let shape = Shape {
            zone: self.zone_of_level(),
            classes_stay: self.net_role() == crate::net::NetRole::Client || self.zoned.is_some(),
        };
        let (send, result) = std::sync::mpsc::channel();
        if self.levels.blocking {
            let _ = send.send(prepare(&content, &request, left, &sources, saves, shape));
        } else {
            let wanted = request.clone();
            let spawned = editor_task_queue::spawn_thread(
                editor_task_queue::ThreadSpec::new(
                    "level-prepare",
                    editor_task_queue::ThreadRole::Io,
                )
                .owner("pulsar_game"),
                move || {
                    // Off the global pool: play goes on meanwhile, and the
                    // tick would wait behind a level's reads there. Nor on the
                    // background pool: the player waits for this level, and the
                    // level it leaves may be baking far squares there.
                    let prepared = editor_task_queue::pools::in_loading(|| {
                        prepare(&content, &wanted, left, &sources, saves, shape)
                    });
                    let _ = send.send(prepared);
                },
            );
            if let Err(error) = spawned {
                return self.request_failed(request, format!("no thread to load it: {error}"));
            }
        }
        self.levels.stage = Stage::Preparing { request, result };
    }

    fn commit_level(&mut self, prepared: Prepared) {
        profiling::profile_scope!("TickLoop::commit_level");
        let Prepared {
            level,
            saved,
            left,
            prepared,
            part,
            cells,
            layers,
            roles,
            pipeline,
            hash,
        } = prepared;
        self.take_zone_of_level(part);
        let editor_camera = prepared.editor_camera();
        let world_settings = prepared.world_settings().clone();
        let hydration = match prepared.begin_hydration() {
            Ok(hydration) => hydration,
            Err(error) => {
                let request = match saved.and_then(|saved| saved.game) {
                    Some(game) => Request::SavedGame(game.slot, None),
                    None => Request::Level(level),
                };
                return self.request_failed(request, error.to_string());
            }
        };
        if saved.as_ref().is_some_and(|saved| saved.game.is_some()) {
            self.leave_for_saved_game(left);
        } else {
            self.leave_for(&level);
        }
        if self.levels.active {
            self.end_level();
        }
        let kept = saved.as_ref().and_then(|saved| {
            let kept = saved.save.frames.clone()?;
            // In a level that is entered again they go on from where they were
            // left: the game's time did not stop.
            Some(match saved.game {
                Some(_) => kept,
                None => kept.from(frame_time(&self.scene_store.read_traced().world)),
            })
        });
        self.expect_frames(kept);
        if let Some(driver) = &self.scripts {
            driver
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .hold_level_roles();
        }
        if let Some(cells) = &cells {
            tracing::info!(
                cells = cells.len(),
                objects = cells.objects(),
                "The level streams"
            );
        }
        self.pace_sublevels(true);
        // A level that only has layers is all there, but for those that are off.
        if cells.is_some() && StreamingSettings::is_on(&world_settings) {
            // What is far has gone by the time it could be asked for.
            let world = &self.scene_store.read_traced().world;
            absent::set(world, &[absent::Area::EVERYWHERE]);
        }
        let of_save = saved.as_ref().map(|saved| &saved.save);
        let set = of_save.map_or_else(Default::default, |save| save.layers.clone());
        let zone = self.zone_of_level();
        if zone.is_some() {
            let mut store = self.scene_store.write_traced();
            pulsar_class::replication::share_out(&mut store.world);
        }
        {
            let world = &self.scene_store.read_traced().world;
            missed::listen(world, cells.is_some());
            layers::begin(world, &layers, &world_settings, set);
            if let Some((_, me)) = zone {
                let kept = of_save.map(|save| save.layers_shared.clone());
                layers::begin_shared(world, me == FIRST, kept.unwrap_or_default());
            }
        }
        self.levels.streaming = cells.map(|cells| self.streaming_of(cells));
        tracing::info!(pipeline = ?pipeline, "Level render pipeline selected");
        crate::level_pipeline::set_level_pipeline(pipeline);
        self.control.publish_level(LevelEvent::Begun {
            level: level.clone(),
        });
        self.levels.stage = Stage::Hydrating {
            incoming: Incoming {
                level,
                roles,
                editor_camera,
                saved,
                hash,
            },
            hydration: Box::new(hydration.taking_ids()),
        };
    }

    /// The level is whole: gameplay on it begins with this tick.
    fn finish_level(&mut self, incoming: Incoming) {
        let Incoming {
            level,
            roles,
            editor_camera,
            saved,
            hash,
        } = incoming;
        {
            let mut store = self.scene_store.write_in_turn();
            // A view that keeps its camera (one gameplay pushes) shows another
            // place from here on: nothing drawn before is its history.
            camera_cuts::cut(&mut store.world);
            if self.levels.blocking {
                // A blocking load has the whole level, sublevels and assets,
                // before its first tick.
                engine_backend::scene::sublevel_display::sync_level_instances(&mut store.world);
                engine_backend::scene::resolve_level_assets(&mut store.world);
            } else {
                // Displays of other levels are requested from workers, and the
                // ticks to come show them.
                engine_backend::scene::sublevel_display::sync_level_instances_deferred(
                    &mut store.world,
                );
            }
        }
        // The watch for moved static objects starts over: the load placed them.
        self.static_moves = None;
        // They were somewhere in the level before.
        self.head_view.clear();
        self.free_view.clear();
        for message in roles.diagnostics() {
            tracing::warn!("{message}");
        }
        self.set_world_roles(roles);
        self.levels.current = Some(level.clone());
        self.levels.hash = hash;
        self.levels.active = true;
        if let Some(driver) = &self.scripts {
            let mut driver = driver
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            driver.begin_level(level.clone());
            if let Some(saved) = &saved {
                let slot = saved.game.as_ref().map(|game| game.slot.clone());
                driver.begin_saved_level(slot, Arc::clone(&saved.save));
            }
        }
        self.follow_changes(saved.as_ref());
        tracing::info!(level = %level, "Level loaded");
        self.control.publish_level(LevelEvent::Loaded {
            level,
            editor_camera,
        });
    }
}
