//! A miniature engine checkout and project, built in a temp directory. The
//! engine's crates are stubs with only path dependencies, so Cargo resolves
//! everything offline.

#![allow(dead_code)]

pub mod packages;

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

pub fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// Store `module_json` as the compiled module of the class whose folder is
/// `class_dir`, in its project's module store.
pub fn write_module(class_dir: &Path, module_json: &str) {
    std::fs::create_dir_all(class_dir).unwrap();
    let (entry, store) = pulsar_class::ModuleStore::for_class_dir(class_dir).unwrap();
    store
        .write(&entry, "stub", String::new(), module_json.as_bytes())
        .unwrap();
}

pub fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

pub fn cargo() -> Command {
    Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
}

/// A stub library package.
fn stub(root: &Path, dir: &str, name: &str, manifest_tail: &str) {
    write(
        &root.join(dir).join("Cargo.toml"),
        &format!(
            "[package]\nname = \"{name}\"\nversion.workspace = true\nedition.workspace = true\n\n\
             [lints]\nworkspace = true\n\n{manifest_tail}"
        ),
    );
    write(&root.join(dir).join("src/lib.rs"), "");
}

/// Stub crates the game crate names, at `crates/<name>`.
const STUBS: &[&str] = &[
    "pulsar_pie_abi",
    "tracing",
    "engine_class_derive",
    "inventory",
    "pulsar_reflection",
    "pulsar_scenedb",
    "pulsar_script_vm",
    "pulsar_world_registry",
    "serde",
    "serde_json",
    "unused_editor",
    "hot_link",
];

pub struct Engine {
    pub root: PathBuf,
}

