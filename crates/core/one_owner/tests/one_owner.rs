//! The tree keeps one owner per concept, and the check catches a copy.

#![expect(clippy::disallowed_methods)]

use one_owner::{copies, exceptions, read_tree, Source};

fn root() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../..")
        .canonicalize()
        .unwrap()
}

/// What the rule covers: the frame (the Helio submodule), every plugin and
/// Pulsar's engine crates.
const DIRS: &[&str] = &[
    "crates/renderer/helio/crates",
    "plugins/vendor",
    "crates/core",
    "crates/subsystems",
];

#[test]
fn every_cross_kind_concept_has_one_owner() {
    let sources = read_tree(&root(), DIRS);
    assert!(
        sources.iter().any(|s| s.path.ends_with("prelude.wgsl")),
        "the Helio submodule is not checked out"
    );
    // A plugin whose submodule is not checked out would pass unread.
    let unread: Vec<&str> = include_str!("../../../../.gitmodules")
        .lines()
        .filter_map(|l| {
            l.trim()
                .strip_prefix("path")?
                .trim_start()
                .strip_prefix('=')
        })
        .map(str::trim)
        .filter(|path| path.starts_with("plugins/vendor/"))
        .filter(|path| {
            !sources
                .iter()
                .any(|s| s.path.starts_with(&format!("{path}/")))
        })
        .collect();
    assert!(
        unread.is_empty(),
        "plugin submodules with no source read (`just submodule-init`): {unread:?}"
    );
    let recorded = exceptions(include_str!("../exceptions.txt"));
    let found = copies(&sources);
    let new: Vec<String> = found
        .iter()
        .filter(|c| !recorded.contains(&(c.path.clone(), c.symbol.clone())))
        .map(ToString::to_string)
        .collect();
    let gone: Vec<String> = recorded
        .iter()
        .filter(|(path, symbol)| !found.iter().any(|c| c.path == *path && c.symbol == *symbol))
        .map(|(path, symbol)| format!("{path} | {symbol}"))
        .collect();
    assert!(
        new.is_empty(),
        "private copies of another owner's concept (use the owner's api crate \
         or WGSL snippet instead):\n{}",
        new.join("\n")
    );
    assert!(
        gone.is_empty(),
        "exceptions.txt lists copies that are gone; remove them:\n{}",
        gone.join("\n")
    );
}

fn source(path: &str, text: &str) -> Source {
    Source {
        path: path.into(),
        text: text.into(),
    }
}

