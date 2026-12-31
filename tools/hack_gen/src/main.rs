//! Generates `tools/workspace_hack`: one pinned feature set for every crate inside the shared libraries.
//!
//! Cargo unifies a crate's features across everything in one build, and rustc treats a crate built
//! with other features as another crate. So a build of the editor alone and a build of the editor with
//! every plugin yield different shared libraries, and a library released from one cannot serve the
//! other. `pulsar_workspace_hack` depends on every crate inside the shared libraries with the union of
//! every feature anything in the workspace asks of it; the editor, and any build of a plugin that adds
//! `-p pulsar_workspace_hack`, then get the same crates whatever else is in the build.
//!
//! The hack also pins the few third-party crates outside the libraries that the editor would compile twice:
//! those whose features differ between the editor alone and the editor with every plugin.
//!
//! The union is read from cargo's own resolver (`cargo tree`), per platform, for the whole workspace with
//! dev dependencies: the editor, every plugin (as a library and linked), the tools, the examples and the
//! tests. A feature only a test asks for therefore ships too, so a feature of a crate inside the libraries
//! must only add code: what behaves differently in a test has to be switched on by the test.
//! The result does not depend on the machine: each platform is resolved with that platform as the host too,
//! as in a native build of it (see the library half of this tool).
//!
//! Run `cargo run -p hack_gen` after a dependency or feature change. With `--check` it changes no file and
//! fails when the committed manifest is out of date.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use engine_fs::virtual_fs;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// The shared libraries (one per owner repository); the crates inside them are what gets pinned.
const SHARED_LIBRARIES: &[&str] = &[
    "wgpui_dylib",
    "ui_dylib",
    "profiling_api",
    "reflection_dylib",
    "scenedb_api",
    "helio_dylib",
];

/// The implementation libraries every build of the editor selects beside it.
const IMPL_PACKAGES: &[&str] = &["scenedb_impl", "profiling_impl"];

/// What the SceneDB implementation library is built with by the tests and the examples.
const IMPL_FEATURES: &[&str] = &["scenedb_impl/gpu", "scenedb_impl/telemetry"];

/// The editor, as `just build` selects it (beside the implementation libraries).
const EDITOR_PACKAGE: &str = "pulsar_engine";

/// Plugins the editor links rather than loads: no library, no `dll` feature.
const LINKED_ROOTS: &[&str] = &["render_bps_plugin"];

/// A package as `cargo tree` prints it.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
struct Package {
    name: String,
    version: String,
    /// `None` for a registry crate; a git URL with its reference, or a path.
    source: Option<String>,
}

fn repo_root() -> PathBuf {
    // tools/hack_gen -> the repository root, without `..` or a verbatim prefix: cargo prints plain paths.
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .and_then(Path::parent)
        .unwrap_or(manifest)
        .to_path_buf()
}

/// The roots of the plugins that build as libraries.
fn plugin_roots(root: &Path) -> Result<Vec<String>> {
    let vendor = root.join("plugins").join("vendor");
    let mut roots = Vec::new();
    for entry in virtual_fs::list_dir(&vendor)? {
        let descriptor = vendor.join(&entry.name).join("pulsar-plugin.toml");
        if !entry.is_dir || !virtual_fs::is_file(&descriptor) {
            continue;
        }
        let text = virtual_fs::read_to_string(&descriptor)?;
        if let Some(name) = text
            .lines()
            .find_map(|line| line.strip_prefix("root = \"")?.strip_suffix('"'))
        {
            if !LINKED_ROOTS.contains(&name) {
                roots.push(name.to_owned());
            }
        }
    }
    roots.sort();
    Ok(roots)
}

