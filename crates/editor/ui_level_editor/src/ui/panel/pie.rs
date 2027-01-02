//! Play-In-Editor build orchestration.
//!
//! `begin_pie`/`end_pie` are the shared entry points for both the `PlayScene`
//! action handler and the toolbar's Play button
//! (`toolbar::playback_controls`); the rest of this module is the dylib build
//! pipeline they drive (scaffolding regeneration, source-staleness fastpath,
//! crate-name probing). Re-exported at the `panel` level so existing
//! `crate::ui::panel::begin_pie` paths keep compiling.

use engine_backend::scene::level_streaming::{layers, StreamingSettings};
use engine_backend::scene::lock::SceneLockExt as _;
use engine_state::build_config::TargetPlatform;
use gpui::{App, Window};
use pulsar_platforms::{Requirement, TargetContext};
use rust_i18n::t;
use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use ui::{notification::Notification, ContextModal as _};

use crate::scene_edit::LevelEditorCameraState;
use crate::state::{LevelEditorState, PieStartRequest};

// ── Play In Editor build helpers ───────────────────────────────

/// Enter play mode and kick off the Play-In-Editor build. The game's free
/// camera starts at `view`, the editor camera.
///
/// Free function (not a panel method) so BOTH the `PlayScene` action handler and
/// the toolbar's Play button (through a `PlaybackCommand`) can share one
/// code path — they previously diverged, and only the action handler had PiE.
pub(crate) fn begin_pie(
    shared_state: Arc<parking_lot::RwLock<LevelEditorState>>,
    view: Option<LevelEditorCameraState>,
    window: &mut Window,
    cx: &mut App,
) {
    if shared_state.read().scene.collab.is_some() {
        window.push_notification(
            Notification::error(t!("Notification.Title.PlayInEditor").to_string())
                .message("Leave the shared session before playing: a local game would change the level for everyone."),
            cx,
        );
        return;
    }
    // A game that runs in a window of its own: Stop it first.
    if engine_state::playback::playback().get().game_running {
        window.push_notification(
            Notification::info(t!("Notification.Title.PlayInEditor").to_string())
                .message(t!("Notification.Message.GameStillRunning").to_string()),
            cx,
        );
        return;
    }
    let running_here = {
        let state = shared_state.read();
        let pie = &state.play.pie;
        if pie.choosing {
            return;
        }
        pie.active || pie.building
    };
    if let Some(root) = engine_state::get_project_path().map(std::path::PathBuf::from) {
        // A multiplayer Play is several games, so it runs outside the editor
        // whatever the project is made of.
        let in_session = engine_state::playback::playback().get().multiplayer.mode
            != engine_state::playback::MultiplayerMode::Standalone;
        if !running_here && in_session {
            play_in_own_window(shared_state, root, view, window, cx);
            return;
        }
        // An editor built on shared libraries cannot load a project's code
        // (#2663), so such a project runs as a game of its own. The whole
        // project is searched for code, which this thread must not wait for.
        if !running_here && plugin_editor_api::SHARED_DYLIBS {
            let choice = {
                let mut state = shared_state.write();
                if state.scene.refuses_play() {
                    return;
                }
                state.play.pie.choose_window()
            };
            let project = root.clone();
            let has_code = cx
                .background_executor()
                .spawn(async move { pulsar_project::has_code(&project) });
            window
                .spawn(cx, async move |cx| {
                    let has_code = has_code.await;
                    let _ = cx.update(|window, cx| {
                        // Stopped in between.
                        if !shared_state.write().play.pie.window_chosen(choice) {
                            return;
                        }
                        if has_code {
                            play_in_own_window(shared_state, root, view, window, cx);
                        } else {
                            play_in_editor(shared_state, view, window, cx);
                        }
                    });
                })
                .detach();
            return;
        }
    }
    play_in_editor(shared_state, view, window, cx);
}

