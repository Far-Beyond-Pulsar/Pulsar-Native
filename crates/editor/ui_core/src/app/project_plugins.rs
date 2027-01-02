//! Loads the open project's own plugins, and those of its packages from
//! GitHub, into the running editor. Opening a
//! project only loads libraries already built from the plugins as they are;
//! building, which edits the engine checkout for its duration, waits for the
//! Build button of the Extensions window. Both run in an editor task, and
//! nothing happens for code the user has not allowed
//! (`pulsar_project::local_plugins::editor`).

use std::path::{Path, PathBuf};
use std::sync::Once;

use editor_task_queue::{TaskContext, TaskDescription, TaskDuration};
use engine_fs::edit_journal::Recovery;
use gpui::App;
use plugin_manager::{PluginManager, PreparedPlugin};
use pulsar_project::local_plugins::editor::{
    self, BuildTarget, Buildable, LoadState, SourceCheckout,
};
use pulsar_project::local_plugins::TrustStore;

type Built = (PathBuf, Buildable, PreparedPlugin);

/// Load the open project's allowed plugins that are built. Builds nothing.
pub(super) fn load(cx: &mut App) {
    start(false, cx);
}

/// Build the open project's allowed plugins that need it, and load them: the
/// user asked for it.
pub(super) fn build_and_load(cx: &mut App) {
    start(true, cx);
}

/// Put back what a build killed last time left edited in the engine checkout.
pub(super) fn recover_killed_build() {
    submit_recovery(SourceCheckout::of_this_build);
}

/// Once a run, after the plugins are in: remove the vendors' files that every
/// plugin here has moved on from (`pulsar_project::external`).
pub(super) fn prune_external_files() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        editor_task_queue::global().submit(
            TaskDescription::new(
                "Remove superseded vendor files",
                "plugins",
                TaskDuration::Short,
            ),
            |_| {
                let project = engine_state::get_project_path().map(PathBuf::from);
                pulsar_project::external::prune_superseded(
                    pulsar_plugins::installed(),
                    &TrustStore::user(),
                    project.as_deref(),
                )
                .map(drop)
            },
        );
    });
}

fn submit_recovery(find: impl FnOnce() -> Result<SourceCheckout, String> + Send + 'static) {
    editor_task_queue::global().submit(
        TaskDescription::new(
            "Check for an interrupted plugin build",
            "plugins",
            TaskDuration::Short,
        ),
        |_| {
            // Reads the disk, so it is looked for here. An installed editor has none.
            let Ok(checkout) = find() else {
                return Ok(());
            };
            match editor::recover_killed_build(&checkout)? {
                Some(Recovery::Restored) => tracing::warn!(
                    "a plugin build was interrupted; restored Cargo.toml and Cargo.lock in {}",
                    checkout.root().display()
                ),
                Some(Recovery::Changed(files)) => {
                    return Err(format!(
                        "a plugin build was interrupted and these changed since, so they were \
                         left: {files:?}. Remove the lines marked as project plugins"
                    ))
                }
                Some(Recovery::Nothing) | None => {}
            }
            Ok(())
        },
    );
}

/// Returns at once. Does nothing before the editor's plugins are installed.
fn start(may_build: bool, cx: &mut App) {
    let Some(root) = engine_state::get_project_path().map(PathBuf::from) else {
        return;
    };
    if plugin_manager::global().is_none() {
        return;
    }
    let (sender, receiver) = smol::channel::unbounded::<Built>();
    let title = if may_build {
        "Build this project's plugins"
    } else {
        "Load this project's plugins"
    };
    editor_task_queue::global().submit(
        TaskDescription::new(title, "plugins", TaskDuration::Long),
        move |ctx| run(&root, may_build, &ctx, &sender),
    );
    cx.spawn(async move |cx| {
        while let Ok((root, plugin, prepared)) = receiver.recv().await {
            cx.update(|cx| install(&root, &plugin, prepared, cx));
        }
    })
    .detach();
}

fn failed(root: &Path, id: &str, dir: &str, why: String) {
    tracing::error!("{dir}: {why}");
    editor::set_status(root, id, dir, LoadState::Failed(why));
}

/// The engine and toolchain a library has to match.
fn engine_id() -> String {
    let version = plugin_editor_api::VersionInfo::current();
    format!(
        "{:?} {:x}",
        version.engine_version, version.rustc_version_hash
    )
}