/// One line of `cargo tree --prefix none -f "{p}|{f}"`: the package and its enabled features.
fn parse_line(line: &str) -> Option<(Package, Vec<String>)> {
    let line = line.trim().trim_end_matches(" (*)");
    let (package, features) = line.rsplit_once('|')?;
    let mut parts = package.splitn(3, ' ');
    let name = parts.next()?.to_owned();
    let version = parts.next()?.strip_prefix('v')?.to_owned();
    let mut source = None;
    if let Some(rest) = parts.next() {
        for group in rest.split(") (") {
            let group = group.trim_matches(|c| c == '(' || c == ')');
            if !group.is_empty() && group != "proc-macro" {
                source = Some(group.to_owned());
            }
        }
    }
    let features = features
        .split(',')
        .filter(|feature| !feature.is_empty())
        .map(str::to_owned)
        .collect();
    Some((
        Package {
            name,
            version,
            source,
        },
        features,
    ))
}

/// The platforms the engine and its plugins are released for. A dependency only some of them need goes in that
/// platform's own table: the hack must not make Windows compile `objc2`.
const TARGETS: &[&str] = &[
    "x86_64-unknown-linux-gnu",
    "x86_64-pc-windows-msvc",
    "i686-pc-windows-msvc",
    "aarch64-pc-windows-msvc",
    "aarch64-apple-darwin",
];

/// Every package of the resolve for `args` on `target` over the dependency `edges`, with each feature set it
/// has there: two when the copy for build scripts and the one for the target differ.
fn cargo_tree(
    root: &Path,
    target: &str,
    edges: &str,
    args: &[String],
) -> Result<BTreeMap<Package, BTreeSet<BTreeSet<String>>>> {
    let mut command = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    command
        .current_dir(root)
        .args([
            "tree", // CI forces colour on, and `parse_line` reads plain text.
            "--color", "never", "--target", target, "-e", edges, "--prefix", "none",
        ])
        .args(["-f", "{p}|{f}"])
        .args(args);
    // Build scripts and proc macros are resolved for the host: make that the target, not this machine.
    hack_gen::pretend_host(&mut command, &std::env::current_exe()?, target);
    let output = command.output()?;
    if !output.status.success() {
        return Err(format!(
            "cargo tree failed:\n{}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    let mut packages: BTreeMap<Package, BTreeSet<BTreeSet<String>>> = BTreeMap::new();
    for (package, features) in String::from_utf8(output.stdout)?
        .lines()
        .filter_map(parse_line)
    {
        packages
            .entry(package)
            .or_default()
            .insert(features.into_iter().collect());
    }
    Ok(packages)
}

/// Whether `package` comes from a registry or a git repository, not from a folder of this checkout.
fn is_third_party(package: &Package) -> bool {
    package.source.as_deref().is_none_or(|source| {
        source.starts_with("http") || source.starts_with("git+") || source.starts_with("registry")
    })
}

/// The third-party crates that the editor and the editor built with every plugin both compile, with other
/// features. They are outside the libraries, but Cargo compiles each of them, and everything above it, once
/// for `just build` and again for `just plugins`: one plugin's audio decoder once did that to the level editor.
fn split_by_plugins(root: &Path, target: &str, roots: &[String]) -> Result<BTreeSet<Package>> {
    let resolve = |plugins: &[String]| {
        let mut args: Vec<String> = Vec::new();
        let selected = [EDITOR_PACKAGE]
            .into_iter()
            .chain(IMPL_PACKAGES.iter().copied())
            .chain(plugins.iter().map(String::as_str));
        for package in selected {
            args.extend(["-p".into(), package.into()]);
        }
        let features: Vec<String> = plugins
            .iter()
            .map(|root| format!("{root}/dll"))
            .chain(IMPL_FEATURES.iter().map(|f| f.to_string()))
            .collect();
        args.extend(["--features".into(), features.join(",")]);
        // No dev dependencies: neither build takes them.
        cargo_tree(root, target, "normal,build", &args)
    };
    let editor = resolve(&[])?;
    let plugins = resolve(roots)?;
    // A crate with a second feature set for build scripts is left alone: one pin would merge the two, and put
    // the features of a build tool into the program.
    Ok(editor
        .into_iter()
        .filter(|(package, sets)| {
            is_third_party(package)
                && sets.len() == 1
                && plugins
                    .get(package)
                    .is_some_and(|others| others.len() == 1 && others != sets)
        })
        .map(|(package, _)| package)
        .collect())
}

/// The crates under `root_name` on `target`: every package reachable from it through normal and build
/// dependencies in cargo's own resolve for that platform (`cargo metadata --filter-platform`), as (name, version).
/// This is exact for membership: unlike `cargo tree` it lists no dependency a platform does not build, and
/// it sees the crates a feature enabled by any workspace member makes reachable.
fn closure_under(root: &Path, target: &str, root_name: &str) -> Result<BTreeSet<(String, String)>> {
    let output = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
        .current_dir(root)
        .args([
            "metadata",
            "--format-version",
            "1",
            "--filter-platform",
            target,
        ])
        .output()?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata failed:
{}",
            String::from_utf8_lossy(&output.stderr)
        )
        .into());
    }
    let metadata: serde_json::Value = serde_json::from_slice(&output.stdout)?;
    let mut package_of: BTreeMap<&str, (String, String)> = BTreeMap::new();
    for package in metadata["packages"].as_array().into_iter().flatten() {
        if let (Some(id), Some(name), Some(version)) = (
            package["id"].as_str(),
            package["name"].as_str(),
            package["version"].as_str(),
        ) {
            package_of.insert(id, (name.to_owned(), version.to_owned()));
        }
    }
    let mut deps_of: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for node in metadata["resolve"]["nodes"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let Some(id) = node["id"].as_str() else {
            continue;
        };
        let out = deps_of.entry(id).or_default();
        for dep in node["deps"].as_array().into_iter().flatten() {
            let wanted = dep["dep_kinds"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|kind| matches!(kind["kind"].as_str(), None | Some("build")));
            if let (true, Some(pkg)) = (wanted, dep["pkg"].as_str()) {
                out.push(pkg);
            }
        }
    }
    let mut stack: Vec<&str> = package_of
        .iter()
        .filter(|(_, (name, _))| name == root_name)
        .map(|(id, _)| *id)
        .collect();
    if stack.is_empty() {
        return Err(format!("no package named {root_name} in the workspace").into());
    }
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    while let Some(id) = stack.pop() {
        if seen.insert(id) {
            stack.extend(deps_of.get(id).into_iter().flatten());
        }
    }
    Ok(seen
        .into_iter()
        .filter_map(|id| package_of.get(id).cloned())
        .collect())
}

