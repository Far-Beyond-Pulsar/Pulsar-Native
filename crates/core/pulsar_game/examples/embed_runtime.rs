//! The smallest program that runs a Pulsar game inside itself: it owns the
//! loop and calls the runtime, where a packaged game lets
//! [`standalone::run`](pulsar_game::standalone::run) own both. It has no window
//! and draws nothing.
//!
//! ```text
//! cargo run -p pulsar_game --example embed_runtime -- <project folder> [frames]
//! ```
//!
//! What the host owns, in the order it happens:
//!
//! 1. **The process.** The host installs the content (one project for each
//!    process) and prepares the engine on it: settings, plugins, assets. Do
//!    this once, before any game.
//! 2. **The game.** The host makes a [`TickLoop`], which owns the world, the
//!    scripts and what runs on them. Start it once.
//! 3. **The frames.** Nothing runs unless the host calls
//!    [`TickLoop::tick_once`]. The host therefore decides how often, and on
//!    which thread. Between two calls it may read and change the world.
//! 4. **The end.** The host calls [`TickLoop::end_session`] before it drops the
//!    loop: components and scripts hear that they end while the world is still
//!    there, and saves that are being written are finished. Dropping the loop
//!    without it skips all of that.

#![expect(
    clippy::print_stdout,
    reason = "an example run from a terminal: what it prints is its report"
)]

use std::path::Path;

use pulsar_game::standalone::{self, LaunchOptions};
use pulsar_game::tick::TickLoop;
use pulsar_game::TickMode;
use pulsar_world_registry::SessionKind;

/// Run the project at `project` for `frames` ticks of a 60th of a second, or
/// until the game quits. Returns how many ticks ran.
pub fn host(project: &Path, frames: u64) -> Result<u64, String> {
    // 1. The process.
    let content = standalone::install_content(&LaunchOptions {
        content: Some(project.to_path_buf()),
        ..Default::default()
    })?;
    standalone::prepare_engine(&content)?;

    // 2. The game, with one thread for its background tasks.
    let dt = standalone::HEADLESS_STEP;
    let mut game = TickLoop::new(TickMode::Fixed { dt }, 1);
    game.set_session_kind(SessionKind::Headless);
    game.enable_project_scripting()?;
    standalone::start_game(&mut game, &content);
    // The first level is in the world before the first tick.
    game.process_level_requests()?;

    // 3. The frames.
    let control = game.control();
    let mut ran = 0;
    while ran < frames && !control.quit_requested() {
        game.tick_once();
        // What plugins added to the scene (a voxel terrain's solids), which
        // a renderer would step before it draws.
        engine_backend::scene::step_subsystems(&mut game.scene_store.write());
        ran += 1;
    }

    // 4. The end.
    game.end_session();
    Ok(ran)
}

fn main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let project = args
        .next()
        .ok_or("usage: embed_runtime <project> [frames]")?;
    let frames = match args.next() {
        Some(frames) => frames.parse().map_err(|_| "frames is a number")?,
        None => 60,
    };
    let _log = pulsar_game::log::start();
    let ran = host(Path::new(&project), frames)?;
    println!("ran {ran} frames");
    Ok(())
}
