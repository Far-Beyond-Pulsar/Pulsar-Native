//! Loads the open project's own plugins into the running editor: an editor
//! task builds each as a library and verifies it, then it is installed here
//! like any plugin library. Opening a project never waits for any of it, and
//! nothing happens for a project the user has not allowed
//! (`pulsar_project::local_plugins::editor`).

use std::path::{Path, PathBuf};

use editor_task_queue::{TaskContext, TaskDescription, TaskDuration};
use gpui::App;
use plugin_manager::{PluginManager, PreparedPlugin};
use pulsar_project::local_plugins::editor::{
    self, BuildTarget, Buildable, LoadState, SourceCheckout,
};
use pulsar_project::local_plugins::TrustStore;

type Built = (PathBuf, Buildable, PreparedPlugin);

/// Build and load the open project's allowed plugins that are not loaded yet.
/// Returns at once. Does nothing before the editor's plugins are installed.
pub(super) fn start(cx: &mut App) {
    let Some(root) = engine_state::get_project_path().map(PathBuf::from) else {
        return;
    };
    if plugin_manager::global().is_none() {
        return;
    }
    let (sender, receiver) = smol::channel::unbounded::<Built>();
    editor_task_queue::global().submit(
        TaskDescription::new("Load this project's plugins", "plugins", TaskDuration::Long),
        move |ctx| build(&root, &ctx, &sender),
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

/// The task: plan, build, and verify each library.
fn build(
    root: &Path,
    ctx: &TaskContext,
    sender: &smol::channel::Sender<Built>,
) -> Result<(), String> {
    ctx.set_phase("Checking the project's plugins");
    let listed = engine_state::project_plugins(root).unwrap_or_default();
    let Some(plan) = editor::plan(
        root,
        &TrustStore::user(),
        pulsar_plugins::installed(),
        &listed,
    ) else {
        return Ok(());
    };
    for refused in &plan.refused {
        failed(root, &refused.id, &refused.dir, refused.why.clone());
    }
    let build: Vec<Buildable> = plan
        .build
        .into_iter()
        .filter(|plugin| editor::claim(root, &plugin.id, &plugin.dir))
        .collect();
    if build.is_empty() {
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
            for plugin in &build {
                failed(root, &plugin.id, &plugin.dir, why.clone());
            }
            return Err(why);
        }
    };

    let out = editor::output_dir(root);
    let mut failures = 0;
    for plugin in build {
        ctx.set_phase(format!("Building {}", plugin.id));
        let prepared = editor::build(&checkout, &target, &plugin, &out).and_then(|library| {
            // Allowed still? The build may have taken minutes.
            if !TrustStore::user().allows(root) {
                return Err("this project's plugins are no longer allowed".to_owned());
            }
            ctx.set_phase(format!("Loading {}", plugin.id));
            PluginManager::prepare_plugin(&library)
                .map_err(|error| format!("it was refused: {error}"))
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
        Err(error) => failed(
            root,
            &plugin.id,
            &plugin.dir,
            format!("it was refused: {error}"),
        ),
    }
}
