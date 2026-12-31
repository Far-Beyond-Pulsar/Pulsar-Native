//! What the plugins of a package would add and need, read from its files.
//!
//! Only TOML is read. Nothing is resolved by Cargo, built or run, so the lists
//! hold what the plugins' own manifests name: not what those crates depend on
//! in turn.

use std::collections::{BTreeMap, BTreeSet};

use pulsar_plugins::{External, PluginDescriptor, DESCRIPTOR_FILE};

use crate::id::is_commit;
use crate::manifest::{overlap, Declared};
use crate::{refused, Error, Result};

const CARGO: &str = "Cargo.toml";
const MAX_TOML: usize = 256 * 1024;
const MAX_CRATES: usize = 64;

/// One plugin a package would add.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginListing {
    pub package: String,
    /// Its folder in the package.
    pub folder: String,
    pub id: String,
    pub name: String,
    pub description: String,
    pub enabled_by_default: bool,
    pub client_only: bool,
    /// Its root crate first, then the package's crates that one uses.
    pub crates: Vec<CrateListing>,
    /// Taken from the engine (`{ workspace = true }`).
    pub engine_crates: BTreeSet<String>,
    /// From crates.io, as written: the version that would be built, and what
    /// those crates need, is Cargo's to work out.
    pub registry_crates: BTreeSet<RegistryCrate>,
    pub git_crates: BTreeSet<GitCrate>,
    /// Contracts of other plugins, and whether it works without each.
    pub requires: Vec<(String, bool)>,
    pub provides: Vec<String>,
    /// Files of someone else's it would ask to download.
    pub external: Vec<ExternalListing>,
}

