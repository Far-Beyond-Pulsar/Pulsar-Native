//! The render pipeline each level is drawn with, chosen as the level loads. A
//! build without a renderer has none to choose (`none`).

#[cfg(feature = "client")]
pub use drawn::*;
#[cfg(not(feature = "client"))]
pub(crate) use none::*;

#[cfg(not(feature = "client"))]
mod none {
    pub(crate) fn level_pipeline_for(_: &std::path::Path, _: Option<&str>) -> Option<String> {
        None
    }

    pub(crate) fn no_level_pipeline() -> Option<String> {
        None
    }

    pub(crate) fn set_level_pipeline(_: Option<String>) {}
}

#[cfg(feature = "client")]
mod drawn {
    use std::path::Path;

    use engine_backend::subsystems::render::helio_renderer::pipelines;
    pub(crate) use pipelines::set_level_pipeline;
    use pulsar_content::ContentRoot;

    use crate::tick::TickLoop;

    /// The render pipeline a game runs for the level whose file text is `level`
    /// (its World Settings), or with no level the plugins' fallback
    /// (`pipelines::FallbackPipeline`, so a menu before any level still draws).
    /// A level that names no pipeline runs none: the renderer says so on screen.
    /// Offers the project's render graphs first (`content_root`, plugin folders
    /// included) when one is named; building them learns Helio's pins once.
    /// Reads the disk: the level flow calls it on its worker.
    pub fn level_pipeline_for(content_root: &Path, level: Option<&str>) -> Option<String> {
        let requested = match level {
            Some(json) => pipelines::render_pipeline_of_level(json),
            None => pipelines::fallback_pipeline(),
        };
        // The editor already registered its open project's graphs and watches
        // them: Play must not read them all again on the UI thread.
        if requested.is_some() && !pipelines::project_pipelines_registered(content_root) {
            let report = pipelines::refresh_project_pipelines(content_root);
            for (graph, error) in &report.failed {
                tracing::warn!(graph = %graph, "Render graph not offered: {error}");
            }
        }
        requested
    }

    /// The pipeline of a game with no level: see [`level_pipeline_for`].
    pub(crate) fn no_level_pipeline() -> Option<String> {
        pipelines::fallback_pipeline()
    }

    /// Choose the render pipeline for the level file at `level` (see
    /// [`level_pipeline_for`]), for the renderers built after this: every host
    /// calls it before it builds one, since a game's renderer takes its pipeline
    /// when it is made (`SceneRendererOptions::game`). A level switch selects its
    /// own (`tick::levels`).
    pub fn select_level_pipeline(content_root: &Path, level: Option<&Path>) {
        let json = level.and_then(|path| {
            engine_fs::virtual_fs::read_to_string(path)
                .map_err(|error| {
                    tracing::warn!(level = %path.display(), "Level not read for its render pipeline: {error}");
                })
                .ok()
        });
        let requested = level_pipeline_for(content_root, json.as_deref());
        tracing::info!(pipeline = ?requested, "Level render pipeline selected");
        set_level_pipeline(requested);
    }

    /// [`select_level_pipeline`] for the level `game` is about to load, or for no
    /// level.
    pub(crate) fn select_requested_level_pipeline(game: &TickLoop, content: &ContentRoot) {
        let level = game
            .requested_level()
            .map(|level| content.path(&level))
            .filter(|path| engine_fs::virtual_fs::is_file(path));
        select_level_pipeline(content.root(), level.as_deref());
    }
}
