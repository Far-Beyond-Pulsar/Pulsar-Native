//! What is shown and told while a level is on its way: how much of it is
//! loaded, the loading screen over the world, and the wait behind that screen
//! for the level's assets and for the window to show them.
//!
//! The screen is a request to whoever draws the world's interface
//! (`presentation::Presentation::show_loading`); the widgets of the game
//! instance draw over it, so a game brings its own by giving the game instance
//! a widget. A game hears of the progress through the game instance
//! (`on_loading_progress`) and reads it with `game::load_progress`.
//!
//! Without a level in the world the screen shows from the request on. With one,
//! that level is played until the new one is read, and the screen shows from
//! then on.
//!
//! How others do it: one engine leaves the picture to a loading screen the game
//! sets up and blocks on the level's streaming before play; another gives the
//! load's progress and lets the game draw a bar from it. Here both are there
//! without the game doing anything.

use std::time::Duration;

use engine_backend::scene::lock::SceneLockExt as _;
use engine_backend::scene::sublevel_display;
use pulsar_world_registry::pulsar_scene_model::presentation::{
    self, LoadingScreen, LoadingScreenShown,
};

use super::Stage;
use crate::clock::Instant;
use crate::tick::TickLoop;

/// How much of the progress is the level itself, when its assets are waited
/// for too. A guess: nobody knows what a level needs before it is there.
const LEVEL_SHARE: f32 = 0.5;

/// The longest a level that is whole waits for its assets. What is missing by
/// then appears as it arrives.
const ASSET_WAIT: Duration = Duration::from_secs(30);

/// A render loop that has not taken in assets for this long draws nothing (its
/// window is minimized): the tick does it instead.
const RENDER_LOOP_IDLE: Duration = Duration::from_millis(500);

/// The longest the picture of a level that has its assets is waited for, once
/// there is one. Content that never stops settling must not hold the game.
const SETTLE_WAIT: Duration = Duration::from_secs(5);

/// How many frames in a row need nothing more before a level begins. What a
/// frame asks the renderer for comes back a frame or two later.
const SETTLED_FRAMES: u64 = 3;

/// The smallest step of progress a game is told of.
const STEP: f32 = 0.01;

/// See the module doc.
#[derive(Default)]
pub(in crate::tick) struct Loading {
    /// Whether levels load behind the loading screen.
    behind_screen: bool,
    /// The level asked for last; empty for a saved game that cannot be read.
    level: String,
    /// How much of it is loaded. It never goes back within one load.
    progress: f32,
    /// What the game was told last, while it was not told of the end.
    told: Option<(String, f32)>,
    screen: Option<LoadingScreenShown>,
}

impl Loading {
    pub(super) fn begin(&mut self, level: String) {
        self.level = level;
        self.progress = 0.0;
    }

    pub(super) fn is_shown_for_levels(&self) -> bool {
        self.behind_screen
    }

    /// `part` of the level is in the world.
    pub(super) fn hydrated(&mut self, part: f32) {
        let share = if self.behind_screen { LEVEL_SHARE } else { 1.0 };
        self.reached(part * share);
    }

    fn reached(&mut self, progress: f32) {
        self.progress = self.progress.max(progress.min(1.0));
    }

    /// The session ends, and what it shows with it.
    pub(in crate::tick) fn end(&mut self) {
        self.told = None;
        self.screen = None;
    }
}

/// The wait for the assets of a level that is whole.
pub(super) struct AssetWait {
    since: Instant,
    /// The pumps seen, and when the last one was.
    pumps: u64,
    pumped_at: Instant,
    /// The most assets that were missing at once.
    most: usize,
    are_in: bool,
    picture: PictureWait,
}

/// The wait for a picture of the level.
struct PictureWait {
    /// The last frame seen, and when it came.
    frame: u64,
    came_at: Instant,
    /// The last frame that was not whole.
    unsettled: u64,
    /// When there was a picture of a level with its assets.
    since: Option<Instant>,
}

impl TickLoop {
    /// Whether levels that load across ticks do so behind a loading screen,
    /// and gameplay on them begins once their assets are there too. For a host
    /// that draws; the project decides (`loading_screen` in
    /// `Pulsar/project.json`).
    pub fn set_loading_screen(&mut self, shown: bool) {
        self.levels.loading.behind_screen = shown;
    }

    /// How much of the level on its way is loaded, 0 to 1; `None` while there
    /// is none.
    pub fn level_load_progress(&self) -> Option<f32> {
        if !self.level_load_pending() {
            return None;
        }
        Some(match self.levels.stage {
            // The one asked for has not begun.
            Stage::Idle => 0.0,
            _ => self.levels.loading.progress,
        })
    }

    pub(super) fn begin_asset_wait(&mut self) -> AssetWait {
        let now = Instant::now();
        let (pumps, _) = engine_backend::scene::asset_pumps(&self.scene_store.read_traced().world);
        AssetWait {
            since: now,
            pumps,
            pumped_at: now,
            most: 0,
            are_in: false,
            picture: {
                let frame = self.control.picture().map_or(0, |picture| picture.frames);
                PictureWait {
                    frame,
                    came_at: now,
                    unsettled: frame,
                    since: None,
                }
            },
        }
    }

