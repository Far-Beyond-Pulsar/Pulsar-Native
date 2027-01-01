//! Parses and validates the WGSL of every plugin, as far as a file's text goes,
//! and translates each module to HLSL and MSL, so a shader that only DirectX or
//! Metal would refuse fails here too. A module with pipeline overrides is
//! validated only.
//!
//! Helio's walk (`helio/tests/wgsl_validation.rs`) covers Helio's own crates.
//! This one covers `plugins/vendor/`, expanding each shader with the snippets the
//! plugins and Helio declare (`wgsl_snippet!`), so it is validated as
//! `helio_core::shader` would give it to the device.
//!
//! Many plugin shaders are pieces their crate assembles in Rust and do not
//! stand alone. `plugin_shaders/composed.txt` names them: they are not checked
//! here, only where their pipeline is created (`pipelines_on_device`, or the
//! plugin's own tests). Every other shader with an entry point must validate. A
//! new shader is checked unless it is added to the list, and a listed one that
//! now validates, or is gone, must be taken off it.

#![expect(clippy::disallowed_methods)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use helio_core::shader::{resolve_with, ShaderSnippet};
use naga::back::{hlsl, msl};
use naga::valid::{Capabilities, ModuleInfo, ValidationFlags, Validator};

const COMPOSED: &str = include_str!("plugin_shaders/composed.txt");

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("plugins/installed is two below the root")
        .to_path_buf()
}

fn files(dir: &Path, extension: &str, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().is_some_and(|name| name != "target") {
                files(&path, extension, out);
            }
        } else if path.extension().is_some_and(|e| e == extension) {
            out.push(path);
        }
    }
}

struct Snippet {
    marker: &'static str,
    source: &'static str,
    /// The file that declares it.
    declared_in: PathBuf,
}

/// Every `wgsl_snippet!(marker, "file.wgsl")` in `sources`, the marker written
/// out or named by a string constant.
fn snippets(sources: &[PathBuf]) -> Vec<Snippet> {
    let texts: Vec<(&PathBuf, String)> = sources
        .iter()
        .filter_map(|path| Some((path, std::fs::read_to_string(path).ok()?)))
        .collect();
    let mut constants = BTreeMap::new();
    let mut constants_of = BTreeMap::new();
    for (path, text) in &texts {
        for declaration in text.split("const ").skip(1) {
            let Some((name, rest)) = declaration.split_once(": &str =") else {
                continue;
            };
            if let Some(value) = rest.trim_start().strip_prefix('"') {
                if let Some((value, _)) = value.split_once('"') {
                    let name = name.trim().to_string();
                    constants_of.insert((*path, name.clone()), value.to_string());
                    constants.insert(name, value.to_string());
                }
            }
        }
    }
    let mut found = Vec::new();
    for (path, text) in &texts {
        for call in text.split("wgsl_snippet!(").skip(1) {
            let Some((marker, rest)) = call.split_once(',') else {
                continue;
            };
            let marker = marker.trim();
            let marker = match marker.strip_prefix('"') {
                Some(written) => written.trim_end_matches('"').to_string(),
                None => {
                    // More than one file has a `MARKER`: a file's own comes first.
                    let name = marker.rsplit("::").next().unwrap_or(marker);
                    let own = constants_of.get(&(*path, name.to_string()));
                    match own.or_else(|| constants.get(name)) {
                        Some(value) => value.clone(),
                        None => continue,
                    }
                }
            };
            let Some(file) = rest.split('"').nth(1) else {
                continue;
            };
            let Ok(source) = std::fs::read_to_string(path.parent().unwrap().join(file)) else {
                continue;
            };
            if marker.starts_with("//!use ") {
                found.push(Snippet {
                    marker: marker.leak(),
                    source: source.leak(),
                    declared_in: (*path).clone(),
                });
            }
        }
    }
    found
}