/// Play the project inside this editor.
fn play_in_editor(
    shared_state: Arc<parking_lot::RwLock<LevelEditorState>>,
    view: Option<LevelEditorCameraState>,
    window: &mut Window,
    cx: &mut App,
) {
    // Hooks lock the scene, so run them outside the state lock.
    let edited = {
        let mut state = shared_state.write();
        if state.scene.refuses_play() {
            return;
        }
        state
            .scene
            .is_edit_mode()
            .then(|| state.scene.shared_scene())
    };
    if let Some(scene) = edited {
        crate::extend::run_play_hooks(&scene);
    }
    // Whether the world is the editor's own until the build task changes it.
    let is_first = {
        // Recheck under the lock used for the snapshot after the hooks ran.
        let mut state = shared_state.write();
        if state.scene.refuses_play() {
            return;
        }
        let is_first = !state.scene.has_play_snapshot();
        enter_play(&mut state);
        is_first
    };

    let Some(root) = engine_state::get_project_path().map(std::path::PathBuf::from) else {
        window.push_notification(
            Notification::error(t!("Notification.Title.PlayInEditor").to_string())
                .message(t!("Notification.Message.NoProjectOpenForPlay").to_string()),
            cx,
        );
        return;
    };

    tracing::info!(project = %root.display(), "PiE: starting build for Play");

    // Reflect unsaved edits: the build task writes the live SceneDb to a temp
    // level file first (off the UI thread: the class scan, serialization and
    // write all take time).
    let scene_path = root.join("target").join("pie").join("play.level");
    let (play_scene, play_settings, level_name) = {
        let state = shared_state.read();
        (
            state.scene.shared_scene(),
            state.scene.world_settings.clone(),
            state
                .scene
                .current_scene
                .as_deref()
                .and_then(|level| project_relative(&root, level)),
        )
    };

    // Native hot reload: pressing Play while a game runs rebuilds
    // and swaps the library WITHOUT dropping the world — the viewport stops
    // the old host only once the new build is in hand.
    let (reload, game_had_world, loaded_artifact, generation) = {
        let mut st = shared_state.write();
        st.play.pie.building = true;
        st.play.pie.stop_requested = false;
        st.play.pie.last_error = None;
        st.play.pie.draw_failed = false;
        st.play.pie.pending_start = None;
        // This Play's session; a Stop or another Play before the build
        // finishes retires it (see the completion below).
        st.play.pie.build_generation = st.play.pie.build_generation.wrapping_add(1);
        (
            st.play.pie.active,
            st.play.pie.game_had_world,
            st.play.pie.loaded_artifact.clone(),
            st.play.pie.build_generation,
        )
    };
    if !reload {
        // A new session: the problems panel forgets the last one's.
        shared_state.write().play.pie.problems.clear();
        pulsar_events::publish_script_problems_cleared();
    }

    if reload {
        tracing::info!("PiE: game already running — this Play is a NATIVE HOT RELOAD");
    }

    window.push_notification(
        Notification::info(t!("Notification.Title.PlayInEditor").to_string())
            .message(t!("Notification.Message.BuildingGame").to_string()),
        cx,
    );

    // What the build finds missing is offered for install here, on the UI thread.
    let (missing_tx, missing_rx) = smol::channel::bounded::<Vec<Requirement>>(1);
    window
        .spawn(cx, async move |cx| {
            let Ok(missing) = missing_rx.recv().await else {
                return;
            };
            let Some(platform) = TargetPlatform::host() else {
                return;
            };
            let _ = cx.update(|window, cx| {
                let name = t!("Notification.Title.PlayInEditor").to_string();
                if let Some(build) = crate::play_build::play_build() {
                    build.show_missing_tools(platform, missing, name, window, cx);
                }
            });
        })
        .detach();

    let shared = shared_state;
    editor_task_queue::global().submit(
        editor_task_queue::TaskDescription::new(
            "Build game for Play In Editor",
            "Build",
            editor_task_queue::TaskDuration::Long,
        ),
        {
            // A build that panics or is cancelled is not left as running.
            let held = shared.clone();
            let release = editor_task_queue::OnDrop::new(move || {
                let mut st = held.write();
                if st.play.pie.build_generation == generation {
                    st.play.pie.building = false;
                }
            });
        move |task: editor_task_queue::TaskContext| {
            let _release = release;
            task.report_progress(0.02, "Preparing project build");
            task.set_phase("Writing the scene for Play");
            // Another Play before a Stop keeps the copy of the first.
            if is_first {
                super::autosave::keep_before_play(&shared, view.clone());
            }
            let written = if keeps_snapshot(game_had_world, &scene_path) {
                Ok(())
            } else {
                let world = crate::ui::save::world_for_play(&shared);
                smol::block_on(world).and_then(|()| {
                    let registry = crate::scene_edit::classes::project_registry();
                    let snapshot = {
                        let scene = play_scene.read_traced();
                        crate::scene_edit::level_io::snapshot_level(
                            &scene.world,
                            &registry,
                            view.clone(),
                            play_settings,
                        )
                    };
                    crate::scene_edit::level_io::write_level(snapshot, &scene_path)
                })
            };
            let result = written
                .map_err(|e| {
                    t!("Notification.Message.FailedToWriteScene", error => e).to_string()
                })
                .and_then(|()| {
                    build_pie_dylib(
                        &root,
                        &scene_path,
                        level_name.clone(),
                        view.clone(),
                        reload,
                        loaded_artifact.as_ref(),
                        &missing_tx,
                        &task,
                    )
                })
                .and_then(read_for_start)
                .map(|req| announce_reload(&shared, generation, req));
            let mut st = shared.write();
            // A Stop (or a later Play) while cargo ran retired this build:
            // the state now describes that newer session, not this one.
            let current = st.play.pie.build_generation == generation;
            if current {
                st.play.pie.building = false;
            }
            match result {
                Ok(req) => {
                    // Start the game only while it is still wanted. After a
                    // Stop the scene is back in edit mode (or about to be):
                    // a game loaded then would run against the live level,
                    // with no snapshot left for the next Stop to restore.
                    let wanted =
                        current && st.scene.is_play_mode() && !st.play.pie.stop_requested;
                    if wanted {
                        st.play.pie.pending_start = Some(req);
                    } else {
                        tracing::info!(
                            "PiE: build finished after Stop; discarding it instead of starting the game"
                        );
                    }
                    Ok(())
                }
                Err(error) => {
                    tracing::error!("PiE build failed: {error}");
                    if current {
                        st.play.pie.last_error = Some(error.clone());
                    }
                    Err(error)
                }
            }
        }
        },
    );
}

