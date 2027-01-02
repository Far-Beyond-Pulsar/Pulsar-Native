//! The builds of this editor, recorded while it runs.
//!
//! One [`Recorder`] watches `pulsar_nebula::local()` from startup. It makes a
//! file at the first build, finishes it when the editor quits, and starts a
//! new one when a file grows large. A file of an editor that was killed still
//! opens, up to what had reached the disk; the end of every build does.

use std::sync::{Arc, OnceLock};

use gpui::App;
use pulsar_nebula::record::Recorder;
use pulsar_nebula::ClusterConfig;
use pulsar_settings::editor::nebula as settings;

use crate::library;

/// A recording past this size is finished between jobs.
const ROLL_BYTES: u64 = 128 << 20;

static RECORDER: OnceLock<Arc<Recorder>> = OnceLock::new();

/// Record the shared executor's builds from now on.
pub fn install(cx: &mut App) {
    // Each build asks, so a change in Editor Settings applies to the next one.
    pulsar_nebula::set_cluster_source(cluster_from_settings);
    let recorder = Arc::new(
        Recorder::new(pulsar_nebula::local().lanes(), || {
            library::new_recording_path(engine_state::get_project_path().as_deref())
        })
        .roll_at(ROLL_BYTES),
    );
    if RECORDER.set(Arc::clone(&recorder)).is_err() {
        return;
    }
    pulsar_nebula::local().observe(recorder.clone());
    #[cfg(feature = "cluster")]
    crate::cluster::follow_builds();
    cx.on_app_quit(move |_| {
        let recorder = Arc::clone(&recorder);
        async move {
            if let Err(e) = recorder.finish() {
                tracing::warn!("nebula: the build recording was not finished: {e}");
            }
        }
    })
    .detach();
}

/// The cluster that Editor Settings > Build Cluster names.
fn cluster_from_settings() -> Option<ClusterConfig> {
    let config = engine_state::settings::global_config();
    let text = |key| {
        let value = config.get(settings::NS, settings::OWNER, key).ok()?;
        value.as_str().ok().map(str::to_owned)
    };
    let mut cluster =
        ClusterConfig::parse(&text(settings::COORDINATORS)?, &text(settings::SUBMIT_KEY)?)?;
    cluster.nebula_rustc = text(settings::RUSTC)
        .filter(|path| !path.trim().is_empty())
        .map(|path| path.trim().into());
    Some(cluster)
}

/// The editor's recorder; `None` where nothing installed it.
pub fn recorder() -> Option<&'static Arc<Recorder>> {
    RECORDER.get()
}