/// The snippets a shader of `plugin` takes: one for each marker, the plugin's
/// own where more than one crate declares it.
fn for_plugin(all: &[Snippet], plugin: &Path) -> Vec<ShaderSnippet> {
    let mut chosen: BTreeMap<&str, &Snippet> = BTreeMap::new();
    for snippet in all {
        let slot = chosen.entry(snippet.marker).or_insert(snippet);
        if !slot.declared_in.starts_with(plugin) && snippet.declared_in.starts_with(plugin) {
            *slot = snippet;
        }
    }
    chosen
        .values()
        .map(|snippet| ShaderSnippet::new(snippet.marker, snippet.source))
        .collect()
}

/// Parse and validate a shader, then translate it as DirectX 12 and Metal
/// would, so a shader that only they refuse fails here, on any system, with
/// its file's name.
fn check(source: &str) -> Result<(), String> {
    let module = naga::front::wgsl::parse_str(source).map_err(|e| e.emit_to_string(source))?;
    let info = Validator::new(ValidationFlags::all(), Capabilities::all())
        .validate(&module)
        .map_err(|e| format!("{e:?}"))?;
    // A shader with overridable constants is translated with the values a
    // pipeline gives it, which are not known here.
    if !module.overrides.is_empty() {
        return Ok(());
    }
    to_hlsl(&module, &info).map_err(|e| format!("DirectX 12 (HLSL): {e}"))?;
    to_msl(&module, &info).map_err(|e| format!("Metal (MSL): {e}"))
}

fn to_hlsl(module: &naga::Module, info: &ModuleInfo) -> Result<(), String> {
    let options = hlsl::Options {
        shader_model: hlsl::ShaderModel::V6_5,
        ..Default::default()
    };
    let mut out = String::new();
    hlsl::Writer::new(&mut out, &options, &hlsl::PipelineOptions::default())
        .write(module, info, None)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn to_msl(module: &naga::Module, info: &ModuleInfo) -> Result<(), String> {
    let options = msl::Options {
        lang_version: (3, 0),
        ..Default::default()
    };
    msl::write_string(module, info, &options, &msl::PipelineOptions::default())
        .map(|_| ())
        .map_err(|e| e.to_string())
}

#[test]
fn every_plugin_shader_validates_or_is_listed_as_composed() {
    let root = root();
    let vendor = root.join("plugins/vendor");
    let mut sources = Vec::new();
    files(&vendor, "rs", &mut sources);
    files(
        &root.join("crates/renderer/helio/crates"),
        "rs",
        &mut sources,
    );
    sources.sort();
    let all = snippets(&sources);
    assert!(all.len() > 50, "only {} snippets found", all.len());

    let mut shaders = Vec::new();
    files(&vendor, "wgsl", &mut shaders);
    shaders.sort();
    let mut composed: BTreeSet<&str> = COMPOSED
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .collect();

    let mut failures = Vec::new();
    let mut checked = 0usize;
    for path in &shaders {
        let source = std::fs::read_to_string(path).expect("shader should be readable");
        // A file with no entry point is a piece of another shader.
        if !["@vertex", "@fragment", "@compute"]
            .iter()
            .any(|stage| source.contains(stage))
        {
            continue;
        }
        let relative = path.strip_prefix(&vendor).unwrap();
        let name = relative.to_string_lossy().replace('\\', "/");
        let plugin = vendor.join(relative.components().next().unwrap());
        let result = check(&resolve_with(&source, &for_plugin(&all, &plugin)));
        match (composed.remove(name.as_str()), result) {
            (false, Ok(())) => checked += 1,
            (false, Err(error)) => failures.push(format!("{name}:\n{error}")),
            (true, Ok(())) => failures.push(format!(
                "{name}: validates on its own now; take it off plugin_shaders/composed.txt"
            )),
            (true, Err(_)) => {}
        }
    }
    failures.extend(
        composed
            .iter()
            .map(|name| format!("{name}: listed in plugin_shaders/composed.txt, but not found")),
    );
    println!("{checked} plugin shaders validated");
    assert!(checked > 40, "only {checked} shaders validated");
    assert!(
        failures.is_empty(),
        "{} plugin shaders:\n\n{}",
        failures.len(),
        failures.join("\n\n")
    );
}