/// A crate inside the package.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrateListing {
    pub name: String,
    pub folder: String,
    /// Its build script, which runs when it is built.
    pub build_script: Option<String>,
    /// Runs inside the compiler when anything that uses it is built.
    pub proc_macro: bool,
    /// The native library it says it links.
    pub links: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RegistryCrate {
    pub name: String,
    pub version: String,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct GitCrate {
    pub name: String,
    pub url: String,
    pub rev: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExternalListing {
    pub name: String,
    pub vendor: String,
    pub version: String,
    pub host: String,
    pub bytes: u64,
}

impl ExternalListing {
    pub fn of(external: &External) -> Self {
        Self {
            name: external.name.clone(),
            vendor: external.vendor.clone(),
            version: external.version.clone(),
            host: external.host().to_owned(),
            bytes: external
                .files
                .iter()
                .fold(external.license.size, |sum, f| sum.saturating_add(f.size)),
        }
    }
}

/// The host the code at `source` comes from, when that is neither github.com
/// nor crates.io. `source` is a git address, or a source as a `Cargo.lock`
/// writes it (`git+https://…`, `registry+https://…`).
pub fn other_host(source: &str) -> Option<&str> {
    // crates.io by its git index and by its sparse one.
    const KNOWN: [&str; 2] = ["github.com", "index.crates.io"];
    let address = source.split_once("://").map_or(source, |(_, rest)| rest);
    let host = address.split(['/', '?', '#']).next().unwrap_or(address);
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    (!KNOWN.iter().any(|known| host.eq_ignore_ascii_case(known))).then_some(host)
}

pub(crate) struct Code {
    pub(crate) plugins: Vec<PluginListing>,
    /// The folders whose files are source to build: plugins and crates.
    pub(crate) roots: BTreeSet<String>,
}

/// One `Cargo.toml` of the package.
struct Crate {
    listing: CrateListing,
    /// Folders of the package it depends on by path.
    local: Vec<String>,
    engine: BTreeSet<String>,
    registry: BTreeSet<RegistryCrate>,
    git: BTreeSet<GitCrate>,
}

/// The plugins `declared` names, among `files` of the package.
pub(crate) fn read(
    declared: &Declared,
    files: &BTreeSet<&str>,
    read: &mut dyn FnMut(&str) -> Result<Vec<u8>>,
) -> Result<Code> {
    let package = &declared.manifest.id;
    // Folders that are shown to the project or copied into it hold no code.
    let data: Vec<&str> = Some(declared.manifest.content.as_str())
        .filter(|content| !content.is_empty())
        .into_iter()
        .chain(declared.manifest.samples.iter().map(|s| s.path.as_str()))
        .collect();
    let mut text = |path: &str| -> Result<String> {
        if !files.contains(path) {
            return refused(format!("`{package}` has no `{path}`"));
        }
        let bytes = read(path)?;
        if bytes.len() > MAX_TOML {
            return refused(format!("`{path}` is too large"));
        }
        String::from_utf8(bytes).map_err(|_| Error::Refused(format!("`{path}` is not text")))
    };

    let mut plugins = Vec::new();
    let mut roots = BTreeSet::new();
    let mut ids = BTreeSet::new();
    // Crate name to its folder: two folders cannot hold one name.
    let mut names: BTreeMap<String, String> = BTreeMap::new();
    for folder in &declared.plugins {
        let path = format!("{folder}/{DESCRIPTOR_FILE}");
        let descriptor = PluginDescriptor::parse(&text(&path)?)
            .or_else(|error| refused(format!("`{path}`: {error}")))?;
        check_plugin(&descriptor, &path)?;
        if !ids.insert(descriptor.id.clone()) {
            return refused(format!(
                "`{package}` holds two plugins with the id `{}`",
                descriptor.id
            ));
        }
        let mut listing = PluginListing {
            package: package.clone(),
            folder: folder.clone(),
            id: descriptor.id.clone(),
            name: descriptor.name.clone(),
            description: descriptor.description.clone(),
            enabled_by_default: descriptor.enabled_by_default,
            client_only: descriptor.client_only,
            crates: Vec::new(),
            engine_crates: BTreeSet::new(),
            registry_crates: BTreeSet::new(),
            git_crates: BTreeSet::new(),
            requires: descriptor
                .requires
                .iter()
                .map(|r| (r.id.clone(), r.optional))
                .collect(),
            provides: descriptor.provides.iter().map(|p| p.id.clone()).collect(),
            external: descriptor
                .external
                .iter()
                .map(ExternalListing::of)
                .collect(),
        };
        roots.insert(folder.clone());
        let mut pending = vec![folder.clone()];
        let mut seen = BTreeSet::new();
        while let Some(dir) = pending.pop() {
            if !seen.insert(dir.clone()) {
                continue;
            }
            if seen.len() > MAX_CRATES {
                return refused(format!("`{package}` has too many crates"));
            }
            if let Some(other) = data.iter().find(|other| overlap(&dir, other)) {
                return refused(format!(
                    "`{package}`: the crate folder `{dir}` and `{other}` overlap"
                ));
            }
            let manifest = text(&format!("{dir}/{CARGO}"))?;
            let krate = read_crate(&dir, &manifest, files)?;
            let name = &krate.listing.name;
            if names
                .insert(name.clone(), dir.clone())
                .is_some_and(|other| other != dir)
            {
                return refused(format!("`{package}` has two crates named `{name}`"));
            }
            if dir == *folder && *name != descriptor.root {
                return refused(format!(
                    "`{path}` names the root crate `{}`, but the package in `{dir}` is `{name}`",
                    descriptor.root
                ));
            }
            pending.extend(krate.local);
            listing.engine_crates.extend(krate.engine);
            listing.registry_crates.extend(krate.registry);
            listing.git_crates.extend(krate.git);
            roots.insert(dir);
            listing.crates.push(krate.listing);
        }
        plugins.push(listing);
    }
    Ok(Code { plugins, roots })
}

fn check_plugin(descriptor: &PluginDescriptor, path: &str) -> Result<()> {
    let id = &descriptor.id;
    let plain = id.len() <= 64
        && !id.ends_with('.')
        && !id.starts_with('.')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
    let lower = id.to_ascii_lowercase();
    if !plain {
        return refused(format!("`{path}`: `{id}` is not a plugin id"));
    }
    if lower == "pulsar" || lower.starts_with("pulsar.") {
        return refused(format!(
            "`{path}`: ids starting `pulsar.` belong to the engine"
        ));
    }
    if descriptor.editor_only {
        return refused(format!(
            "`{path}`: it is marked `editor_only`, which a package's plugin cannot be: remove that, \
             and put its editor tools behind a feature `editor` of its root crate"
        ));
    }
    Ok(())
}

/// `relative` from the folder `from`, when it stays below the package's root.
/// A backslash or a colon could be an absolute path or another machine on
/// Windows.
fn inside(from: &str, relative: &str) -> Option<String> {
    if relative.is_empty() || relative.starts_with('/') || relative.contains(['\\', ':']) {
        return None;
    }
    let mut parts: Vec<&str> = from.split('/').collect();
    for part in relative.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

const DEPENDENCY_TABLES: &[&str] = &[
    "dependencies",
    "dev-dependencies",
    "dev_dependencies",
    "build-dependencies",
    "build_dependencies",
];

/// The other tables a crate of a package may have. `[workspace]`, `[patch]`,
/// `[replace]` and nightly features are not among them.
const CRATE_TABLES: &[&str] = &[
    "package", "target", "features", "lib", "bin", "example", "test", "bench", "lints", "profile",
    "badges",
];

fn read_crate(dir: &str, text: &str, files: &BTreeSet<&str>) -> Result<Crate> {
    let file = format!("{dir}/{CARGO}");
    let bad = |why: String| Error::Refused(format!("`{file}`: {why}"));
    let manifest: toml::Table = toml::from_str(text).map_err(|e| bad(e.to_string()))?;
    if let Some(key) = manifest.keys().find(|key| {
        !CRATE_TABLES.contains(&key.as_str()) && !DEPENDENCY_TABLES.contains(&key.as_str())
    }) {
        return Err(bad(format!(
            "`{key}` is not something a package's crate may have"
        )));
    }
    let package = manifest
        .get("package")
        .and_then(toml::Value::as_table)
        .ok_or_else(|| bad("it has no [package]".into()))?;
    let name = package
        .get("name")
        .and_then(toml::Value::as_str)
        .filter(|name| is_crate_name(name))
        .ok_or_else(|| bad("it has no valid `package.name`".into()))?
        .to_owned();
    let inherits = |value: &toml::Value| value.get("workspace").is_some();
    if package.contains_key("workspace")
        || package
            .iter()
            .any(|(field, value)| field != "metadata" && inherits(value))
        || manifest.get("lints").is_some_and(inherits)
    {
        return Err(bad(
            "a project's plugin inherits nothing from a workspace".into()
        ));
    }

    // Every source file Cargo is told to compile is one of this crate's.
    let target = |value: &toml::Value| -> Result<String> {
        value
            .as_str()
            .and_then(|path| inside(dir, path))
            .filter(|path| {
                path.strip_prefix(dir).is_some_and(|r| r.starts_with('/'))
                    && files.contains(path.as_str())
            })
            .ok_or_else(|| bad(format!("{value} is not a file of this crate")))
    };
    let lib = manifest.get("lib");
    if let Some(path) = lib.and_then(|lib| lib.get("path")) {
        target(path)?;
    }
    for kind in ["bin", "example", "test", "bench"] {
        let targets = manifest.get(kind).and_then(toml::Value::as_array);
        for path in targets.into_iter().flatten().filter_map(|t| t.get("path")) {
            target(path)?;
        }
    }
    let build_script = match package.get("build") {
        Some(toml::Value::Boolean(false)) => None,
        None | Some(toml::Value::Boolean(true)) => {
            // Cargo finds `Build.rs` too where the disk ignores case.
            let path = format!("{dir}/build.rs");
            files
                .iter()
                .find(|file| file.eq_ignore_ascii_case(&path))
                .map(|file| (*file).to_owned())
        }
        Some(value) => Some(target(value)?),
    };
    let flagged = ["proc-macro", "proc_macro"].iter().any(|key| {
        lib.and_then(|lib| lib.get(key))
            .and_then(toml::Value::as_bool)
            == Some(true)
    });
    // The crate type says the same to the compiler.
    let typed = ["crate-type", "crate_type"].iter().any(|key| {
        lib.and_then(|lib| lib.get(key))
            .and_then(toml::Value::as_array)
            .is_some_and(|kinds| kinds.iter().any(|k| k.as_str() == Some("proc-macro")))
    });
    let proc_macro = flagged || typed;

    let mut krate = Crate {
        listing: CrateListing {
            name,
            folder: dir.to_owned(),
            build_script,
            proc_macro,
            links: package
                .get("links")
                .and_then(toml::Value::as_str)
                .map(str::to_owned),
        },
        local: Vec::new(),
        engine: BTreeSet::new(),
        registry: BTreeSet::new(),
        git: BTreeSet::new(),
    };

    let mut tables = vec![&manifest];
    if let Some(targets) = manifest.get("target") {
        let targets = targets
            .as_table()
            .ok_or_else(|| bad("`target` is not a table".into()))?;
        for platform in targets.values() {
            let platform = platform
                .as_table()
                .filter(|t| t.keys().all(|k| DEPENDENCY_TABLES.contains(&k.as_str())))
                .ok_or_else(|| bad("a `target` holds dependencies only".into()))?;
            tables.push(platform);
        }
    }
    for table in tables {
        for key in DEPENDENCY_TABLES {
            let Some(dependencies) = table.get(*key) else {
                continue;
            };
            let dependencies = dependencies
                .as_table()
                .ok_or_else(|| bad(format!("`{key}` is not a table")))?;
            for (dependency, spec) in dependencies {
                krate.dependency(dir, dependency, spec).map_err(bad)?;
            }
        }
    }
    Ok(krate)
}

impl Crate {
    fn dependency(
        &mut self,
        dir: &str,
        key: &str,
        spec: &toml::Value,
    ) -> std::result::Result<(), String> {
        if let Some(version) = spec.as_str() {
            self.registry.insert(RegistryCrate {
                name: key.to_owned(),
                version: version.to_owned(),
            });
            return Ok(());
        }
        let Some(spec) = spec.as_table() else {
            return Err(format!("`{key}` is not a dependency"));
        };
        // A list of what is allowed: another registry, an unstable path base
        // or whatever Cargo learns next is refused until it is looked at.
        if let Some(other) = spec.keys().find(|k| {
            !matches!(
                k.as_str(),
                "version"
                    | "path"
                    | "git"
                    | "rev"
                    | "features"
                    | "default-features"
                    | "default_features"
                    | "optional"
                    | "package"
                    | "workspace"
                    | "public"
            )
        }) {
            return Err(format!("`{key}`: `{other}` is not allowed in a package"));
        }
        let string = |field: &str| spec.get(field).and_then(toml::Value::as_str);
        let name = string("package").unwrap_or(key).to_owned();
        let sources = ["path", "git", "version"]
            .iter()
            .filter(|field| spec.contains_key(**field))
            .count();
        if spec.contains_key("workspace") {
            if sources != 0 || spec.get("workspace").and_then(toml::Value::as_bool) != Some(true) {
                return Err(format!("`{key}`: write `workspace = true` alone"));
            }
            self.engine.insert(name);
        } else if let Some(path) = spec.get("path") {
            let folder = path
                .as_str()
                .and_then(|path| inside(dir, path))
                .filter(|_| !spec.contains_key("git"));
            let Some(folder) = folder else {
                return Err(format!("`{key}`: its `path` leaves the package's folder"));
            };
            self.local.push(folder);
        } else if spec.contains_key("git") {
            let url = string("git").filter(|url| {
                url.strip_prefix("https://")
                    .is_some_and(|rest| !rest.split('/').next().unwrap_or(rest).contains('@'))
            });
            let rev = string("rev").filter(|rev| is_commit(rev));
            let (Some(url), Some(rev)) = (url, rev) else {
                return Err(format!(
                    "`{key}`: a git dependency has an https:// address and a `rev` of 40 characters"
                ));
            };
            self.git.insert(GitCrate {
                name,
                url: url.to_owned(),
                rev: rev.to_owned(),
            });
        } else if let Some(version) = string("version") {
            self.registry.insert(RegistryCrate {
                name,
                version: version.to_owned(),
            });
        } else {
            return Err(format!("`{key}` says no `version`, `path` or `git`"));
        }
        Ok(())
    }
}

fn is_crate_name(name: &str) -> bool {
    name.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOT: &str = "[package]\nname = \"talk\"\nversion = \"1.0.0\"\n";

    /// The listing of a package with one plugin in `plugin/`, whose root
    /// crate's manifest is [`ROOT`] and `more`.
    fn listing(more: &str, extra: &[(&str, &str)]) -> Result<Code> {
        let declared = Declared::parse(
            "id = \"acme.talk\"\nversion = \"1.0.0\"\nplugins = [\"plugin\"]\ncontent = \"content\"\n",
        )
        .unwrap();
        let mut files: BTreeMap<String, String> = [
            (
                "plugin/pulsar-plugin.toml",
                "id = \"acme.talk\"\nname = \"Talk\"\nroot = \"talk\"\n".to_owned(),
            ),
            ("plugin/Cargo.toml", format!("{ROOT}{more}")),
        ]
        .into_iter()
        .map(|(path, text)| (path.to_owned(), text))
        .collect();
        for (path, text) in extra {
            files.insert((*path).to_owned(), (*text).to_owned());
        }
        let names = files.keys().map(String::as_str).collect();
        super::read(&declared, &names, &mut |name| {
            Ok(files[name].clone().into_bytes())
        })
    }

    #[test]
    fn what_a_plugin_needs_is_listed() {
        let api = "[package]\nname = \"talk_api\"\nversion = \"1.0.0\"\nbuild = \"gen.rs\"\n[lib]\nproc-macro = true\n[dependencies]\nsyn = \"2\"\n";
        let code = listing(
            "[dependencies]\ntalk_api = { path = \"../api\" }\npulsar_plugins = { workspace = true }\nrenamed = { package = \"serde\", version = \"1\" }\n[target.'cfg(windows)'.build-dependencies]\ncc = { git = \"https://github.com/a/cc\", rev = \"0123456789012345678901234567890123456789\" }\n",
            &[("api/Cargo.toml", api), ("api/gen.rs", "")],
        )
        .unwrap();
        let plugin = &code.plugins[0];
        assert_eq!(code.roots.iter().collect::<Vec<_>>(), ["api", "plugin"]);
        assert_eq!(plugin.crates.len(), 2);
        assert_eq!(plugin.crates[1].build_script.as_deref(), Some("api/gen.rs"));
        assert!(plugin.crates[1].proc_macro);
        assert!(plugin.engine_crates.contains("pulsar_plugins"));
        let registry: Vec<&str> = plugin
            .registry_crates
            .iter()
            .map(|c| c.name.as_str())
            .collect();
        assert_eq!(registry, ["serde", "syn"]);
        assert_eq!(plugin.git_crates.len(), 1);
    }

    #[test]
    fn a_build_script_or_proc_macro_spelled_another_way_is_listed() {
        let more = "[lib]\ncrate-type = [\"proc-macro\"]\n";
        let code = listing(more, &[("plugin/Build.rs", "")]).unwrap();
        let root = &code.plugins[0].crates[0];
        assert_eq!(root.build_script.as_deref(), Some("plugin/Build.rs"));
        assert!(root.proc_macro);
    }

    #[test]
    fn a_manifest_that_reaches_outside_is_refused() {
        for more in [
            "[dependencies]\na = { path = \"../..\" }\n",
            "[dependencies]\na = { path = \"../../x\" }\n",
            "[dependencies]\na = { path = \"/x\" }\n",
            "[dependencies]\na = { path = \"C:/x\" }\n",
            "[dependencies]\na = { path = '\\\\host\\share' }\n",
            "[dependencies]\na = { path = \"//host/share\" }\n",
            "[dependencies]\na = { path = \"../content\" }\n",
            "[dev_dependencies]\na = { path = \"../../x\" }\n",
            "[target.'cfg(unix)'.dependencies]\na = { path = \"../../x\" }\n",
            "[dependencies]\na = { git = \"https://github.com/a/b\" }\n",
            "[dependencies]\na = { git = \"https://github.com/a/b\", branch = \"main\" }\n",
            "[dependencies]\na = { git = \"ssh://github.com/a/b\", rev = \"0123456789012345678901234567890123456789\" }\n",
            "[dependencies]\na = { version = \"1\", registry = \"mine\" }\n",
            "[dependencies]\na = { version = \"1\", registry-index = \"https://x\" }\n",
            "[workspace]\n",
            "[patch.crates-io]\na = { path = \"a\" }\n",
            "[replace]\n",
            "build = \"../content/x.txt\"\n",
            "[lib]\npath = \"../other.rs\"\n",
            "[[bin]]\nname = \"a\"\npath = \"/a.rs\"\n",
            "[lints]\nworkspace = true\n",
        ] {
            assert!(listing(more, &[("content/x.txt", "")]).is_err(), "{more}");
        }
        assert!(listing("", &[]).is_ok());
    }

    #[test]
    fn a_crate_has_the_name_of_a_crate() {
        for name in ["talk", "Talk2", "talk-api", "talk_api"] {
            assert!(is_crate_name(name), "{name:?}");
        }
        for name in [
            "",
            "2talk",
            "-talk",
            "_talk",
            "talk api",
            "../talk",
            "t\u{e4}lk",
        ] {
            assert!(!is_crate_name(name), "{name:?}");
            let root = format!("[package]\nname = \"{name}\"\nversion = \"1.0.0\"\n");
            assert!(listing("", &[("plugin/Cargo.toml", &root)]).is_err());
        }
    }

    #[test]
    fn a_plugin_that_takes_an_engine_id_or_is_an_editor_tool_is_refused() {
        for descriptor in [
            "id = \"pulsar.ui\"\nname = \"T\"\nroot = \"talk\"\n",
            "id = \"acme.talk\"\nname = \"T\"\nroot = \"talk\"\neditor_only = true\n",
            "id = \"acme.talk\"\nname = \"T\"\nroot = \"other\"\n",
        ] {
            let extra = [("plugin/pulsar-plugin.toml", descriptor)];
            assert!(listing("", &extra).is_err(), "{descriptor}");
        }
    }

    #[test]
    fn code_from_another_host_is_noticed() {
        for known in [
            "https://github.com/a/b",
            "git+https://GitHub.com/a/b?rev=0123#0123",
            "git+ssh://git@github.com/a/b#0123",
            "registry+https://github.com/rust-lang/crates.io-index",
            "sparse+https://index.crates.io/",
        ] {
            assert_eq!(other_host(known), None, "{known}");
        }
        for (other, host) in [
            ("https://gitlab.com/a/b", "gitlab.com"),
            (
                "git+https://github.com.evil.example/a?x=github.com#1",
                "github.com.evil.example",
            ),
            ("git+https://github.com@evil.example/a", "evil.example"),
            (
                "registry+https://crates.example:8443/github.com/index",
                "crates.example:8443",
            ),
        ] {
            assert_eq!(other_host(other), Some(host), "{other}");
        }
    }

    #[test]
    fn a_crate_name_is_letters_digits_dashes_and_underscores() {
        for name in ["a", "serde_json", "tokio-util", "sha2"] {
            assert!(is_crate_name(name), "{name}");
        }
        for name in ["", "2sha", "-a", "_a", "a b", "a/b", "../a", "a.b", "é"] {
            assert!(!is_crate_name(name), "{name}");
        }
    }
}