/// The dependency specification of `package` with its pinned features.
fn dependency(
    package: &Package,
    features: &BTreeSet<String>,
    root: &Path,
    renamed: bool,
) -> String {
    let features: Vec<String> = features.iter().map(|f| format!("\"{f}\"")).collect();
    let rename = if renamed {
        format!("package = \"{}\", ", package.name)
    } else {
        String::new()
    };
    let features = format!(
        "default-features = false, features = [{}]",
        features.join(", ")
    );
    match package.source.as_deref() {
        None => format!(
            "{{ {rename}version = \"={}\", {features} }}",
            package.version
        ),
        Some(source) if source.starts_with("http") || source.starts_with("git+") => {
            let source = source.trim_start_matches("git+");
            let (url, reference) = match source.split_once('#') {
                Some((before, _precise)) => before.split_once('?').unwrap_or((before, "")),
                None => source.split_once('?').unwrap_or((source, "")),
            };
            // `cargo tree` prints a reference percent-encoded (`helio%2Fv31.0.1`).
            let reference = reference.replace("%2F", "/").replace("%2f", "/");
            let reference = match reference.split_once('=') {
                Some(("rev", value)) => format!(", rev = \"{value}\""),
                Some(("branch", value)) => format!(", branch = \"{value}\""),
                Some(("tag", value)) => format!(", tag = \"{value}\""),
                _ => String::new(),
            };
            format!("{{ {rename}git = \"{url}\"{reference}, {features} }}")
        }
        Some(path) => {
            let path = Path::new(path);
            let relative = path
                .strip_prefix(root)
                .map(|rest| format!("../../{}", rest.to_string_lossy().replace('\\', "/")))
                .unwrap_or_else(|_| path.to_string_lossy().replace('\\', "/"));
            format!("{{ {rename}path = \"{relative}\", {features} }}")
        }
    }
}

