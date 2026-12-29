use std::path::Path;

// std::fs allowed: build script: walks the source tree for cargo rerun-if-changed, not a project file
#[expect(clippy::disallowed_methods)]
fn emit_rerun_for_tree(path: &Path) {
    println!("cargo:rerun-if-changed={}", path.display());
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            let child = entry.path();
            println!("cargo:rerun-if-changed={}", child.display());
            if child.is_dir() {
                emit_rerun_for_tree(&child);
            }
        }
    }
}

// std::fs allowed: build script: checks the source tree's mesh folder for cargo rerun-if-changed
#[expect(clippy::disallowed_methods)]
fn main() {
    // Windows: Embed application icon
    #[cfg(target_os = "windows")]
    {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("../../../assets/images/logo_sqrkl.ico");

        if let Err(e) = res.compile() {
            eprintln!("Warning: Failed to embed icon: {}", e);
            // Don't fail the build if icon embedding fails
        }
    }

    println!("cargo:rerun-if-changed=../../../assets/images/logo_sqrkl.ico");

    // Force a rebuild whenever the embedded default level changes so rust-embed
    // always bakes the latest version into the binary.
    // These paths are relative to this crate. Cargo reruns a script that
    // watches a missing path on every build, so a wrong one never settles.
    println!("cargo:rerun-if-changed=../../../assets/default.level");

    // Rebuild the engine when anything under assets/meshes changes so embedded
    // mesh assets stay up-to-date automatically.
    let meshes_root = Path::new("../../../assets/meshes");
    if meshes_root.exists() {
        emit_rerun_for_tree(meshes_root);
    } else {
        println!("cargo:rerun-if-changed={}", meshes_root.display());
    }
}