/// The arguments that start a game on the level written at `level`, known to
/// the project as `name`.
fn play_level_args(level: &Path, name: Option<String>) -> Vec<String> {
    let mut args = vec!["--play-level".to_owned(), level.display().to_string()];
    if let Some(name) = name {
        args.extend(["--play-level-name".to_owned(), name]);
    }
    args
}

/// Play a project whose code the editor cannot load: write the open level with
/// its unsaved edits, then build the game and run it on that level in a window
/// of its own. The editor stays in edit mode.
fn play_in_own_window(
    shared_state: Arc<parking_lot::RwLock<LevelEditorState>>,
    root: std::path::PathBuf,
    view: Option<LevelEditorCameraState>,
    window: &mut Window,
    cx: &mut App,
) {
    {
        // `refuses_play` tells the person why, so it writes.
        let mut state = shared_state.write();
        if state.scene.refuses_play() || !state.scene.is_edit_mode() {
            return;
        }
    }
    let scene = shared_state.read().scene.shared_scene();
    // Hooks lock the scene, so run them outside the state lock.
    crate::extend::run_play_hooks(&scene);
    // The game reads the project's files, and Play writes none of them.
    let unsaved = crate::extend::unsaved_edits(&scene);
    if !unsaved.is_empty() {
        window.push_notification(
            Notification::warning(t!("Notification.Title.PlayInEditor").to_string()).message(
                format!(
                    "The game has the last saved {}. Save the level to include your edits.",
                    unsaved.join(" and ")
                ),
            ),
            cx,
        );
    }
    let generation = shared_state.read().play.pie.build_generation;
    let (settings, level_name) = {
        let state = shared_state.read();
        (
            state.scene.world_settings.clone(),
            state
                .scene
                .current_scene
                .as_deref()
                .and_then(|level| project_relative(&root, level)),
        )
    };
    let why = match engine_state::playback::playback().get().multiplayer.mode {
        engine_state::playback::MultiplayerMode::Standalone => {
            t!("Notification.Message.PlayingInOwnWindow")
        }
        _ => t!("Notification.Message.PlayingSession"),
    };
    window.push_notification(
        Notification::info(t!("Notification.Title.PlayInEditor").to_string())
            .message(why.to_string()),
        cx,
    );

    let level = root.join("target").join("pie").join("play.level");
    let args = play_level_args(&level, level_name);
    let (written_tx, written_rx) = smol::channel::bounded::<Result<(), String>>(1);
    let shared = shared_state.clone();
    editor_task_queue::global().submit(
        editor_task_queue::TaskDescription::new(
            "Write the level for Play",
            "Build",
            editor_task_queue::TaskDuration::Short,
        ),
        move |_| {
            // A level still being opened is only partly in the world.
            while shared.read().scene.is_loading() {
                std::thread::sleep(std::time::Duration::from_millis(16));
            }
            let world = crate::ui::save::world_for_play(&shared);
            let written = smol::block_on(world).and_then(|()| {
                // Held until written, so that no region opens or closes in
                // between.
                let _saving = Arc::clone(&shared.read().scene.saving);
                let registry = crate::scene_edit::classes::project_registry();
                let snapshot = {
                    let scene = scene.read_traced();
                    let mut snapshot = crate::scene_edit::level_io::snapshot_level(
                        &scene.world,
                        &registry,
                        view,
                        settings,
                    );
                    // A split level's closed regions come from its files.
                    snapshot.copy_of = crate::scene_edit::split_files::files_of(&scene.world);
                    snapshot
                };
                crate::scene_edit::level_io::write_level(snapshot, &level)
            });
            let _ = written_tx.send_blocking(written.clone());
            written
        },
    );
    let stopped = shared_state;
    window
        .spawn(cx, async move |cx| {
            let Ok(written) = written_rx.recv().await else {
                return;
            };
            let _ = cx.update(|window, cx| match written {
                // Stopped while the level was written.
                _ if stopped.read().play.pie.build_generation != generation => {}
                Ok(()) => {
                    if let Some(build) = crate::play_build::play_build() {
                        build.run_for_play(args, window, cx);
                    }
                }
                Err(error) => window.push_notification(
                    Notification::error(t!("Notification.Title.PlayInEditor").to_string()).message(
                        t!("Notification.Message.FailedToWriteScene", error => error).to_string(),
                    ),
                    cx,
                ),
            });
        })
        .detach();
}

/// Put the editor in play mode for a Play.
fn enter_play(state: &mut LevelEditorState) {
    // Play pressed again before the viewport processed a Stop: the
    // game keeps running and nothing is restored.
    if state.play.pie.restore_after_stop {
        state.play.pie.stop_requested = false;
        state.play.pie.restore_after_stop = false;
        state.play.pie.stop_requested_at = None;
    }
    // The first Play since the world was last the editor's own.
    if !state.scene.has_play_snapshot() {
        state.play.pie.game_had_world = false;
    }
    // Snapshot the scene (also flips to play mode). A Play while a game
    // runs keeps the pre-Play snapshot.
    state.scene.enter_play_mode();
}

/// Whether a Play uses the level written at `path` as it is, instead of
/// writing the world there. A game of a level that streams or has layers leaves
/// only part of it in the world, also when it failed to start or a reload
/// stopped it: the level this Play session began with stays.
fn keeps_snapshot(game_had_world: bool, path: &Path) -> bool {
    game_had_world && snapshot_streams(path)
}