/// `text` with LF line endings: Git for Windows checks files out with CRLF, the generated tables use LF.
fn with_lf(text: &str) -> String {
    text.replace("\r\n", "\n")
}

fn generate(root: &Path, header: &str) -> Result<String> {
    let roots = plugin_roots(root)?;
    let libraries: Vec<String> = SHARED_LIBRARIES.iter().map(|p| p.to_string()).collect();

    // The libraries are shared by every build, so they are built with every feature anything asks of them: the
    // whole workspace in one resolve (the editor, every plugin, the tools, the examples and the tests, dev
    // dependencies included). What is *inside the libraries* is every crate under
    // `sdk_roots` (which depends on all six) in the workspace's resolve for the platform, not in a libraries-only
    // graph: a feature a pinned crate has only in the union (`glam`'s `approx`) makes dependencies reachable that a
    // libraries-only graph lacks, and left out they were never pinned, so a plugin enabling one more feature of
    // one of them changed every hash above it (the plugin DLLs then imported a library file that no longer existed).
    //
    // Membership per platform comes from `cargo metadata --filter-platform`, which lists no crate a platform does
    // not build; `cargo tree` over-reports those (a Windows-only crate reached through an optional dependency), and
    // pinning one would compile it where it cannot build.
    //
    // The libraries themselves are not pinned, except the one with a feature that decides what is inside it: the
    // pins turn `pulsar_reflection/prims-gpui` on, and a `reflection_dylib` without its `gpui` then holds a second
    // copy of the UI framework (which does not link on macOS) instead of taking it from the UI libraries.
    let skip: Vec<&str> = libraries
        .iter()
        .map(String::as_str)
        .filter(|library| *library != "reflection_dylib")
        .chain(["sdk_roots", "pulsar_workspace_hack"])
        .collect();
    let mut union_args: Vec<String> = vec!["--workspace".into()];
    let mut features: Vec<String> = roots.iter().map(|r| format!("{r}/dll")).collect();
    // The editor that links every plugin (`--features link-plugins`) is a consumer too: its roots are built
    // without `dll`, so a feature of a crate inside the libraries that only that build asks for must be pinned
    // as well, or the libraries of the two builds (and every plugin library) would differ.
    features.push("pulsar_engine/link-plugins".to_owned());
    features.extend(IMPL_FEATURES.iter().map(|f| f.to_string()));
    union_args.extend(["--features".into(), features.join(",")]);

    // Per platform: what the build of that platform pulls from inside the libraries, with its features.
    let mut per_target: BTreeMap<&str, BTreeMap<Package, BTreeSet<String>>> = BTreeMap::new();
    for target in TARGETS {
        // What is inside the libraries on this platform: the crates under `sdk_roots`.
        let inside = closure_under(root, target, "sdk_roots")?;
        // And what the editor would otherwise compile twice.
        let split = split_by_plugins(root, target, &roots)?;
        // Their features: the union over the build every consumer is part of.
        let pinned = per_target.entry(target).or_default();
        for (package, enabled) in cargo_tree(root, target, "normal,build,dev", &union_args)? {
            let member = inside.contains(&(package.name.clone(), package.version.clone()));
            if (member && !skip.contains(&package.name.as_str())) || split.contains(&package) {
                pinned
                    .entry(package)
                    .or_default()
                    .extend(enabled.into_iter().flatten());
            }
        }
        if pinned.is_empty() {
            return Err(format!("no crates found under sdk_roots for {target}").into());
        }
    }

    // Identical on every platform: the plain table. Otherwise: the platform's own table.
    let mut all: BTreeSet<Package> = BTreeSet::new();
    for pinned in per_target.values() {
        all.extend(pinned.keys().cloned());
    }
    let mut common: BTreeMap<Package, BTreeSet<String>> = BTreeMap::new();
    let mut specific: BTreeMap<&str, BTreeMap<Package, BTreeSet<String>>> = BTreeMap::new();
    for package in &all {
        let sets: Vec<Option<&BTreeSet<String>>> =
            TARGETS.iter().map(|t| per_target[t].get(package)).collect();
        if sets.iter().all(|s| s.is_some() && *s == sets[0]) {
            common.insert(package.clone(), sets[0].cloned().unwrap_or_default());
        } else {
            for target in TARGETS {
                if let Some(features) = per_target[target].get(package) {
                    specific
                        .entry(target)
                        .or_default()
                        .insert(package.clone(), features.clone());
                }
            }
        }
    }

    // Two versions of one crate need distinct keys; a key is the same in every table.
    let mut keys: BTreeMap<String, Vec<&Package>> = BTreeMap::new();
    for package in &all {
        keys.entry(package.name.clone()).or_default().push(package);
    }
    let key_of = |package: &Package| -> (String, bool) {
        let renamed = keys[&package.name].len() > 1;
        let key = if renamed {
            format!(
                "{}-{}",
                package.name,
                package
                    .version
                    .replace(|c: char| !c.is_ascii_alphanumeric(), "_")
            )
        } else {
            package.name.clone()
        };
        (key, renamed)
    };
    let table = |pinned: &BTreeMap<Package, BTreeSet<String>>| -> String {
        let mut lines: Vec<String> = pinned
            .iter()
            .map(|(package, features)| {
                let (key, renamed) = key_of(package);
                format!("{key} = {}\n", dependency(package, features, root, renamed))
            })
            .collect();
        lines.sort();
        lines.concat()
    };
    // The same pins twice: as dependencies, and as build dependencies. Under resolver 2 the copy of a crate a
    // build script or proc-macro uses unifies its features apart from the copy the target code uses, so pinning
    // only the second leaves the first to whatever else a build asks for, and its hash (and everything built on
    // it) changes from one cargo invocation to the next.
    let mut body = table(&common);
    for (target, pinned) in &specific {
        body.push_str(&format!(
            "\n[target.{target}.dependencies]\n{}",
            table(pinned)
        ));
    }
    body.push_str(&format!("\n[build-dependencies]\n{}", table(&common)));
    for (target, pinned) in &specific {
        body.push_str(&format!(
            "\n[target.{target}.build-dependencies]\n{}",
            table(pinned)
        ));
    }
    Ok(format!("{header}{body}"))
}