    /// Whether the level can be played: it has its assets and the window shows
    /// it, or it waited for them long enough.
    pub(super) fn is_ready_to_begin(&mut self, wait: &mut AssetWait) -> bool {
        wait.are_in = wait.are_in || self.assets_are_in(wait);
        let is_shown = self.is_shown(&mut wait.picture, wait.are_in);
        wait.are_in && is_shown
    }

    /// Whether the window shows the level whole. A render pipeline that is
    /// building is waited for however long it takes, for until then the player
    /// sees nothing, and it always ends.
    fn is_shown(&self, wait: &mut PictureWait, assets_are_in: bool) -> bool {
        let Some(picture) = self.control.picture() else {
            return true;
        };
        if picture.frames != wait.frame {
            wait.frame = picture.frames;
            wait.came_at = Instant::now();
        }
        if picture.is_building || picture.is_settling || !assets_are_in {
            wait.unsettled = picture.frames;
        }
        if picture.is_building || !assets_are_in {
            wait.since = None;
            return false;
        }
        let since = *wait.since.get_or_insert_with(Instant::now);
        picture.frames >= wait.unsettled + SETTLED_FRAMES
            || since.elapsed() >= SETTLE_WAIT
            // The window is minimized.
            || wait.came_at.elapsed() >= RENDER_LOOP_IDLE
    }

    /// Whether the level has its assets, or waited for them long enough.
    fn assets_are_in(&mut self, wait: &mut AssetWait) -> bool {
        // The levels shown within this one bring assets of their own.
        if sublevel_display::needs_level_instance_sync(&self.scene_store.read_traced().world) {
            let world = &mut self.scene_store.write_in_turn().world;
            sublevel_display::sync_level_instances_deferred(world);
        }
        let (has_work, is_uploading, (pumps, missing)) = {
            let world = &self.scene_store.read_traced().world;
            (
                world.asset_work_pending(),
                world.texture_uploads_pending(),
                engine_backend::scene::asset_pumps(world),
            )
        };
        if !has_work {
            return true;
        }
        if wait.since.elapsed() >= ASSET_WAIT {
            tracing::warn!(
                missing,
                "The level begins without all of its assets; they appear as they arrive"
            );
            return true;
        }
        if pumps != wait.pumps {
            wait.pumps = pumps;
            wait.pumped_at = Instant::now();
            wait.most = wait.most.max(missing);
            // What is left can be the last level's assets on their way out.
            if missing == 0 && !is_uploading {
                return true;
            }
            let part = 1.0 - missing as f32 / wait.most.max(1) as f32;
            let progress = LEVEL_SHARE + (1.0 - LEVEL_SHARE) * part;
            self.levels.loading.reached(progress);
        } else if wait.pumped_at.elapsed() >= RENDER_LOOP_IDLE {
            engine_backend::scene::pump_assets(&self.scene_store);
        }
        false
    }

    /// Bring the loading screen, the progress scripts read and what the game
    /// instance hears up to date with the level flow. A blocking load has
    /// nobody to show it to.
    pub(super) fn tell_load_progress(&mut self) {
        let progress = self.level_load_progress().filter(|_| !self.levels.blocking);
        self.control.set_load_progress(progress);
        self.show_loading_screen(progress);
        self.tell_game_of_progress(progress);
    }

    fn show_loading_screen(&mut self, progress: Option<f32>) {
        let is_covered = match self.levels.stage {
            Stage::Idle | Stage::Preparing { .. } => !self.levels.active,
            _ => true,
        };
        let shown = progress.filter(|_| is_covered && self.levels.loading.behind_screen);
        let Some(progress) = shown else {
            self.levels.loading.screen = None;
            return;
        };
        let over = match &self.scripts {
            Some(driver) => driver
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .game_instance_objects(&self.scene_store.read_traced().world)
                .into_iter()
                .collect(),
            None => Vec::new(),
        };
        let mut screen = LoadingScreen { progress, over };
        // The same objects are the same screen, in whatever order they come.
        screen.over.sort_unstable_by_key(|object| object.bits());
        if let Some(shown) = &self.levels.loading.screen {
            shown.set(screen);
            return;
        }
        let found = presentation::get(&self.scene_store.read_traced().world);
        let presentation =
            found.unwrap_or_else(|| presentation::of(&mut self.scene_store.write_traced().world));
        self.levels.loading.screen = Some(presentation.show_loading(screen));
    }

    fn tell_game_of_progress(&mut self, progress: Option<f32>) {
        let loading = &mut self.levels.loading;
        let tell = match (&loading.told, progress) {
            (None, None) => return,
            // The end, also of a level that could not be loaded.
            (Some((level, _)), None) => (level.clone(), 1.0),
            (Some((level, told)), Some(now))
                if *level == loading.level && (now - told).abs() < STEP =>
            {
                return
            }
            (_, Some(now)) => (loading.level.clone(), now),
        };
        loading.told = progress.is_some().then(|| tell.clone());
        let Some(driver) = &self.scripts else {
            return;
        };
        let mut driver = driver
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if driver.game_instance().is_none() {
            return;
        }
        let world = &mut self.scene_store.write_in_turn().world;
        let report = driver.tell_loading_progress(world, &tell.0, tell.1);
        self.script_stats.absorb(&report);
        if self.collect_problems && report.has_problems() {
            self.script_problems.extend(driver.problems(&report));
        }
    }
}

#[cfg(test)]
mod tests;