/// Whether objects of the level written for Play at `path` come and go in a
/// game: it streams by distance, or an object of it is in a layer.
fn snapshot_streams(path: &Path) -> bool {
    #[derive(serde::Deserialize)]
    struct Level {
        #[serde(default)]
        world_settings: serde_json::Value,
        #[serde(default)]
        objects: Vec<Object>,
    }
    #[derive(serde::Deserialize)]
    struct Object {
        #[serde(default)]
        props: HashMap<String, serde_json::Value>,
    }
    engine_fs::virtual_fs::read_to_string(path)
        .ok()
        .and_then(|json| serde_json::from_str::<Level>(&json).ok())
        .is_some_and(|level| {
            let mut objects = level.objects.iter();
            StreamingSettings::is_on(&level.world_settings)
                || objects.any(|it| layers::named_in(&it.props).is_some())
        })
}

/// Ask the viewport to tear down the embedded game, then exit play mode.
///
/// With a game running, the editor world is restored only after the game
/// shut down: the viewport stops it on its next frame (scripts get
/// `end_play` while the world still holds their objects, and nothing
/// ticks after), then restores the pre-Play snapshot, which also removes
/// what scripts spawned. Without a running game it restores now.
pub(crate) fn end_pie(shared_state: Arc<parking_lot::RwLock<LevelEditorState>>) {
    // A Play in a window of its own that is still building.
    crate::play_build::cancel_play_build();
    let mut st = shared_state.write();
    st.play.pie.drop_build();
    st.play.pie.pause_request = None;
    st.play.pie.pending_flight = None;
    st.play.pie.step_request = 0;
    if st.play.pie.active {
        st.play.pie.stop_requested = true;
        st.play.pie.restore_after_stop = true;
        st.play.pie.stop_requested_at = Some(std::time::Instant::now());
    } else {
        st.play.pie.stop_requested = true;
        st.scene.exit_play_mode();
    }
}

/// How long a Stop waits for the viewport to shut the game down before the
/// editor world is restored anyway (the Game tab is neither drawn nor driven
/// by its timer: its GPU device was lost while it was hidden).
pub(crate) const STOP_RESTORE_FALLBACK: std::time::Duration = std::time::Duration::from_millis(750);

/// Finish a Stop: restore the editor world if the game is gone (called by
/// the viewport right after it stopped the game), or, as a fallback, once
/// [`STOP_RESTORE_FALLBACK`] passed without a viewport doing it. Returns
/// whether it restored.
pub(crate) fn finish_stop(state: &mut LevelEditorState, game_stopped: bool) -> bool {
    if !state.play.pie.restore_after_stop {
        return false;
    }
    let overdue = state
        .play
        .pie
        .stop_requested_at
        .is_some_and(|at| at.elapsed() >= STOP_RESTORE_FALLBACK);
    if !game_stopped && !overdue {
        return false;
    }
    if !game_stopped {
        tracing::warn!(
            "PiE: no viewport stopped the game in time; restoring the editor world anyway"
        );
    }
    state.play.pie.restore_after_stop = false;
    state.play.pie.stop_requested_at = None;
    state.play.pie.paused = false;
    state.scene.exit_play_mode();
    true
}