fn main() -> Result<ExitCode> {
    // Cargo, started by us, asking the stand-in compiler about its host.
    if let Ok(host) = std::env::var(hack_gen::HOST_VAR) {
        return hack_gen::run_as_rustc(&host);
    }
    let check = std::env::args().any(|arg| arg == "--check");
    let root = repo_root();
    let manifest = root.join("tools").join("workspace_hack").join("Cargo.toml");
    // The engine depends on the hack, so resolving with the current hack would feed its own pins (every
    // platform's) back into the answer: resolve with it empty, and put the file back if only checking.
    let current = virtual_fs::read_to_string(&manifest).ok();
    let header = with_lf(&virtual_fs::read_to_string(
        &root
            .join("tools")
            .join("workspace_hack")
            .join("Cargo.toml.head"),
    )?);
    // Cargo rewrites the lockfile for the empty hack, dropping what the hack depends on: put it back as well. After
    // a regeneration the next cargo command brings it up to date.
    let lockfile = root.join("Cargo.lock");
    let locked = virtual_fs::read_to_string(&lockfile)?;
    virtual_fs::write_file(&manifest, header.as_bytes())?;
    let generated = generate(&root, &header);
    virtual_fs::write_file(&lockfile, locked.as_bytes())?;
    if check || generated.is_err() {
        if let Some(current) = &current {
            virtual_fs::write_file(&manifest, current.as_bytes())?;
        }
    }
    let generated = generated?;
    if check {
        if current.is_some_and(|current| with_lf(&current) == generated) {
            return Ok(ExitCode::SUCCESS);
        }
        return Err("tools/workspace_hack is out of date: run `cargo run -p hack_gen`".into());
    }
    virtual_fs::write_file(&manifest, generated.as_bytes())?;
    eprintln!("[hack_gen] wrote {}", manifest.display());
    Ok(ExitCode::SUCCESS)
}
