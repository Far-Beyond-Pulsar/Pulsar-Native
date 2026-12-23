//! What a dedicated server's content leaves out: files that only something
//! seen or heard is made of. A server links nothing that reads them.

use std::path::Path;

use engine_backend::subsystems::render::helio_renderer::pipelines::RENDER_GRAPH_EXTENSION;
use pulsar_content::AssetKind;

const PLUGINS_FOLDER: &str = "plugins/";

/// Whether the asset at `path` is only for a client.
pub(crate) fn is_asset(path: &str) -> bool {
    matches!(
        AssetKind::from_path(path),
        AssetKind::Texture | AssetKind::Material | AssetKind::Audio
    ) || Path::new(path)
        .extension()
        .is_some_and(|extension| extension == RENDER_GRAPH_EXTENSION)
}

/// Whether a server leaves out `rel`, a file of a plugin's folder: it is only
/// for a client, or so is the plugin.
pub(crate) fn is_plugin_file(rel: &str) -> bool {
    is_asset(rel) || is_of_client_plugin(rel)
}

fn is_of_client_plugin(rel: &str) -> bool {
    rel.strip_prefix(PLUGINS_FOLDER)
        .and_then(|rest| rest.split_once('/'))
        .and_then(|(folder, _)| engine_fs::virtual_fs::mount_owner_id(folder))
        .is_some_and(|id| {
            pulsar_plugins::installed()
                .iter()
                .any(|plugin| plugin.client_only && plugin.id.as_str() == id)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_seen_or_heard_is_a_clients() {
        for path in [
            "assets/a.png",
            "assets/b.mat",
            "assets/c.OGG",
            "d.rendergraph",
        ] {
            assert!(is_asset(path), "{path}");
        }
        // Physics makes colliders from meshes; the rest may be game data.
        for path in ["assets/a.mesh", "assets/b.json", "scene/c.level"] {
            assert!(!is_asset(path), "{path}");
        }
        assert!(!is_plugin_file("plugins/no.such.plugin/a.json"));
        assert!(is_plugin_file("plugins/no.such.plugin/a.png"));
    }
}