impl Engine {
    pub fn new(root: PathBuf) -> Self {
        let engine = Self { root };
        let r = &engine.root;
        let mut deps = String::new();
        for name in STUBS {
            let _ = writeln!(deps, "{name} = {{ path = \"crates/{name}\" }}");
        }
        write(
            &r.join("Cargo.toml"),
            &format!(
                r#"[workspace]
resolver = "2"
metadata.pulsar.sdk-files = ["shared/embedded.txt", "shared/models"]
metadata.pulsar.sdk-left-out = ["crates/pulsar_game/editor_fonts"]
members = ["crates/*", "plugins/lights", "plugins/lights/component", "plugins/lights/editor", "plugins/tool", "plugins/weight", "plugins/sparkle"]
# A workspace of its own (as the renderer submodule is): its crates inherit
# from it, not from this one. A test may write the engine's own manifest, which
# says its version, below crates/core.
exclude = ["renderer", "crates/core"]

[workspace.package]
version = "0.4.0"
edition = "2021"

[workspace.lints.rust]
unsafe_code = "forbid"

[workspace.dependencies]
lights_component = {{ path = "plugins/lights/component" }}
pulsar_game = {{ path = "crates/pulsar_game" }}
render = {{ path = "renderer/crates/render" }}
tracing-subscriber = {{ path = "crates/tracing-subscriber" }}
lights_plugin = {{ path = "plugins/lights" }}
tool_plugin = {{ path = "plugins/tool" }}
weight_plugin = {{ path = "plugins/weight" }}
sparkle_plugin = {{ path = "plugins/sparkle" }}
{deps}
[patch."https://example.com/upstream"]
tracing = {{ path = "crates/tracing" }}
unused_editor = {{ path = "crates/unused_editor" }}

[profile.dev.package]
tracing = {{ opt-level = 3 }}
not_in_the_game = {{ opt-level = 3 }}
"#
            ),
        );
        for name in STUBS {
            stub(r, &format!("crates/{name}"), name, "");
        }
        stub(r, "crates/serde", "serde", "[features]\nderive = []\n");
        // A proc-macro: `cargo tree` prints these differently.
        stub(
            r,
            "crates/engine_class_derive",
            "engine_class_derive",
            "[lib]\nproc-macro = true\n",
        );
        stub(
            r,
            "crates/tracing-subscriber",
            "tracing-subscriber",
            "[features]\nfmt = []\nenv-filter = []\n",
        );
        stub(
            r,
            "crates/pulsar_game",
            "pulsar_game",
            "[features]\ndefault = [\"client\"]\nclient = [\"dep:render\"]\n\
             hot-reload = [\"dep:hot_link\"]\n\n\
             [dependencies]\ntracing.workspace = true\nserde = { workspace = true }\n\
             serde_json.workspace = true\ninventory.workspace = true\n\
             render = { workspace = true, optional = true }\n\
             hot_link = { workspace = true, optional = true }\n\n\
             [dev-dependencies]\nunused_editor.workspace = true\n",
        );
        write(
            &r.join("renderer/Cargo.toml"),
            "[workspace]\nresolver = \"2\"\nmembers = [\"crates/*\"]\n\n\
             [workspace.package]\nversion = \"7.0.0\"\nedition = \"2021\"\n\n\
             [workspace.dependencies]\nrender_core = { path = \"crates/render_core\" }\n",
        );
        write(
            &r.join("renderer/crates/render/Cargo.toml"),
            "[package]\nname = \"render\"\nversion.workspace = true\nedition.workspace = true\n\n\
             [dependencies]\nrender_core.workspace = true\n",
        );
        write(&r.join("renderer/crates/render/src/lib.rs"), "");
        write(
            &r.join("renderer/crates/render_core/Cargo.toml"),
            "[package]\nname = \"render_core\"\nversion.workspace = true\nedition.workspace = true\n",
        );
        write(&r.join("renderer/crates/render_core/src/lib.rs"), "");
        // Not mirrored: tests, build output, version control.
        write(
            &r.join("crates/pulsar_game/tests/t.rs"),
            "#[test] fn t() {}",
        );
        write(&r.join("crates/pulsar_game/target/junk.bin"), "junk");
        write(&r.join("crates/pulsar_game/.git/HEAD"), "ref");
        write(&r.join("crates/pulsar_game/shaders/sky.wgsl"), "// data");
        // Not mirrored either: what no build reads, and what `sdk-left-out` names.
        write(&r.join("crates/pulsar_game/regression/sky.png"), "picture");
        write(&r.join("crates/pulsar_game/docs/sky.md"), "# Sky");
        write(&r.join("crates/pulsar_game/docs/images/sky.png"), "picture");
        write(&r.join("crates/pulsar_game/editor_fonts/ja.ttf"), "font");

        stub(
            r,
            "plugins/lights",
            "lights_plugin",
            "[features]\ndefault = [\"gpu\"]\ngpu = [\"dep:render\", \"lights_component/gpu\"]\n\
             editor = [\"dep:lights_editor\"]\n\n[dependencies]\n\
             lights_component = { path = \"component\", default-features = false }\n\
             lights_editor = { path = \"editor\", optional = true }\n\
             render = { workspace = true, optional = true }\n",
        );
        write(
            &r.join("plugins/lights/pulsar-plugin.toml"),
            "id = \"pulsar.lights\"\nname = \"Lights\"\nroot = \"lights_plugin\"\n",
        );
        stub(
            r,
            "plugins/lights/component",
            "lights_component",
            "[features]\ndefault = [\"gpu\"]\ngpu = []\n",
        );
        stub(
            r,
            "plugins/lights/editor",
            "lights_editor",
            "[dependencies]\nunused_editor.workspace = true\n",
        );
        stub(r, "plugins/tool", "tool_plugin", "");
        write(
            &r.join("plugins/tool/pulsar-plugin.toml"),
            "id = \"pulsar.tool\"\nname = \"Tool\"\nroot = \"tool_plugin\"\neditor_only = true\n",
        );
        // A plugin that only draws: a dedicated server leaves it out.
        stub(
            r,
            "plugins/sparkle",
            "sparkle_plugin",
            "[dependencies]\nrender.workspace = true\n",
        );
        write(
            &r.join("plugins/sparkle/pulsar-plugin.toml"),
            "id = \"pulsar.sparkle\"\nname = \"Sparkle\"\nroot = \"sparkle_plugin\"\nclient_only = true\n",
        );
        // A plugin of one crate, which its components are in.
        stub(r, "plugins/weight", "weight_plugin", "");
        write(
            &r.join("plugins/weight/pulsar-plugin.toml"),
            "id = \"pulsar.weight\"\nname = \"Weight\"\nroot = \"weight_plugin\"\n\
             provides = [{ id = \"pulsar.weight.classes\", kind = \"class\", \
             members = [\"WeightComponent\"] }]\n",
        );
        // A plugin in the workspace that the engine does not install (a
        // test fixture): never a game's.
        stub(r, "crates/fixture_plugin", "fixture_plugin", "");
        write(
            &r.join("crates/fixture_plugin/pulsar-plugin.toml"),
            "id = \"pulsar.fixture\"\nname = \"Fixture\"\nroot = \"fixture_plugin\"\n",
        );
        write(&r.join("shared/embedded.txt"), "embedded");
        write(&r.join("shared/models/cube.obj"), "cube");
        // The engine's installed set.
        stub(
            r,
            "crates/installed_plugins",
            "installed_plugins",
            "[dependencies]\nlights_plugin.workspace = true\nweight_plugin.workspace = true\n\
             sparkle_plugin.workspace = true\ntool_plugin = { workspace = true, optional = true }\n\n\
             [dev-dependencies]\nfixture_plugin = { path = \"../fixture_plugin\" }\n",
        );
        engine.lock();
        engine
    }