/// The task: plan, build when asked, and verify each library.
fn run(
    root: &Path,
    may_build: bool,
    ctx: &TaskContext,
    sender: &smol::channel::Sender<Built>,
) -> Result<(), String> {
    ctx.set_phase("Checking the project's plugins");
    let listed = engine_state::project_plugins(root)
        .unwrap_or_else(pulsar_plugins::ProjectPlugins::of_unreadable);
    let plan = editor::plan(
        root,
        &TrustStore::user(),
        pulsar_plugins::installed(),
        &listed,
    );
    editor::forget_unplanned(root, plan.as_ref());
    let Some(plan) = plan else {
        return Ok(());
    };
    for refused in &plan.refused {
        failed(root, &refused.id, &refused.dir, refused.why.clone());
    }
    if plan.build.is_empty() {
        return Ok(());
    }
    let setup = if plugin_editor_api::SHARED_DYLIBS {
        SourceCheckout::of_this_build()
            .and_then(|checkout| Ok((checkout, BuildTarget::of_this_process()?)))
    } else {
        Err(
            "this editor is one self-contained executable (static bundle), which cannot load \
             plugin libraries"
                .to_owned(),
        )
    };
    let (checkout, target) = match setup {
        Ok(setup) => setup,
        Err(why) => {
            for plugin in &plan.build {
                failed(root, &plugin.id, &plugin.dir, why.clone());
            }
            return Err(why);
        }
    };

    let engine = engine_id();
    let mut failures = 0;
    for plugin in plan.build {
        let out = editor::plugin_output(root, &plugin);
        let key = match editor::key_of(&plugin, &engine, target.release) {
            Ok(key) => key,
            Err(why) => {
                failures += 1;
                failed(root, &plugin.id, &plugin.dir, why);
                continue;
            }
        };
        let cached = editor::cached_library(&out, &plugin.root, &key);
        if cached.is_none() && !may_build {
            editor::mark_needs_build(root, &plugin.id, &plugin.dir);
            continue;
        }
        if !editor::claim(root, &plugin.id, &plugin.dir) {
            continue;
        }
        let library = match cached {
            Some(library) => Ok(library),
            None => {
                ctx.set_phase(format!("Building {}", plugin.id));
                editor::preflight(&checkout, &target).and_then(|()| {
                    ui_build::runner::cargo::follow_compiles(
                        &format!("cargo build of plugin {}", plugin.id),
                        |envs| editor::build(&checkout, &target, &plugin, &out, &key, envs),
                    )
                })
            }
        };
        let prepared = library.and_then(|library| {
            // Allowed still? A build may have taken minutes.
            if !editor::still_allowed(root, &TrustStore::user(), &plugin) {
                return Err("it is no longer allowed".to_owned());
            }
            ctx.set_phase(format!("Loading {}", plugin.id));
            PluginManager::prepare_plugin(&library).map_err(|error| {
                editor::forget_build(&out);
                format!("it was refused: {error}")
            })
        });
        match prepared {
            Ok(prepared) => {
                let _ = sender.send_blocking((root.to_path_buf(), plugin, prepared));
            }
            Err(why) => {
                failures += 1;
                failed(root, &plugin.id, &plugin.dir, why);
            }
        }
    }
    if failures == 0 {
        Ok(())
    } else {
        Err(format!("{failures} project plugin(s) did not load"))
    }
}

/// Run a verified library's plugin on the UI thread.
fn install(root: &Path, plugin: &Buildable, prepared: PreparedPlugin, cx: &mut App) {
    if engine_state::get_project_path()
        .map(PathBuf::from)
        .as_deref()
        != Some(root)
    {
        failed(
            root,
            &plugin.id,
            &plugin.dir,
            "another project was opened".into(),
        );
        return;
    }
    let Some(manager) = plugin_manager::global() else {
        return;
    };
    // Before it is installed: a library is never unloaded, and another project
    // must not get this one's plugins.
    pulsar_plugins::restrict_to_project(&plugin.id, root);
    let installed = manager
        .write()
        .install_project_plugin(prepared, &plugin.id, cx);
    match installed {
        Ok(_) => {
            tracing::info!(
                "loaded the project's plugin {}; reopen a level to make its components live",
                plugin.id
            );
            editor::set_status(root, &plugin.id, &plugin.dir, LoadState::Loaded);
            let root = root.to_path_buf();
            editor_task_queue::global().submit(
                TaskDescription::new("Read the plugin's settings", "plugins", TaskDuration::Short),
                move |_| {
                    engine_state::plugin_settings::activate(Some(&root));
                    Ok::<(), String>(())
                },
            );
            cx.refresh_windows();
        }
        Err(error) => {
            let out = editor::plugin_output(root, plugin);
            editor_task_queue::global().submit(
                TaskDescription::new(
                    "Discard a refused plugin library",
                    "plugins",
                    TaskDuration::Short,
                ),
                move |_| {
                    editor::forget_build(&out);
                    Ok::<(), String>(())
                },
            );
            failed(
                root,
                &plugin.id,
                &plugin.dir,
                format!("it was refused: {error}"),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use editor_task_queue::{register_current_thread, ThreadRole, ThreadSpec};

    use super::*;

    #[test]
    fn looking_for_a_killed_build_leaves_the_ui_thread_free() {
        let (sender, looked) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ui = register_current_thread(ThreadSpec::new("recovery-ui", ThreadRole::Main));
            submit_recovery(move || {
                sender.send(SourceCheckout::of_this_build()).unwrap();
                // No checkout, so that the test restores nothing in the real one.
                Err("only looking".to_owned())
            });
        })
        .join()
        .unwrap();
        let found = looked
            .recv_timeout(Duration::from_secs(30))
            .expect("nobody looked for the checkout");
        assert!(found.is_ok(), "{found:?}");

        let on_ui_thread: Vec<_> = editor_task_queue::blocking_snapshots()
            .into_iter()
            .filter(|site| {
                Path::new(site.location.file())
                    .ends_with("pulsar_project/src/local_plugins/editor.rs")
            })
            .collect();
        assert!(on_ui_thread.is_empty(), "{on_ui_thread:?}");
    }
}