/// Regenerate the project scaffolding and build it as a `cdylib`, returning what
/// the viewport needs to load the embedded game. Runs on a background thread.
///
/// `reload` marks a native hot reload: an earlier session is still
/// running and its world state must survive the swap. The flag only rides the
/// request — a failed rebuild leaves the old game untouched either way.
///
/// Fastpath: if a release library already exists, this editor built it (its
/// [`engine_stamp`]: a rebuilt engine has natives the old library lacks) and no
/// `.rs`/`.toml` under the project is newer than it, skip regeneration +
/// `cargo build` entirely and reuse the last-built artifact — pressing Play with
/// no source changes is instant.
fn build_pie_dylib(
    root: &Path,
    scene_path: &Path,
    level_name: Option<String>,
    view: Option<LevelEditorCameraState>,
    reload: bool,
    loaded_artifact: Option<&(std::path::PathBuf, std::time::SystemTime)>,
    missing_tools: &smol::channel::Sender<Vec<Requirement>>,
    task: &editor_task_queue::TaskContext,
) -> Result<PieStartRequest, String> {
    // A project whose gameplay is scripts plays on the engine the editor
    // runs: compile its scripts and start, with no game library to build.
    if !pulsar_project::has_code(root) {
        compile_for_play(root, task)?;
        // An in-editor game already running only needs its classes again.
        let scripts_only = reload && loaded_artifact.is_none();
        let content = if scripts_only {
            Default::default()
        } else {
            task.report_progress(0.95, "Reading the project for Play");
            crate::play_game::read_content(root, scene_path)
        };
        return Ok(PieStartRequest {
            content,
            library_copy: None,
            library_built: None,
            reload_events: Vec::new(),
            library: None,
            project_root: root.to_path_buf(),
            scene_path: scene_path.to_path_buf(),
            level_name,
            view,
            reload,
            scripts_only,
        });
    }
    // Said before the long build: the library uses the editor's shared libraries, whose
    // symbol names a build in the project's workspace does not match.
    tracing::warn!(
        "PiE: the project has Rust code, which Play may not be able to load; if it fails, use \
         Build & Run. Building its game library"
    );

    // PiE uses the release library (faster at runtime, and matches the artifact
    // `cargo build --release` / `cargo run --release` produce).
    let release = true;

    // Script preflight: every scripting language plugin validates its
    // saved classes. Bad scripts stop Play here instead of surfacing as
    // runtime failures inside the embedded game. (The in-editor form
    // compiles them, which is the same check.)
    if let Some(plugins) = plugin_manager::global() {
        task.report_progress(0.08, "Validating scripts");
        if let Err(summary) = plugins.read().validate_scripts(root) {
            tracing::error!("PiE blocked by script validation:\n{summary}");
            return Err(summary);
        }
    }

    // Bring the generated crates up to date before deciding whether the last
    // artifact is reusable: a newer engine changes what a game is built from
    // without changing any project source file.
    let project = pulsar_project::sync(root)
        .and_then(pulsar_project::SyncReport::ready_to_build)
        .map_err(|error| error.to_string())?;
    let dylib_path =
        engine_backend::services::PieHost::output_dylib_path(root, &project.lib, release);

    // Fastpath — reuse the existing artifact when nothing changed.
    if artifact_exists(&dylib_path)
        && stamp_matches(&dylib_path, &engine_stamp())
        && !any_source_newer(root, &dylib_path)
    {
        // Script classes are data (their compiled modules are
        // reloaded in place); only native sources need cargo. With the
        // running game loaded from this very artifact, Play again only
        // reloads the classes.
        let scripts_only = reload && same_artifact(&dylib_path, loaded_artifact);
        tracing::info!(
            lib = %dylib_path.display(),
            scripts_only,
            "PiE fastpath: no .rs/.toml changes since last build — reusing artifact"
        );
        task.report_progress(0.95, "Reusing existing build");
        return Ok(PieStartRequest {
            content: Default::default(),
            library_copy: None,
            library_built: None,
            reload_events: Vec::new(),
            library: Some(dylib_path),
            project_root: root.to_path_buf(),
            scene_path: scene_path.to_path_buf(),
            level_name,
            view,
            reload,
            scripts_only,
        });
    }

    // Slow path — build it now.
    if task.is_cancelled() {
        return Err("Build cancelled".into());
    }
    // Say what this machine lacks before Cargo fails in its own words.
    if let Some(platform) = TargetPlatform::host() {
        let missing = pulsar_platforms::missing_requirements(&TargetContext {
            platform,
            project_root: root,
        });
        if !missing.is_empty() {
            let text = pulsar_platforms::missing_text(&missing);
            let _ = missing_tools.try_send(missing);
            return Err(text);
        }
    }
    task.report_progress(0.25, "Compiling game library");
    compile_game_library(root, &project.play_package, task)?;

    if !artifact_exists(&dylib_path) {
        return Err(format!(
            "Build succeeded but library not found at {}",
            dylib_path.display()
        ));
    }

    task.report_progress(0.95, "Finalizing build artifact");
    write_stamp(&dylib_path, &engine_stamp());

    Ok(PieStartRequest {
        content: Default::default(),
        library_copy: None,
        library_built: None,
        reload_events: Vec::new(),
        library: Some(dylib_path),
        project_root: root.to_path_buf(),
        scene_path: scene_path.to_path_buf(),
        level_name,
        view,
        reload,
        scripts_only: false,
    })
}

/// `cargo build` of the project's game library, run as the editor's builds are:
/// on the build cluster when one is configured, each crate a job of its own.
fn compile_game_library(
    root: &Path,
    package: &str,
    task: &editor_task_queue::TaskContext,
) -> Result<(), String> {
    use ui_build::runner::cargo::{run_compiling, Progress, StepError};
    let invocation = ui_build::runner::plan::Invocation {
        subcommand: "build",
        args: ["--release", "--package", package]
            .map(str::to_owned)
            .to_vec(),
        // The project's own, whatever the environment says: the library is
        // looked for there, and in the engine's target directory it would
        // overwrite the engine's shared libraries.
        envs: vec![(
            "CARGO_TARGET_DIR".to_owned(),
            root.join("target").to_string_lossy().into_owned(),
        )],
    };
    let progress = Progress::new(Default::default(), Default::default())
        .with_task_context(task.clone())
        .slice((25, 95));
    // Cargo is watched for the task's cancellation, which it is told in a flag.
    let cancel = Arc::new(AtomicBool::new(false));
    let done = Arc::new(AtomicBool::new(false));
    let watcher = editor_task_queue::spawn_named(
        editor_task_queue::ThreadSpec::new(
            "play: watch for cancel",
            editor_task_queue::ThreadRole::Io,
        )
        .owner("ui_level_editor"),
        {
            let (task, cancel, done) = (task.clone(), cancel.clone(), done.clone());
            move || {
                while !done.load(Ordering::Acquire) {
                    if task.is_cancelled() {
                        cancel.store(true, Ordering::Release);
                        return;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(50));
                }
            }
        },
    );
    let built = run_compiling(&invocation, root, &progress, &cancel);
    done.store(true, Ordering::Release);
    let _ = watcher.join();
    // Cancelled while cargo ran: the artifact it built is not started.
    if task.is_cancelled() {
        return Err("Build cancelled".into());
    }
    built.map(drop).map_err(|error| match error {
        StepError::Failed(why) => format!("cargo build of the game library failed:\n{why}"),
        other => format!("cargo build of the game library failed: {other:?}"),
    })
}

