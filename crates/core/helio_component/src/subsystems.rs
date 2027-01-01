use std::path::{Path, PathBuf};

/// The engine's built-in assets (`assets/` at the repository root): the last
/// place [`resolve_asset_path`] looks.
///
/// Empty in a build that must name no folder of its machine (a Shipping game,
/// `PULSAR_NO_SOURCE_PATHS`): it has no engine sources to look in.
const ENGINE_ASSETS_DIR: &str = match option_env!("PULSAR_NO_SOURCE_PATHS") {
    Some(_) => "",
    None => concat!(env!("CARGO_MANIFEST_DIR"), "/../../../assets"),
};

fn project_exists(path: &Path) -> bool {
    engine_fs::virtual_fs::exists(path).unwrap_or(false)
}

// std::fs allowed: the working directory and the engine's own built-in assets are real
// machine paths, outside any project (and outside the project's provider)
#[expect(clippy::disallowed_methods)]
fn exists_on_machine(path: &Path) -> bool {
    path.exists()
}

/// Resolve an asset path to an existing file on disk.
///
/// Checks (in order):
///  1. absolute path
///  2. project-root-relative
///  3. `assets/` of the project, where a new project's starter files are
///  4. working-directory-relative
///  5. `cwd/assets/` (editor convention)
///  6. engine built-in assets (embedded primitives dir)
pub fn resolve_asset_path(project_root: &Path, asset: &str) -> PathBuf {
    let norm = asset.replace('\\', "/");
    let p = Path::new(&norm);

    if p.is_absolute() && project_exists(p) {
        return p.to_path_buf();
    }

    let proj = project_root.join(&norm);
    if project_exists(&proj) {
        return proj;
    }
    let proj_assets = project_root.join("assets").join(&norm);
    if project_exists(&proj_assets) {
        return proj_assets;
    }

    if let Ok(cwd) = std::env::current_dir() {
        let cwd_path = cwd.join(&norm);
        if exists_on_machine(&cwd_path) {
            return cwd_path;
        }
        let cwd_assets = cwd.join("assets").join(&norm);
        if exists_on_machine(&cwd_assets) {
            return cwd_assets;
        }
    }

    let engine = Path::new(ENGINE_ASSETS_DIR).join(&norm);
    if exists_on_machine(&engine) {
        return engine;
    }

    proj
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_without_assets_finds_the_projects_own_file() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path();
        let write = |path: &str| {
            let file = root.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, path).unwrap();
            file
        };
        let in_assets = write("assets/meshes/only_here.mesh");
        let found = || resolve_asset_path(root, "meshes/only_here.mesh");
        assert_eq!(found(), in_assets);
        // The path as written goes first.
        let as_written = write("meshes/only_here.mesh");
        assert_eq!(found(), as_written);
        // Nothing anywhere: where the project should have it.
        assert_eq!(
            resolve_asset_path(root, "meshes/nowhere.mesh"),
            root.join("meshes/nowhere.mesh")
        );
    }
}
