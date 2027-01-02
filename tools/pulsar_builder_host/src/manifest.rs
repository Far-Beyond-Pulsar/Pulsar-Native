//! Writing what `nebula plugins add` reads: one manifest for each plugin
//! library, with its builders if it has any, and one for the engine's.

use std::io;
use std::path::Path;

use engine_fs::{FsProvider as _, LocalFsProvider};
use nebula_proto::{BuilderInfo, LaneKind};
use sha2::{Digest, Sha256};

use crate::serve::builders;
use crate::Loaded;

fn builder_json(info: &BuilderInfo) -> serde_json::Value {
    serde_json::json!({
        "id": info.builder.id,
        "version": info.builder.version,
        "lane": match info.lane {
            LaneKind::Cpu => "cpu",
            LaneKind::Gpu => "gpu",
        },
    })
}

pub fn write(out: &Path, loaded: &[Loaded]) -> io::Result<()> {
    let disk = LocalFsProvider::new();
    disk.create_dir_all(out).map_err(io::Error::other)?;
    let all = pulsar_nebula::describe(builders()).builders;
    let host_version = crate::host_version();
    let platform = format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH);
    let put = |id: &str, version: &str, builders: Vec<&BuilderInfo>, file: Option<&Path>| {
        let mut files = serde_json::Map::new();
        if let Some(file) = file {
            files.insert(platform.clone(), serde_json::json!([file]));
        }
        let manifest = serde_json::json!({
            "id": id,
            "version": version,
            "host_version": host_version,
            "builders": builders.into_iter().map(builder_json).collect::<Vec<_>>(),
            "files": files,
        });
        let path = out.join(format!("{id}.json"));
        disk.write_file(&path, format!("{manifest:#}\n").as_bytes())
            .map_err(io::Error::other)?;
        eprintln!("wrote {}", path.display());
        io::Result::Ok(())
    };
    let mut listed = Vec::new();
    for library in loaded {
        let file = std::path::absolute(&library.file)?;
        // What the file holds names it: a rebuilt plugin is a new version.
        let version: String = Sha256::digest(disk.read_file(&file).map_err(io::Error::other)?)[..6]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let mut published = false;
        for plugin in &library.plugins {
            let own: Vec<_> = all.iter().filter(|b| &b.plugin == plugin).collect();
            if own.is_empty() {
                continue;
            }
            listed.extend(own.iter().map(|b| b.builder.clone()));
            put(plugin, &version, own, Some(&file))?;
            published = true;
        }
        // A library without builders goes to the agents too: another plugin's
        // builder may need its classes, as a bake that loads a level does.
        if let (false, Some(plugin)) = (published, library.plugins.first()) {
            put(plugin, &version, Vec::new(), Some(&file))?;
        }
    }
    // The engine's builders are in the host itself.
    let engine: Vec<_> = all
        .iter()
        .filter(|b| !listed.contains(&b.builder))
        .collect();
    put(pulsar_cook_builders::PLUGIN_ID, &host_version, engine, None)
}