/// Do the disk work of starting `req` here, on the build's thread, so that
/// the viewport, which starts the game on the UI thread, has none to do.
fn read_for_start(mut req: PieStartRequest) -> Result<PieStartRequest, String> {
    if let Some(library) = &req.library {
        req.library_built = artifact_mtime(library);
        if !req.scripts_only {
            req.library_copy = Some(Arc::new(engine_backend::services::PieLibraryCopy::new(
                library,
            )?));
        }
    }
    if req.scripts_only {
        req.reload_events = class_reload_events(&req.project_root);
    }
    Ok(req)
}

/// Start the game `loaded` again, on a new GPU device. The project is read
/// in a task first, so that the viewport has nothing to read as it starts it.
pub(crate) fn restart_play(
    shared: Arc<parking_lot::RwLock<LevelEditorState>>,
    loaded: PieStartRequest,
) {
    let generation = shared.read().play.pie.build_generation;
    editor_task_queue::global().submit(
        editor_task_queue::TaskDescription::new(
            "Read the project to restart Play",
            "Build",
            editor_task_queue::TaskDuration::Short,
        ),
        move |_| {
            let mut req = PieStartRequest {
                reload: true,
                scripts_only: false,
                ..loaded
            };
            if req.library.is_none() {
                req.content = crate::play_game::read_content(&req.project_root, &req.scene_path);
            }
            let read = read_for_start(req);
            let mut st = shared.write();
            // A Stop or another Play since then has the say.
            let wanted = st.play.pie.build_generation == generation
                && st.scene.is_play_mode()
                && !st.play.pie.stop_requested;
            if !wanted {
                return Ok(());
            }
            match read {
                Ok(req) => {
                    st.play.pie.pending_start.get_or_insert(req);
                    Ok(())
                }
                Err(error) => {
                    tracing::error!("PiE restart failed: {error}");
                    st.play.pie.last_error = Some(error.clone());
                    Err(error)
                }
            }
        },
    );
}

/// Announce a script-only Play again of an in-editor game here, on the
/// build's thread: the editor and the game read the classes as they hear of
/// them, which on the viewport's thread would freeze it. (A game library is
/// told by the viewport, the only thread it may be called from.)
fn announce_reload(
    shared: &parking_lot::RwLock<LevelEditorState>,
    generation: u64,
    mut req: PieStartRequest,
) -> PieStartRequest {
    if !req.scripts_only || req.library.is_some() {
        return req;
    }
    // Not held while publishing: a subscriber takes the lock.
    let wanted = {
        let st = shared.read();
        st.play.pie.build_generation == generation
            && st.scene.is_play_mode()
            && !st.play.pie.stop_requested
    };
    if wanted {
        let events = std::mem::take(&mut req.reload_events);
        tracing::info!(
            classes = events.len(),
            "PiE: announcing the recompiled classes"
        );
        events
            .into_iter()
            .for_each(pulsar_events::publish_asset_updated);
    }
    req
}

/// Compile every script class of the project into its module store, as a
/// packaged game's are, for the in-editor game to run.
fn compile_for_play(root: &Path, task: &editor_task_queue::TaskContext) -> Result<(), String> {
    task.report_progress(0.1, "Compiling scripts");
    task.set_phase("Compiling scripts");
    crate::play_game::compile_scripts(root)?;
    if task.is_cancelled() {
        return Err("Build cancelled".into());
    }
    Ok(())
}

/// `level` relative to the project at `root`, with forward slashes; `None`
/// when it is not inside the project.
fn project_relative(root: &Path, level: &Path) -> Option<String> {
    let relative = match level.strip_prefix(root) {
        Ok(relative) => relative,
        // A rooted path elsewhere (`has_root`: `/q` has no drive on Windows).
        Err(_) if level.is_absolute() || level.has_root() => return None,
        Err(_) => level,
    };
    pulsar_content::normalize_rel(&relative.to_string_lossy())
}

/// Which engine a game library was built by: the PIE ABI and this editor
/// executable (its size and modification time). A rebuilt engine may have new
/// natives or behaviour the old library does not.
// Allowed std::fs: the executable is this machine's, not a project file.
#[expect(clippy::disallowed_methods)]
fn engine_stamp() -> String {
    let editor = std::env::current_exe()
        .and_then(std::fs::metadata)
        .map(|meta| {
            let modified = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            format!("{} {modified}", meta.len())
        })
        .unwrap_or_default();
    format!(
        "pie-abi {}\neditor {editor}\n",
        pulsar_pie_abi::PIE_ABI_VERSION
    )
}

/// Where the [`engine_stamp`] of the library at `dylib` is kept.
fn stamp_path(dylib: &Path) -> std::path::PathBuf {
    let mut name = dylib.as_os_str().to_owned();
    name.push(".engine-stamp");
    name.into()
}

// Allowed std::fs: beside cargo's output on this machine, not a project file.
#[expect(clippy::disallowed_methods)]
fn stamp_matches(dylib: &Path, stamp: &str) -> bool {
    std::fs::read_to_string(stamp_path(dylib)).is_ok_and(|saved| saved == stamp)
}