/// A planted copy of each kind is caught (a hash by its constants, whatever
/// its name or spelling); the owner's own use is not, nor a function with
/// only some of the constants or floats of their digits, nor a library a
/// plugin vendors.
#[test]
fn a_planted_copy_is_caught() {
    let frame = "crates/renderer/helio/crates";
    let tree = vec![
        // The frame's camera snippet and its key.
        source(
            &format!("{frame}/helio-core/src/shader/prelude.wgsl"),
            "struct Camera {\n    view: mat4x4<f32>,\n    proj: mat4x4<f32>,\n    view_proj: mat4x4<f32>,\n}\nconst MEDIA_NEAR: f32 = 0.5;\n\
             fn frame_hash(x: u32) -> u32 {\n    let s = x * 747796405u + 2891336453u;\n    let w = ((s >> ((s >> 28u) + 4u)) ^ s) * 277803737u;\n    return (w >> 22u) ^ w;\n}\n",
        ),
        source(
            &format!("{frame}/helio-frame-api/src/color.rs"),
            "pub const SCENE_COLOR: &str = \"pre_aa\";\n",
        ),
        source(
            &format!("{frame}/helio-frame-api/src/gbuffer.rs"),
            "pub const NORMAL: Contract<Texture> = Contract::texture(\n    \"gbuffer_normal\",\n    FORMAT,\n);\npub const PORT: &str = \"normal\";\n",
        ),
        // The frame reading its own key by name is the owner's business.
        source(
            &format!("{frame}/helio-spine/src/background.rs"),
            "fn reads(&self) -> &'static [&'static str] {\n    &[\"pre_aa\"]\n}\n",
        ),
        // A plugin's copies: the struct by name, by layout, a const, a key.
        source(
            "plugins/vendor/fog/feature/shaders/fog.wgsl",
            "struct Camera { view: mat4x4<f32>, proj: mat4x4<f32>, view_proj: mat4x4<f32> }\n\
             struct FogView {\n    view: mat4x4<f32>,\n    proj: mat4x4<f32>,\n    view_proj: mat4x4<f32>,\n}\n\
             const MEDIA_NEAR: f32 = 0.5;\nstruct FogOwn { a: u32, b: u32, c: u32 }\n\
             fn fog_rng(v: u32) -> u32 {\n    var h = v * 0x2c9277b5u + 2891336453u;\n    h = ((h >> ((h >> 28u) + 4u)) ^ h) * 277803737u;\n    return (h >> 22u) ^ h;\n}\n\
             fn fog_lcg(v: u32) -> u32 { return v * 747796405u + 2891336453u; }\n\
             fn fog_blur(v: f32) -> f32 { return v * 747796405.0 + 2891336453.0 + 277803737.0; }\n",
        ),
        // A library the plugin vendors as its own workspace links no frame.
        source(
            "plugins/vendor/fog/vendor/baker/src/rng.wgsl",
            "fn pcg(v: u32) -> u32 {\n    var h = v * 747796405u + 2891336453u;\n    h = ((h >> ((h >> 28u) + 4u)) ^ h) * 277803737u;\n    return (h >> 22u) ^ h;\n}\n",
        ),
        source(
            "plugins/vendor/fog/feature/src/lib.rs",
            "fn run(r: &Registry) {\n    let v = r.get(helio_core::ResourceKey::new(\"pre_aa\"));\n    let label = Some(\"pre_aa\"); // a label is no key\n    let sent = analyzer.read(cx).did_open_file(&path, \"pre_aa\"); // nor what another call takes\n}\n#[gpu(buffer = \"pre_aa\")]\nstruct Row;\n",
        ),
        // A plugin pass's resource list names the key; a function that
        // merely shares the name `reads` matches names of its own.
        source(
            "plugins/vendor/fog/feature/src/pass.rs",
            "fn reads(&self) -> &'static [&'static str] {\n    &[\"pre_aa\"]\n}\n",
        ),
        source(
            "plugins/vendor/fog/component/src/lib.rs",
            "pub fn reads(&self, name: &str) -> bool {\n    match name {\n        \"pre_aa\" => true,\n        _ => false,\n    }\n}\n",
        ),
        // A typed port's label is the pass's own word; what the contract
        // beside it names is not.
        source(
            "plugins/vendor/fog/feature/src/ports.rs",
            "fn declare(io: &mut Io) {\n    let normal = io.read(\"normal\", gbuffer::NORMAL);\n    let out = io.write(\"normal\", FOG, Access::ColorAttachment);\n    let old = io.read(\"normal\", key(\"pre_aa\"));\n}\n",
        ),
        // The fields of a JSON message are the message's own words; a key
        // beside the message is not.
        source(
            "plugins/vendor/fog/editor/src/remote.rs",
            "fn send(&self) {\n    self.write(&json!({ \"pre_aa\": call(1), \"id\": 2 }));\n}\n",
        ),
        source(
            "plugins/vendor/fog/editor/src/upload.rs",
            "fn send(&self) {\n    pool.write_buffer(json!({ \"id\": call(1) }), \"pre_aa\");\n}\n",
        ),
        source(
            "plugins/vendor/fog/api/src/lib.rs",
            "pub const FOG: Contract<Texture> = Contract::texture(\"fog_light\", FORMAT);\nconst NORMAL: Contract<Texture> = Contract::texture(\n    \"gbuffer_normal\",\n    FORMAT,\n);\n",
        ),
        // Test code may name what it likes.
        source(
            "plugins/vendor/fog/feature/tests/fog.rs",
            "let v = r.get(ResourceKey::new(\"pre_aa\"));\n",
        ),
    ];
    let found: Vec<String> = copies(&tree)
        .iter()
        .map(|c| format!("{} | {}", c.path, c.symbol))
        .collect();
    assert_eq!(
        found,
        [
            "plugins/vendor/fog/api/src/lib.rs | \"gbuffer_normal\"",
            "plugins/vendor/fog/editor/src/upload.rs | \"pre_aa\"",
            "plugins/vendor/fog/feature/shaders/fog.wgsl | const MEDIA_NEAR",
            "plugins/vendor/fog/feature/shaders/fog.wgsl | fn fog_rng",
            "plugins/vendor/fog/feature/shaders/fog.wgsl | struct Camera",
            "plugins/vendor/fog/feature/shaders/fog.wgsl | struct FogView",
            "plugins/vendor/fog/feature/src/lib.rs | \"pre_aa\"",
            "plugins/vendor/fog/feature/src/pass.rs | \"pre_aa\"",
            "plugins/vendor/fog/feature/src/ports.rs | \"pre_aa\"",
        ]
    );
}