    /// Regenerate the engine's lockfile (offline: every dependency is a path).
    pub fn lock(&self) {
        let status = cargo()
            .args(["generate-lockfile", "--offline", "--manifest-path"])
            .arg(self.root.join("Cargo.toml"))
            .status()
            .unwrap();
        assert!(status.success(), "the fixture engine resolves");
    }
}

/// A project named "Star Fall" with one scripts crate.
pub fn project(root: &Path) {
    write(
        &root.join("Pulsar.toml"),
        "[project]\nname = \"Star Fall\"\nversion = \"1.2.0\"\n",
    );
    write(
        &root.join("scripts/fall/Cargo.toml"),
        "[package]\nname = \"fall_scripts\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n\
         [dependencies]\npulsar_game = { workspace = true }\n",
    );
    write(&root.join("scripts/fall/src/lib.rs"), "");
}

/// Every file under `dir`, relative, with its content.
pub fn tree(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for entry in std::fs::read_dir(&d).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let rel = path
                    .strip_prefix(dir)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.push((rel, std::fs::read(&path).unwrap()));
            }
        }
    }
    out.sort();
    out
}

/// A stand-in language for the classes of these tests (a kernel crate's tests
/// never link a plugin): its class marker is `graph_save.json`, and it reads
/// the class's compile target from that file as a real language would from
/// wherever it keeps it.
pub struct StubLanguage;

impl pulsar_language::ScriptLanguage for StubLanguage {
    fn compile_target(&self, class_dir: &Path) -> Result<Option<String>, String> {
        #[derive(serde::Deserialize)]
        struct Source {
            #[serde(default)]
            compile_target: Option<String>,
        }
        let file = class_dir.join("graph_save.json");
        let Ok(text) = std::fs::read_to_string(&file) else {
            return Ok(None);
        };
        serde_json::from_str::<Source>(&text)
            .map(|source| source.compile_target)
            .map_err(|error| format!("{}: {error}", file.display()))
    }
}

/// Lists the files it is given, so the test sees what reached the language.
fn stub_crate_root(sources: &pulsar_language::NativeSources) -> pulsar_language::NativeRoot {
    pulsar_language::NativeRoot {
        code: sources
            .files
            .iter()
            .map(|file| format!("// {}/{file}\n", sources.dir))
            .collect(),
        problems: Vec::new(),
    }
}

pulsar_plugins::inventory::submit! {
    pulsar_language::NativeLanguage {
        origin: pulsar_plugins::engine_origin!(),
        language: "stub",
        crate_root: stub_crate_root,
    }
}

fn stub_compiler() -> std::sync::Arc<dyn pulsar_language::ScriptLanguage> {
    std::sync::Arc::new(StubLanguage)
}

pulsar_plugins::inventory::submit! {
    pulsar_language::Language {
        origin: pulsar_plugins::engine_origin!(),
        id: "stub",
        display_name: "Stub",
        file_extensions: &["stub"],
        language_ids: &[],
        highlight_id: "",
        class_markers: &["graph_save.json"],
        config_files: &[],
        compiler: Some(stub_compiler),
        server: None,
    }
}