// Allowed std::fs: beside cargo's output on this machine, not a project file.
#[expect(clippy::disallowed_methods)]
fn write_stamp(dylib: &Path, stamp: &str) {
    if let Err(error) = std::fs::write(stamp_path(dylib), stamp) {
        tracing::warn!("PiE: the library's engine stamp was not saved: {error}");
    }
}

/// Whether `dylib` is the library the running game was loaded from,
/// unchanged since.
fn same_artifact(
    dylib: &Path,
    loaded: Option<&(std::path::PathBuf, std::time::SystemTime)>,
) -> bool {
    let Some((path, mtime)) = loaded else {
        return false;
    };
    path == dylib && artifact_mtime(dylib).is_some_and(|now| now == *mtime)
}

/// Whether the built library exists.
// Allowed std::fs: the library is cargo's output on this machine, not a
// project file.
#[expect(clippy::disallowed_methods)]
fn artifact_exists(path: &Path) -> bool {
    path.exists()
}

/// The modification time of a built library.
// Allowed std::fs: the library is cargo's output on this machine, not a
// project file.
#[expect(clippy::disallowed_methods)]
fn artifact_mtime(path: &Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// The asset updates that reload every script class of the project at
/// `root` in a running game (Play pressed again with only script changes).
pub(crate) fn class_reload_events(root: &Path) -> Vec<plugin_editor_api::AssetUpdated> {
    pulsar_class::ClassRegistry::scan(root)
        .entries()
        .iter()
        .map(|entry| {
            plugin_editor_api::AssetUpdated::new(plugin_editor_api::AssetKind::Blueprint)
                .with_id(entry.id.as_str())
                .with_path(entry.dir.clone())
        })
        .collect()
}

/// Whether any `.rs` or `.toml` file under `root` is newer than `artifact`.
/// Skips `target/` and `.git/`. A missing/unreadable artifact counts as "newer"
/// so the caller rebuilds.
// Allowed std::fs: compares source mtimes to the compiler's output on this
// machine at sub-second precision, which the VFS metadata (whole seconds)
// cannot; cargo reads the same files from the real disk.
#[expect(clippy::disallowed_methods)]
fn any_source_newer(root: &Path, artifact: &Path) -> bool {
    let Ok(artifact_mtime) = std::fs::metadata(artifact).and_then(|m| m.modified()) else {
        return true;
    };
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                let name = entry.file_name();
                if name == "target" || name == ".git" {
                    continue;
                }
                stack.push(entry.path());
            } else if file_type.is_file() {
                let path = entry.path();
                let is_source = path
                    .extension()
                    .map(|e| e == "rs" || e == "toml")
                    .unwrap_or(false);
                if is_source {
                    if let Ok(mtime) = entry.metadata().and_then(|m| m.modified()) {
                        if mtime > artifact_mtime {
                            return true;
                        }
                    }
                }
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Saving and compiling a Blueprint writes only data files
    /// (graph, variables, prefab, the compiled module), so Play reuses the
    /// built library without cargo; a native source change does not.
    #[test]
    fn script_only_changes_do_not_need_cargo() {
        let root = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(root.path().join("src/classes/Door")).unwrap();
        std::fs::write(root.path().join("src/lib.rs"), "// lib").unwrap();
        let artifact = root.path().join("target/release/libgame.so");
        std::fs::create_dir_all(artifact.parent().unwrap()).unwrap();
        // The artifact is built after the sources.
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::fs::write(&artifact, b"lib").unwrap();
        assert!(!any_source_newer(root.path(), &artifact));

        std::thread::sleep(std::time::Duration::from_millis(20));
        let class = root.path().join("src/classes/Door");
        for file in [
            "graph_save.json",
            "vars_save.json",
            "prefab.json",
            "class.json",
        ] {
            std::fs::write(class.join(file), "{}").unwrap();
        }
        let module = pulsar_class::ModuleStore::of_project(root.path())
            .root()
            .join("door");
        std::fs::create_dir_all(&module).unwrap();
        std::fs::write(module.join("module.json"), "{}").unwrap();
        assert!(
            !any_source_newer(root.path(), &artifact),
            "script data never needs a rebuild"
        );

        let loaded = (artifact.clone(), artifact_mtime(&artifact).unwrap());
        assert!(
            same_artifact(&artifact, Some(&loaded)),
            "Play again reloads scripts only"
        );
        assert!(
            !same_artifact(&artifact, None),
            "no running game: a normal start"
        );

        std::fs::write(root.path().join("src/lib.rs"), "// changed").unwrap();
        assert!(
            any_source_newer(root.path(), &artifact),
            "native changes still rebuild"
        );
    }

    /// A library another engine build made (or one with no stamp, as every
    /// library built before the stamp) is not reused.
    #[test]
    fn a_library_of_another_engine_build_is_not_reused() {
        let dir = tempfile::tempdir().unwrap();
        let dylib = dir.path().join("game.dll");
        std::fs::write(&dylib, b"lib").unwrap();
        let now = engine_stamp();
        assert!(now.contains(&format!("pie-abi {}", pulsar_pie_abi::PIE_ABI_VERSION)));
        assert!(!stamp_matches(&dylib, &now), "no stamp: rebuild");
        write_stamp(&dylib, "pie-abi 5\neditor 1 2\n");
        assert!(!stamp_matches(&dylib, &now));
        write_stamp(&dylib, &now);
        assert!(stamp_matches(&dylib, &now));
    }

    #[test]
    fn a_snapshot_streams_when_its_level_does() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("play.level");
        assert!(!snapshot_streams(&path), "nothing written yet");
        for (settings, streams) in [
            (r#"{"level_streaming": true}"#, true),
            (r#"{"level_streaming": false}"#, false),
            ("{}", false),
        ] {
            let level = format!(r#"{{"version": "2.3", "world_settings": {settings}}}"#);
            std::fs::write(&path, level).unwrap();
            assert_eq!(snapshot_streams(&path), streams, "{settings}");
        }
        for (props, streams) in [
            (r#"{"layer": "quest"}"#, true),
            (r#"{"layer": " "}"#, false),
            ("{}", false),
        ] {
            let level = format!(r#"{{"objects": [{{"props": {{}}}}, {{"props": {props}}}]}}"#);
            std::fs::write(&path, level).unwrap();
            assert_eq!(snapshot_streams(&path), streams, "{props}");
        }
    }

    /// Play, a game that fails to start or stops at a failed reload, and Play
    /// again without a Stop.
    #[test]
    fn play_again_after_a_failed_start_keeps_the_whole_level() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("play.level");
        let level = |streams: bool| {
            let json = format!(r#"{{"world_settings": {{"level_streaming": {streams}}}}}"#);
            std::fs::write(&path, json).unwrap();
        };
        level(true);
        let mut state = LevelEditorState::default();
        enter_play(&mut state);
        assert!(
            !keeps_snapshot(state.play.pie.game_had_world, &path),
            "what an earlier session wrote is not this level"
        );

        // `GameViewport::load_game`, with a start that fails.
        state.play.pie.game_had_world = true;
        state.play.pie.active = false;
        enter_play(&mut state);
        assert!(keeps_snapshot(state.play.pie.game_had_world, &path));
        level(false);
        assert!(!keeps_snapshot(state.play.pie.game_had_world, &path));
        // The objects of a layer that is off are not in the world either.
        std::fs::write(&path, r#"{"objects": [{"props": {"layer": "quest"}}]}"#).unwrap();
        assert!(keeps_snapshot(state.play.pie.game_had_world, &path));

        // Stop restores the world, so the next Play writes it.
        level(true);
        state.scene.exit_play_mode();
        enter_play(&mut state);
        assert!(!keeps_snapshot(state.play.pie.game_had_world, &path));
    }

    #[test]
    fn a_game_in_its_own_window_is_given_the_open_level() {
        let level = Path::new("/p/target/pie/play.level");
        assert_eq!(
            play_level_args(level, Some("scenes/a.level".into())),
            [
                "--play-level",
                "/p/target/pie/play.level",
                "--play-level-name",
                "scenes/a.level"
            ]
        );
        assert_eq!(play_level_args(level, None).len(), 2);
    }

    #[test]
    fn open_level_names_are_project_relative() {
        let root = Path::new("/p");
        assert_eq!(
            project_relative(root, Path::new("/p/scene/a.level")).as_deref(),
            Some("scene/a.level")
        );
        assert_eq!(project_relative(root, Path::new("/q/a.level")), None);
    }

    #[test]
    fn what_a_start_needs_from_disk_is_read_with_the_build() {
        let dir = tempfile::tempdir().unwrap();
        let library = dir.path().join("game.dll");
        std::fs::write(&library, b"not loaded by this test").unwrap();
        let req = PieStartRequest {
            content: Default::default(),
            library_copy: None,
            library_built: None,
            reload_events: Vec::new(),
            library: Some(library.clone()),
            project_root: dir.path().to_path_buf(),
            scene_path: dir.path().join("play.level"),
            level_name: None,
            view: None,
            reload: false,
            scripts_only: false,
        };
        let ready = read_for_start(req.clone()).unwrap();
        assert!(ready.library_copy.is_some());
        assert_eq!(ready.library_built, artifact_mtime(&library));

        std::fs::remove_file(&library).unwrap();
        assert!(read_for_start(req).is_err(), "no library, no start");
    }

    #[test]
    fn class_reload_events_name_every_class() {
        let root = tempfile::tempdir().unwrap();
        for (name, guid) in [("Door", "door-guid"), ("Lamp", "lamp-guid")] {
            let dir = root.path().join("src/classes").join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("class.json"),
                format!("{{\"class_id\":\"{guid}\"}}"),
            )
            .unwrap();
            std::fs::write(dir.join("graph_save.json"), "{}").unwrap();
        }
        let mut ids: Vec<String> = class_reload_events(root.path())
            .into_iter()
            .filter_map(|e| e.id)
            .collect();
        ids.sort();
        // The third id is the Gameplay plugin's default player character
        // (`plugins/Gameplay/classes/PlayerCharacter.class`, served from the
        // plugin's embedded file provider; its committed class.json holds this
        // id). Every project's registry includes it by design: `find_class_dirs`
        // keeps plugin-owned classes outside `examples/` (the roles system
        // spawns this character), and this test binary links every installed
        // plugin through the `installed_plugins` dev-dependency.
        assert_eq!(
            ids,
            [
                "3f6b2c1e-7a54-4d0e-9c21-5e8a6d4b1f07",
                "door-guid",
                "lamp-guid"
            ]
        );
    }
}
