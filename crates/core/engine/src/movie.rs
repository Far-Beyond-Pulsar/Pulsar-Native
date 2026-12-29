//! The movie render process (`--render-movie <job.json>`). The editor starts
//! its own program again for a render, so that rendering compiles nothing: the
//! plugins are linked into it (`link-plugins`) and the project's scripts run
//! in the script VM. A project's native `src/` code is not part of it.
//!
//! The project is named by `PULSAR_PROJECT_ROOT` and the working folder, as
//! for a game run from the editor.

/// Whether this process was started to render.
pub fn requested() -> bool {
    std::env::args_os().any(|arg| arg == "--render-movie")
}

/// Render, and return the exit code.
pub fn run() -> i32 {
    pulsar_game::standalone::run(|game| game.enable_project_scripting().map(|_| ()))
}
