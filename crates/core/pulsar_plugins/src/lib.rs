//! Which plugins a project has.
//!
//! Every object kind is a plugin (`docs/architecture/plugin-migration.md` in
//! the Helio repo). A plugin that a project does not enable is **absent**:
//! its components are not registered, its Helio features are not in the
//! render graph, its settings, editors and panels do not appear, and a game
//! built for the project does not link it.
//!
//! - A plugin describes itself in `pulsar-plugin.toml` beside its crates
//!   ([`PluginDescriptor`]: id, default, the plugins it requires, and its
//!   **root crate**). The root crate is the package at the plugin's
//!   directory and the one place the plugin registers everything it
//!   contributes: it imports the plugin's own crates (`api`, `component`,
//!   `feature`, `editor`) and submits their registrations, runtime ones
//!   always and editor ones behind its `editor` feature, so a game links the
//!   root without editor dependencies. The root also carries the descriptor
//!   into whatever links it ([`installed!`]), so the plugins a binary links
//!   are the plugins it has installed ([`installed`]). Other plugins depend
//!   only on a plugin's `api` crate; no crate depends on a root but the
//!   installed set (`plugins/installed`) and a generated game.
//! - A project lists the plugins it enables in its `Pulsar.toml`
//!   ([`ProjectPlugins`]):
//!
//!   ```toml
//!   [plugins]
//!   "pulsar.voxel" = false
//!   "pulsar.lights" = true
//!   ```
//!
//!   A plugin the list does not name keeps its descriptor's default.
//! - [`resolve`] turns both into the enabled set: what the project enables,
//!   plus what those require; a plugin whose requirement is disabled or not
//!   installed is disabled too, with a problem saying why.
//! - The editor activates the set when it opens a project
//!   ([`activate_project`], from `engine_state::set_project_path`). Every
//!   registration a plugin submits carries its **origin**, the package that
//!   submitted it ([`origin!`]); the registries skip a registration whose
//!   origin is a disabled plugin's module ([`origin_enabled`]). Nothing
//!   activated (a game, which links only its project's plugins, or a test)
//!   means every linked plugin is enabled. A plugin's root is its only
//!   submitter, so a registration's origin is its plugin's root.
//! - Every registration type summarizes itself ([`Contribution`]: stable id,
//!   label, category, origin) and declares itself with [`registration!`],
//!   which also lists it as a [`ContributionSource`]: what a plugin
//!   contributes is read from its real registrations ([`contributions`]),
//!   never from a second hand-written list. The host's catalog
//!   (`plugin_manager::catalog`) joins them with the descriptors.
//! - A generated game links the enabled plugins' roots, without their
//!   `editor` feature, and nothing else
//!   (`pulsar_project`).
//!
//! How others do it: another engine's plugin descriptor files (modules by type,
//! `EnabledByDefault`, plugin dependencies) and the `project descriptor`'s `Plugins`
//! list; the editor loads only enabled plugins' modules and a packaged game
//! links only theirs. Bevy's plugin groups (`DefaultPlugins.build()
//! .disable::<T>()`) are chosen in code, per binary. Ours is another engine's model
//! with the list in data: one editor binary serves every project, and the
//! project file, not code, says which kinds a project has.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{OnceLock, RwLock};

pub use inventory;

/// The file a plugin describes itself in, at its root
/// (`plugins/vendor/<kind>/pulsar-plugin.toml`).
pub const DESCRIPTOR_FILE: &str = "pulsar-plugin.toml";

/// The project file whose `[plugins]` table lists the enabled plugins.
pub const PROJECT_FILE: &str = "Pulsar.toml";

/// A plugin's descriptor (`pulsar-plugin.toml`).
#[derive(Clone, Debug, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginDescriptor {
    /// The plugin's id (`pulsar.voxel`): what a project's list names.
    pub id: String,
    /// Its display name.
    pub name: String,
    /// What it brings.
    #[serde(default)]
    pub description: String,
    /// Its icon image, relative to this file (`icon.png`). Compiled in by
    /// [`installed!`].
    #[serde(default)]
    pub icon: Option<String>,
    /// The README of its page, relative to this file, in place of the one
    /// Cargo finds for the root crate. Compiled in by [`installed!`].
    #[serde(default)]
    pub readme: Option<String>,
    /// The changelog of its page, relative to this file. Compiled in by
    /// [`installed!`]; without one the page has no such tab.
    #[serde(default)]
    pub changelog: Option<String>,
    /// The root crate's version, from Cargo unless the descriptor names one.
    #[serde(default)]
    pub version: Option<String>,
    /// Its authors, from Cargo unless the descriptor names them. Email
    /// addresses are not shown.
    #[serde(default)]
    pub authors: Option<String>,
    /// The root crate's license, from Cargo unless the descriptor names one.
    #[serde(default)]
    pub license: Option<String>,
    /// The project's own site, when it has one.
    #[serde(default)]
    pub homepage: Option<String>,
    /// Where its documentation is.
    #[serde(default)]
    pub documentation: Option<String>,
    /// Its source repository.
    #[serde(default)]
    pub repository: Option<String>,
    /// Where to report a problem; only this names the Report a problem link.
    #[serde(default)]
    pub issues: Option<String>,
    /// What it handles, for those who cannot run it: the package registry
    /// reads this from the file ([`Contributes`]).
    #[serde(default)]
    pub contributes: Contributes,
    /// Whether a project that does not name it has it.
    #[serde(default = "enabled_by_default")]
    pub enabled_by_default: bool,
    /// The contracts it provides to other plugins ([`ProvidedContract`]).
    #[serde(default)]
    pub provides: Vec<ProvidedContract>,
    /// The contracts it needs from other plugins ([`RequiredContract`]):
    /// a plugin names what it uses, never another plugin.
    #[serde(default)]
    pub requires: Vec<RequiredContract>,
    /// Its root crate, by package name: the package at the plugin's
    /// directory, which registers everything the plugin contributes and is
    /// the origin of every registration ([`origin!`]).
    pub root: String,
    /// An editor tool (an asset editor): a game never links it, and its root
    /// has no `editor` feature (it is all editor). Otherwise a game links
    /// the root without its `editor` feature, and the editor with it.
    #[serde(default)]
    pub editor_only: bool,
    /// Something a dedicated server has no use for (it only draws): a game
    /// links it, the game's server does not. It has no component classes: a
    /// server must know every class a level holds, so a plugin with classes
    /// leaves its drawing to its default features instead, which a server
    /// builds without.
    #[serde(default)]
    pub client_only: bool,
    /// Files of someone else's it needs and does not carry ([`External`]).
    #[serde(default)]
    pub external: Vec<External>,
    /// Whom the programs it is part of credit ([`Credit`]).
    #[serde(default)]
    pub credits: Vec<Credit>,
}

fn enabled_by_default() -> bool {
    true
}

/// `contributes` of a descriptor. A registration says the same to the engine;
/// this is for readers of the file alone.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contributes {
    /// The file extensions it handles, without a dot (`["json", "jsonc"]`).
    #[serde(default)]
    pub extensions: Vec<String>,
}

impl PluginDescriptor {
    /// Parse a descriptor.
    pub fn parse(source: &str) -> Result<Self, String> {
        let mut descriptor: Self = toml::from_str(source).map_err(|error| error.to_string())?;
        descriptor.version = descriptor.version.and_then(non_empty);
        descriptor.authors = descriptor.authors.as_deref().and_then(clean_authors);
        descriptor.license = descriptor.license.and_then(non_empty);
        if descriptor.id.trim().is_empty() {
            return Err("a plugin descriptor needs an `id`".into());
        }
        if descriptor.root.trim().is_empty() {
            return Err(format!(
                "plugin `{}` names no root crate (`root`)",
                descriptor.id
            ));
        }
        for contract in &descriptor.provides {
            let namespaced = contract
                .id
                .strip_prefix(descriptor.id.as_str())
                .is_some_and(|rest| rest.starts_with('.') && rest.len() > 1);
            if !namespaced {
                return Err(format!(
                    "plugin `{}` provides contract `{}` outside its namespace (`{}.<name>`)",
                    descriptor.id, contract.id, descriptor.id
                ));
            }
            if contract.kind != ContractKind::Trait && contract.members.is_empty() {
                return Err(format!(
                    "plugin `{}`'s {} contract `{}` lists no members",
                    descriptor.id, contract.kind, contract.id
                ));
            }
        }
        if let Some(own) = descriptor
            .requires
            .iter()
            .find(|required| descriptor.provided(&required.id).is_some())
        {
            return Err(format!(
                "plugin `{}` requires its own contract `{}`",
                descriptor.id, own.id
            ));
        }
        for (field, value) in [
            ("homepage", &descriptor.homepage),
            ("documentation", &descriptor.documentation),
            ("repository", &descriptor.repository),
            ("issues", &descriptor.issues),
        ] {
            if let Some(url) = value {
                link::check_address(field, url)
                    .map_err(|why| format!("plugin `{}`: {why}", descriptor.id))?;
            }
        }
        for credit in &descriptor.credits {
            credit
                .check()
                .map_err(|why| format!("plugin `{}`: {why}", descriptor.id))?;
        }
        if !descriptor.external.is_empty() && !external::is_name(&descriptor.id) {
            return Err(format!(
                "plugin `{}`: an `id` with externals names a folder, and this one cannot",
                descriptor.id
            ));
        }
        for (n, external) in descriptor.external.iter().enumerate() {
            external
                .check()
                .map_err(|why| format!("plugin `{}`: {why}", descriptor.id))?;
            if descriptor.external[..n].iter().any(|e| e.id == external.id) {
                return Err(format!(
                    "plugin `{}` has two externals `{}`",
                    descriptor.id, external.id
                ));
            }
        }
        Ok(descriptor)
    }

    /// Parse a descriptor and fill what it leaves out from the root crate's
    /// Cargo fields.
    pub fn parse_with_cargo(source: &str, cargo: &InstalledCargo<'_>) -> Result<Self, String> {
        let mut descriptor = Self::parse(source)?;
        descriptor.apply_cargo(cargo);
        Ok(descriptor)
    }

    /// Use `cargo`'s values where the descriptor names none. Bad addresses from
    /// Cargo are left out.
    pub fn apply_cargo(&mut self, cargo: &InstalledCargo<'_>) {
        if self.version.is_none() {
            self.version = non_empty(cargo.version.to_owned());
        }
        if self.authors.is_none() {
            self.authors = clean_authors(cargo.authors);
        }
        if self.license.is_none() {
            self.license = non_empty(cargo.license.to_owned());
        }
        if self.homepage.is_none() {
            self.homepage = checked_cargo_address("homepage", cargo.homepage);
        }
        if self.repository.is_none() {
            self.repository = checked_cargo_address("repository", cargo.repository);
        }
    }

    /// [`apply_cargo`](Self::apply_cargo) from a `Cargo.toml` read as a file,
    /// for a plugin that is not built. A value inherited from a workspace is
    /// not known.
    pub fn apply_manifest(&mut self, manifest: &toml::Table) {
        let package = manifest.get("package").and_then(toml::Value::as_table);
        let value = |key: &str| package.and_then(|package| package.get(key));
        let text = |key: &str| value(key).and_then(toml::Value::as_str).unwrap_or_default();
        let authors = value("authors")
            .and_then(toml::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(toml::Value::as_str)
            .collect::<Vec<_>>()
            .join(":");
        self.apply_cargo(&InstalledCargo {
            version: text("version"),
            authors: &authors,
            license: text("license"),
            homepage: text("homepage"),
            repository: text("repository"),
        });
    }

    /// The links shown on its page, in their fixed order and with their fixed
    /// names.
    pub fn links(&self) -> Vec<PluginLink> {
        let mut links = Vec::new();
        let mut push = |label: &str, url: &str| {
            links.push(PluginLink {
                label: label.to_owned(),
                url: url.to_owned(),
            });
        };
        if let Some(url) = self.documentation.as_deref() {
            push("Documentation", url);
        }
        if let Some(url) = self.homepage.as_deref() {
            let same = self
                .repository
                .as_deref()
                .is_some_and(|repository| link::same_address(url, repository));
            if !same {
                push("Homepage", url);
            }
        }
        if let Some(url) = self.repository.as_deref() {
            push("Repository", url);
        }
        if let Some(url) = self.issues.as_deref() {
            push("Report a problem", url);
        }
        links
    }

    /// The descriptor source with the resolved Cargo fields filled in, for a
    /// library export to pass to the host.
    pub(crate) fn source_with_cargo(source: &str, cargo: &InstalledCargo<'_>) -> String {
        let Ok(descriptor) = Self::parse_with_cargo(source, cargo) else {
            return source.to_owned();
        };
        let Ok(mut table) = toml::from_str::<toml::Table>(source) else {
            return source.to_owned();
        };
        for (key, value) in [
            ("version", &descriptor.version),
            ("authors", &descriptor.authors),
            ("license", &descriptor.license),
            ("homepage", &descriptor.homepage),
            ("documentation", &descriptor.documentation),
            ("repository", &descriptor.repository),
            ("issues", &descriptor.issues),
        ] {
            match value {
                Some(text) => {
                    table.insert(key.to_owned(), toml::Value::String(text.clone()));
                }
                None => {
                    table.remove(key);
                }
            }
        }
        toml::to_string(&table).unwrap_or_else(|_| source.to_owned())
    }

    /// Whether `package` is its root crate: the package its registrations
    /// come from.
    pub fn owns(&self, package: &str) -> bool {
        same_package(&self.root, package)
    }

    /// Whether a game links it (its root, without the `editor` feature).
    pub fn runtime(&self) -> bool {
        !self.editor_only
    }

    /// The contract `id` it provides, if it does.
    pub fn provided(&self, id: &str) -> Option<&ProvidedContract> {
        self.provides.iter().find(|contract| contract.id == id)
    }

    /// The contract of `kind` that covers `member` (a buffer key, a crate,
    /// a class or trait id), if it provides one.
    pub fn provider_of(&self, kind: ContractKind, member: &str) -> Option<&ProvidedContract> {
        self.provides
            .iter()
            .find(|contract| contract.kind == kind && contract.covers(member))
    }
}

/// Cargo treats `-` and `_` in package names alike.
pub(crate) fn same_package(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .all(|(x, y)| x == y || (x == b'-' || x == b'_') && (y == b'-' || y == b'_'))
}

fn non_empty(value: String) -> Option<String> {
    (!value.trim().is_empty()).then(|| value.trim().to_owned())
}

fn clean_authors(raw: &str) -> Option<String> {
    let authors: Vec<&str> = raw
        .split(':')
        .filter_map(|author| {
            let name = author.split('<').next().unwrap_or(author).trim();
            (!name.is_empty()).then_some(name)
        })
        .collect();
    (!authors.is_empty()).then(|| authors.join(", "))
}

fn checked_cargo_address(field: &str, value: &str) -> Option<String> {
    if value.is_empty() {
        return None;
    }
    link::check_address(field, value)
        .ok()
        .map(|()| value.to_owned())
}

/// The Cargo package fields of a plugin's root crate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct InstalledCargo<'a> {
    pub version: &'a str,
    /// Separated by `:`, as `CARGO_PKG_AUTHORS`.
    pub authors: &'a str,
    pub license: &'a str,
    pub homepage: &'a str,
    pub repository: &'a str,
}

impl InstalledCargo<'_> {
    /// No package fields set (for tests and literals without Cargo).
    pub const EMPTY: Self = Self {
        version: "",
        authors: "",
        license: "",
        homepage: "",
        repository: "",
    };
}

/// A plugin's descriptor and its root's `build`, linked with its root crate
/// ([`installed!`]).
pub struct InstalledPlugin {
    /// The descriptor's source.
    pub descriptor: &'static str,
    /// The root crate's package name: the origin its registrations name.
    pub root: &'static str,
    /// The root's `build` ([`PluginBuilder`]): everything the plugin
    /// registers.
    pub build: Option<fn(&mut PluginBuilder)>,
    /// The root crate's package fields Cargo set at build time.
    pub cargo: InstalledCargo<'static>,
}

inventory::collect!(InstalledPlugin);

/// Carry this plugin's descriptor (at `path`, relative to the calling
/// crate's manifest directory: `"pulsar-plugin.toml"` from the root crate)
/// and its root's `build` ([`PluginBuilder`]) into whatever links the crate:
/// the plugin is then installed there, and its build runs the first time a
/// registry is read. The plugin's root crate calls it once, at its root;
/// the crate then has `PLUGIN_DESCRIPTOR` (the source) and
/// `plugin_descriptor()` (parsed). The plugin's build also registers a
/// descriptor's `icon`, the README and the changelog ([`PluginDocument`]),
/// all compiled in.
#[macro_export]
macro_rules! installed {
    ($path:literal, $build:path) => {
        $crate::installed!(@descriptor $path, ::core::option::Option::Some($build));
    };
    ($path:literal) => {
        $crate::installed!(@descriptor $path, ::core::option::Option::None);
    };
    (@descriptor $path:literal, $build:expr) => {
        /// This plugin's descriptor (`pulsar-plugin.toml`).
        pub const PLUGIN_DESCRIPTOR: &str =
            include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/", $path));

        const __PLUGIN_CARGO: $crate::InstalledCargo = $crate::InstalledCargo {
            version: env!("CARGO_PKG_VERSION"),
            authors: env!("CARGO_PKG_AUTHORS"),
            license: env!("CARGO_PKG_LICENSE"),
            homepage: env!("CARGO_PKG_HOMEPAGE"),
            repository: env!("CARGO_PKG_REPOSITORY"),
        };

        /// This plugin's descriptor, parsed with its Cargo defaults.
        pub fn plugin_descriptor() -> $crate::PluginDescriptor {
            $crate::PluginDescriptor::parse_with_cargo(PLUGIN_DESCRIPTOR, &__PLUGIN_CARGO)
                .expect("the plugin's pulsar-plugin.toml parses")
        }

        const __PLUGIN_ICON: ::core::option::Option<($crate::IconFormat, &'static [u8])> =
            $crate::plugin_icon!($path);

        const __PLUGIN_README: ::core::option::Option<(&'static str, &'static str)> =
            $crate::plugin_document!($path, "readme");

        const __PLUGIN_CHANGELOG: ::core::option::Option<(&'static str, &'static str)> =
            $crate::plugin_document!($path, "changelog");

        fn __plugin_build(p: &mut $crate::PluginBuilder) {
            let build: ::core::option::Option<fn(&mut $crate::PluginBuilder)> = $build;
            if let ::core::option::Option::Some(build) = build {
                build(p);
            }
            for (kind, document) in [
                ($crate::PluginDocument::README, __PLUGIN_README),
                ($crate::PluginDocument::CHANGELOG, __PLUGIN_CHANGELOG),
            ] {
                if let ::core::option::Option::Some((path, text)) = document {
                    p.add($crate::PluginDocument {
                        origin: p.origin(),
                        kind,
                        path,
                        text,
                    });
                }
            }
            if let ::core::option::Option::Some((format, bytes)) = __PLUGIN_ICON {
                p.add($crate::PluginIcon {
                    origin: p.origin(),
                    format,
                    bytes,
                });
            }
        }

        $crate::inventory::submit! {
            $crate::InstalledPlugin {
                descriptor: PLUGIN_DESCRIPTOR,
                root: env!("CARGO_PKG_NAME"),
                build: ::core::option::Option::Some(__plugin_build),
                cargo: __PLUGIN_CARGO,
            }
        }
    };
}

#[doc(hidden)]
pub use pulsar_macros::{plugin_document, plugin_icon};

/// The origin of a registration: the package that submits it, a plugin's
/// root crate. Every registration names it, so the registries can skip a
/// disabled plugin's ([`origin_enabled`]).
#[macro_export]
macro_rules! origin {
    () => {
        env!("CARGO_PKG_NAME")
    };
}

/// The prefix of an engine origin ([`engine_origin!`]).
pub const ENGINE_ORIGIN_PREFIX: &str = "engine:";

/// The origin of a registration the engine itself submits (one of its own
/// crates, not a plugin's): `engine:<package>`. It always counts, and the
/// catalog lists it as the engine's. Any other origin that is no installed
/// plugin's root is unknown, a reported problem ([`Owner::Unknown`]), never
/// taken for the engine's.
#[macro_export]
macro_rules! engine_origin {
    () => {
        concat!("engine:", env!("CARGO_PKG_NAME"))
    };
}

/// Who a registration's origin says it belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Owner {
    /// An installed plugin: the origin is its root crate.
    Plugin(&'static PluginDescriptor),
    /// The engine ([`engine_origin!`]): the package after the prefix.
    Engine(&'static str),
    /// Neither: a crate registering outside its plugin's root, a plugin not
    /// installed here, or a typo. The origin is kept as the provenance.
    Unknown(&'static str),
}

/// The owner `origin` names: an installed plugin's root, the engine, or
/// unknown. Never guessed from a name.
pub fn owner_of(origin: &'static str) -> Owner {
    if let Some(package) = origin.strip_prefix(ENGINE_ORIGIN_PREFIX) {
        return Owner::Engine(package);
    }
    match plugin_of(origin) {
        Some(plugin) => Owner::Plugin(plugin),
        None => Owner::Unknown(origin),
    }
}

mod builder;
mod handled;
pub mod library;
mod listeners;
pub mod shared;
pub use builder::{add_foreign, builds, built, import_library, PluginBuilder};
pub use handled::Handled;
pub use listeners::{Listeners, Subscription};

mod credit;
pub use credit::{credit_logo, Credit, CreditLogo};
mod document;
pub use document::{document_of, Document, PluginDocument, DOCUMENT_LIMIT};
mod external;
pub use external::{External, ExternalFile};
mod icon;
mod link;
mod unreadable;
pub use icon::{icon_of, IconFormat, PluginIcon};
pub use link::{github_repository, PluginLink};
pub use unreadable::UnreadableList;
mod translation;
pub use translation::{translated, translated_by, Translations};
mod contracts;
pub use contracts::{AbsentOptional, ContractKind, Problem, ProvidedContract, RequiredContract};

#[doc(hidden)]
pub mod contribution;
pub use contribution::{
    active_contributions, active_summaries, all_summaries, contributions, duplicates,
    linked_contributions, Contribution, ContributionSource, Summary,
};

/// A registration a plugin's root crate can submit (`inventory`): it names
/// its origin and summarizes itself ([`Contribution`]), so its registry can
/// skip it while its plugin is disabled ([`registered`]) and the catalog
/// can show it under its plugin. Declared with [`registration!`], never
/// implemented by hand: the macro also lists the type as a
/// [`ContributionSource`], so no registration type is missing from the
/// catalog.
pub trait Registration: Contribution + inventory::Collect {
    #[doc(hidden)]
    fn declared_with_the_registration_macro();
}

/// Declares registration types: collects each (`inventory::collect!`),
/// implements [`Registration`] for it and lists it as a
/// [`ContributionSource`]. Each type implements [`Contribution`] itself.
///
/// ```ignore
/// pub struct SettingsGroupRegistration { pub origin: &'static str, .. }
/// impl pulsar_plugins::Contribution for SettingsGroupRegistration { .. }
/// pulsar_plugins::registration!(SettingsGroupRegistration);
/// ```
#[macro_export]
macro_rules! registration {
    ($($ty:ty),* $(,)?) => {$(
        $crate::inventory::collect!($ty);
        impl $crate::Registration for $ty {
            fn declared_with_the_registration_macro() {}
        }
        $crate::inventory::submit! {
            $crate::ContributionSource {
                category: <$ty as $crate::Contribution>::CATEGORY,
                all: $crate::all_summaries::<$ty>,
                active: $crate::active_summaries::<$ty>,
                linked: $crate::contribution::linked_summaries::<$ty>,
            }
        }
        $crate::importer!($ty);
    )*};
}

/// Every registration of type `T`: the engine's (link-time,
/// `inventory::submit!`) and every plugin build's ([`PluginBuilder`]),
/// whatever its plugin's state.
pub fn all_registered<T: Registration>() -> impl Iterator<Item = &'static T> {
    // In a plugin library, the host's store: every plugin's, not only this
    // copy's own (`shared`).
    let built = shared::host_built::<T>().unwrap_or_else(builder::built::<T>);
    inventory::iter::<T>.into_iter().chain(built)
}

/// The registrations of type `T` that count: those whose origin's plugin is
/// enabled ([`origin_enabled`]). What every registry iterates in place of
/// `inventory::iter`.
pub fn registered<T: Registration>() -> impl Iterator<Item = &'static T> {
    all_registered::<T>().filter(|registration| origin_enabled(registration.origin()))
}

/// The installed plugins, by id: those this binary links and those plugin
/// libraries brought ([`library::import`]). A malformed descriptor is
/// logged and skipped (a test of each plugin parses its own).
pub fn installed() -> &'static [PluginDescriptor] {
    match shared::attached() {
        Some(host) => (host.installed)(),
        None => local_installed(),
    }
}

/// This copy's own installed set (the host's, in a library, is
/// [`installed`]): what this copy's own build order reads.
pub(crate) fn local_installed() -> &'static [PluginDescriptor] {
    *installed_set()
        .read()
        .unwrap_or_else(|poison| poison.into_inner())
}

fn installed_set() -> &'static RwLock<&'static [PluginDescriptor]> {
    static INSTALLED: OnceLock<RwLock<&'static [PluginDescriptor]>> = OnceLock::new();
    INSTALLED.get_or_init(|| {
        let mut plugins: BTreeMap<String, PluginDescriptor> = BTreeMap::new();
        for linked in inventory::iter::<InstalledPlugin> {
            match PluginDescriptor::parse_with_cargo(linked.descriptor, &linked.cargo) {
                Ok(descriptor) => {
                    plugins.insert(descriptor.id.clone(), descriptor);
                }
                Err(error) => tracing::error!("skipping a plugin descriptor: {error}"),
            }
        }
        RwLock::new(Box::leak(
            plugins.into_values().collect::<Vec<_>>().into_boxed_slice(),
        ))
    })
}

/// Add a plugin library's descriptor to the installed set (once per
/// library: the previous set is kept alive, as libraries are never
/// unloaded).
pub(crate) fn add_installed(descriptor: PluginDescriptor) {
    let mut set = installed_set()
        .write()
        .unwrap_or_else(|poison| poison.into_inner());
    let mut plugins: Vec<PluginDescriptor> = set
        .iter()
        .filter(|plugin| plugin.id != descriptor.id)
        .cloned()
        .collect();
    plugins.push(descriptor);
    plugins.sort_by(|a, b| a.id.cmp(&b.id));
    *set = Box::leak(plugins.into_boxed_slice());
    drop(set);
    reactivate_for_installed();
}

/// The plugins a project suggests to its team: `plugins` of `[recommended]` in
/// its `Pulsar.toml`, each once. A suggestion only: nothing is turned on by it.
pub fn recommended_plugins(project_file: &str) -> Vec<String> {
    let Ok(table) = toml::from_str::<toml::Table>(project_file) else {
        return Vec::new();
    };
    let listed = table
        .get("recommended")
        .and_then(|recommended| recommended.get("plugins"))
        .and_then(toml::Value::as_array);
    let mut seen = BTreeSet::new();
    listed
        .into_iter()
        .flatten()
        .filter_map(toml::Value::as_str)
        .filter(|id| !id.is_empty() && seen.insert(*id))
        .take(64)
        .map(str::to_owned)
        .collect()
}

/// A project's `[plugins]` list: the plugins it names, enabled or not.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectPlugins {
    pub listed: BTreeMap<String, bool>,
    /// The file the list should come from cannot be read as one:
    /// [`Self::listed`] is what could be told from it
    /// ([`Self::of_unreadable`]).
    pub unreadable: Option<UnreadableList>,
}

impl ProjectPlugins {
    /// The list in a `Pulsar.toml`'s source (empty without a `[plugins]`
    /// table).
    pub fn parse(project_file: &str) -> Result<Self, UnreadableList> {
        let wrong =
            |at: Option<usize>, message: String| UnreadableList::new(project_file, at, message);
        let value: toml::Table = toml::from_str(project_file).map_err(|error| {
            wrong(
                error.span().map(|span| span.start),
                error.message().to_owned(),
            )
        })?;
        let Some(table) = value.get("plugins") else {
            return Ok(Self::default());
        };
        let table = table.as_table().ok_or_else(|| {
            wrong(
                project_file.find("plugins"),
                "`plugins` in Pulsar.toml must be a table of plugin ids".to_owned(),
            )
        })?;
        let mut listed = BTreeMap::new();
        for (id, enabled) in table {
            let enabled = enabled.as_bool().ok_or_else(|| {
                wrong(
                    project_file.find(id.as_str()),
                    format!("plugin `{id}` in Pulsar.toml must be true or false"),
                )
            })?;
            listed.insert(id.clone(), enabled);
        }
        Ok(Self {
            listed,
            unreadable: None,
        })
    }

    /// What to go by while a project's file cannot be read as a list: a plugin
    /// is on or off where a line of the file still says so, and off where the
    /// file names it otherwise. So none that the project turned off runs. When
    /// not even the text can be read, every plugin is off.
    pub fn of_unreadable(list: UnreadableList) -> Self {
        Self {
            listed: list.listed(),
            unreadable: Some(list),
        }
    }

    /// Whether the project turns plugin `id` on or off; `None` leaves it to the
    /// plugin's default.
    pub fn says(&self, id: &str) -> Option<bool> {
        self.listed.get(id).copied().or_else(|| {
            let doubtful = self.unreadable.as_ref().is_some_and(|it| it.may_name(id));
            doubtful.then_some(false)
        })
    }

    /// The list in a project's `Pulsar.toml`, given its text, or `None` when
    /// the project has no such file (the empty list). This crate reads no
    /// files: the caller reads it through the filesystem library
    /// (`engine_state::project_plugins`), so a remote project's list is read
    /// like a local one's.
    pub fn from_project_file(source: Option<&str>) -> Result<Self, UnreadableList> {
        match source {
            Some(source) => Self::parse(source),
            None => Ok(Self::default()),
        }
    }

    /// A list naming each of `ids` with `enabled`.
    pub fn with(mut self, ids: &[&str], enabled: bool) -> Self {
        for id in ids {
            self.listed.insert((*id).to_string(), enabled);
        }
        self
    }
}

/// The plugins a project has.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resolution {
    /// Enabled plugin ids.
    pub enabled: BTreeSet<String>,
    /// What did not go as the list says, each naming consumer, contract and
    /// provider ([`Problem`]).
    pub problems: Vec<Problem>,
    /// Optional requirements of enabled plugins that nothing enabled
    /// provides: the consumer runs without them.
    pub absent_optional: Vec<AbsentOptional>,
}

impl Resolution {
    /// Whether plugin `id` is enabled.
    pub fn is_enabled(&self, id: &str) -> bool {
        self.enabled.contains(id)
    }

    /// The roots of the enabled plugins a game links (not editor tools),
    /// in `installed`'s order: what a game built for the project links.
    pub fn runtime_roots<'a>(&self, installed: &'a [PluginDescriptor]) -> Vec<&'a str> {
        installed
            .iter()
            .filter(|plugin| plugin.runtime() && self.is_enabled(&plugin.id))
            .map(|plugin| plugin.root.as_str())
            .collect()
    }

    /// `problem` with everything behind it: when the provider it names is off
    /// for a missing requirement of its own, that is followed down to what the
    /// project, or whoever installed the plugins, can change.
    pub fn explain(&self, problem: &Problem) -> String {
        let chain = self.chain(problem);
        let (Some(consumer), [first, rest @ ..]) = (problem.consumer(), chain.as_slice()) else {
            return problem.to_string();
        };
        let mut text = format!("plugin {consumer} {}", first.need());
        for link in rest {
            text.push_str(", which ");
            text.push_str(&link.need());
        }
        text.push_str(&format!("; {consumer} is disabled"));
        text
    }

    /// The problem at the bottom of `problem`'s chain ([`Self::explain`]).
    pub fn cause<'a>(&'a self, problem: &'a Problem) -> &'a Problem {
        self.chain(problem).last().copied().unwrap_or(problem)
    }

    /// `problem`, then why the provider it names is off, and so on.
    fn chain<'a>(&'a self, problem: &'a Problem) -> Vec<&'a Problem> {
        let mut chain = vec![problem];
        while let Some(Problem::ProviderDisabled {
            provider,
            by_project: false,
            ..
        }) = chain.last()
        {
            let next = self
                .problems
                .iter()
                .find(|next| next.consumer() == Some(provider));
            match next {
                // Each plugin is dropped once, so this ends; the check keeps
                // it so for a resolution put together by hand.
                Some(next) if !chain.contains(&next) => chain.push(next),
                _ => break,
            }
        }
        chain
    }

    /// The problems that name plugin `id` (as consumer or provider).
    pub fn problems_of<'a>(&'a self, id: &'a str) -> impl Iterator<Item = &'a Problem> + 'a {
        self.problems
            .iter()
            .filter(move |problem| problem.plugins().contains(&id))
    }
}

/// The installed providers of `required`, by id order, with the contract
/// each provides.
fn providers_of<'a>(
    installed: &'a [PluginDescriptor],
    required: &RequiredContract,
) -> Vec<(&'a PluginDescriptor, &'a ProvidedContract)> {
    installed
        .iter()
        .filter_map(|plugin| plugin.provided(&required.id).map(|c| (plugin, c)))
        .collect()
}

/// Whether `contract` is the version `required` pins (any, when it pins none).
fn compatible(required: &RequiredContract, contract: &ProvidedContract) -> bool {
    required
        .version
        .is_none_or(|version| version == contract.version)
}

/// The plugins `project` has among `installed`. A plugin is enabled when the
/// list says so, or by its default when the list does not name it. Each
/// enabled plugin's required contracts must be provided by an enabled
/// plugin: a provider the list does not turn off is enabled with it; a
/// plugin whose requirement cannot be met is disabled, and the resolution
/// names consumer, contract and provider ([`Problem`]). An optional
/// requirement nobody provides is recorded ([`Resolution::absent_optional`]).
pub fn resolve(installed: &[PluginDescriptor], project: &ProjectPlugins) -> Resolution {
    let mut problems = Vec::new();
    for (id, enabled) in &project.listed {
        if *enabled && !installed.iter().any(|plugin| &plugin.id == id) {
            problems.push(Problem::NotInstalled { plugin: id.clone() });
        }
    }
    let listed_off = |id: &str| project.says(id) == Some(false);
    let met = |enabled: &BTreeSet<String>, required: &RequiredContract| {
        providers_of(installed, required)
            .iter()
            .any(|(provider, contract)| {
                enabled.contains(&provider.id) && compatible(required, contract)
            })
    };
    let mut enabled: BTreeSet<String> = installed
        .iter()
        .filter(|plugin| {
            project
                .says(&plugin.id)
                .unwrap_or(plugin.enabled_by_default)
        })
        .map(|plugin| plugin.id.clone())
        .collect();
    // Pull in providers until stable, then drop what cannot have its
    // requirements (never pulling a dropped plugin in again), until nothing
    // drops.
    let mut dropped: BTreeSet<String> = BTreeSet::new();
    loop {
        loop {
            let mut pulled = false;
            for plugin in installed {
                if !enabled.contains(&plugin.id) {
                    continue;
                }
                for required in plugin.requires.iter().filter(|r| !r.optional) {
                    if met(&enabled, required) {
                        continue;
                    }
                    let pick = providers_of(installed, required).into_iter().find(
                        |(provider, contract)| {
                            compatible(required, contract)
                                && !listed_off(&provider.id)
                                && !dropped.contains(&provider.id)
                        },
                    );
                    if let Some((provider, _)) = pick {
                        pulled |= enabled.insert(provider.id.clone());
                    }
                }
            }
            if !pulled {
                break;
            }
        }
        let mut dropped_any = false;
        for plugin in installed {
            if !enabled.contains(&plugin.id) {
                continue;
            }
            let Some(required) = plugin
                .requires
                .iter()
                .filter(|r| !r.optional)
                .find(|required| !met(&enabled, required))
            else {
                continue;
            };
            let candidates = providers_of(installed, required);
            let consumer = plugin.id.clone();
            let contract = required.id.clone();
            let problem = match (
                candidates.iter().find(|(_, c)| compatible(required, c)),
                candidates.first(),
                required.version,
            ) {
                (Some((provider, _)), _, _) => Problem::ProviderDisabled {
                    consumer,
                    contract,
                    provider: provider.id.clone(),
                    by_project: listed_off(&provider.id),
                },
                (None, Some((provider, provided)), Some(version)) => Problem::Incompatible {
                    consumer,
                    contract,
                    provider: provider.id.clone(),
                    provided: provided.version,
                    required: version,
                },
                _ => Problem::Unprovided { consumer, contract },
            };
            problems.push(problem);
            enabled.remove(&plugin.id);
            dropped.insert(plugin.id.clone());
            dropped_any = true;
        }
        if !dropped_any {
            break;
        }
    }
    // One enabled provider per contract.
    let mut provided_by: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for plugin in installed.iter().filter(|p| enabled.contains(&p.id)) {
        for contract in &plugin.provides {
            provided_by
                .entry(contract.id.as_str())
                .or_default()
                .push(plugin.id.clone());
        }
    }
    for (contract, providers) in provided_by {
        if providers.len() > 1 {
            problems.push(Problem::Conflict {
                contract: contract.to_string(),
                providers,
            });
        }
    }
    let absent_optional = installed
        .iter()
        .filter(|plugin| enabled.contains(&plugin.id))
        .flat_map(|plugin| {
            plugin
                .requires
                .iter()
                .filter(|required| required.optional && !met(&enabled, required))
                .map(|required| AbsentOptional {
                    consumer: plugin.id.clone(),
                    contract: required.id.clone(),
                })
        })
        .collect();
    Resolution {
        enabled,
        problems,
        absent_optional,
    }
}

/// The activated set and the root -> plugin map the gate reads.
struct Active {
    /// The resolution activated: its enabled set, problems and absent
    /// optional contracts (the catalog shows them).
    resolution: Resolution,
    /// Every installed plugin's root crate, to its id.
    root_plugin: HashMap<String, String>,
    /// The project's list the resolution came from, when it came from one
    /// ([`activate_project`]): resolved again when a plugin library is
    /// imported after the project was opened.
    project: Option<ProjectPlugins>,
}

static ACTIVE: RwLock<Option<Active>> = RwLock::new(None);

/// Plugins that belong to one project, by id, with that project's folder
/// ([`restrict_to_project`]).
static RESTRICTED: RwLock<BTreeMap<String, std::path::PathBuf>> = RwLock::new(BTreeMap::new());

/// Say that plugin `id` belongs to the project at `project_root`: every other
/// project activates with it off, whatever its `Pulsar.toml` says. A loaded
/// library is never unloaded, so this is what keeps one project's own plugins
/// out of the next. Call it before the plugin is installed.
pub fn restrict_to_project(id: &str, project_root: &Path) {
    RESTRICTED
        .write()
        .unwrap_or_else(|poison| poison.into_inner())
        .insert(id.to_owned(), project_root.to_path_buf());
}

/// Whether plugin `id` was said to belong to a project
/// ([`restrict_to_project`]): one of its own, or of its packages.
pub fn belongs_to_a_project(id: &str) -> bool {
    RESTRICTED
        .read()
        .unwrap_or_else(|poison| poison.into_inner())
        .contains_key(id)
}

/// `project`, with every plugin that belongs to a project other than the one
/// at `project_root` turned off.
fn without_other_projects_plugins(
    project_root: &Path,
    mut project: ProjectPlugins,
) -> ProjectPlugins {
    let restricted = RESTRICTED
        .read()
        .unwrap_or_else(|poison| poison.into_inner());
    for (id, owner) in restricted.iter() {
        if owner != project_root {
            project.listed.insert(id.clone(), false);
        }
    }
    project
}

/// What opening the project at `project_root` with the list `project` would
/// activate ([`activate_project`]), without activating it.
pub fn resolve_for_project(project_root: &Path, project: ProjectPlugins) -> Resolution {
    let project = without_other_projects_plugins(project_root, project);
    resolve(installed(), &project)
}

static GENERATION: AtomicU64 = AtomicU64::new(0);

fn normalized(package: &str) -> String {
    package.replace('-', "_")
}

/// Make `resolution` the process's plugin set: from now on the registries
/// skip the registrations of every installed plugin it does not enable.
pub fn activate(resolution: &Resolution) {
    activate_with(resolution, None);
}

fn activate_with(resolution: &Resolution, project: Option<ProjectPlugins>) {
    let root_plugin = installed()
        .iter()
        .map(|plugin| (normalized(&plugin.root), plugin.id.clone()))
        .collect();
    *ACTIVE.write().unwrap_or_else(|poison| poison.into_inner()) = Some(Active {
        resolution: resolution.clone(),
        root_plugin,
        project,
    });
    bump_generation();
}

/// A plugin library joined the installed set after a project's plugins were
/// activated: resolve the project's list again over the larger set, so the
/// library's plugin is enabled, disabled and gated as the project says
/// (resolved without it, it was neither enabled nor known by its root, and
/// the plugins requiring its contracts were dropped).
fn reactivate_for_installed() {
    let project = ACTIVE
        .read()
        .unwrap_or_else(|poison| poison.into_inner())
        .as_ref()
        .and_then(|active| active.project.clone());
    if let Some(project) = project {
        let resolution = resolve(local_installed(), &project);
        activate_with(&resolution, Some(project));
    }
}

/// The activated resolution (its problems and absent optional contracts),
/// or `None` with nothing activated (every linked plugin enabled).
pub fn active_resolution() -> Option<Resolution> {
    ACTIVE
        .read()
        .unwrap_or_else(|poison| poison.into_inner())
        .as_ref()
        .map(|active| active.resolution.clone())
}

/// Why the activated project's plugin list could not be read, if it could not
/// ([`ProjectPlugins::of_unreadable`]).
pub fn unreadable_list() -> Option<UnreadableList> {
    ACTIVE
        .read()
        .unwrap_or_else(|poison| poison.into_inner())
        .as_ref()
        .and_then(|active| active.project.as_ref()?.unreadable.clone())
}

/// Back to no activated set: every linked plugin enabled.
pub fn deactivate() {
    *ACTIVE.write().unwrap_or_else(|poison| poison.into_inner()) = None;
    bump_generation();
}

/// A new [`generation`]: the registrations that count changed.
pub(crate) fn bump_generation() {
    GENERATION.fetch_add(1, Ordering::AcqRel);
    CHANGED.announce();
}

static CHANGED: Listeners = Listeners::new();

/// Call `listener` after every new [`generation`] until the returned
/// [`Subscription`] drops ([`Listeners::subscribe`]). For the host: a plugin
/// library's copy of this crate is not told of the host's changes.
#[must_use = "the listener is removed when the subscription drops"]
pub fn subscribe_changes(listener: impl Fn() + Send + 'static) -> Subscription {
    CHANGED.subscribe(listener)
}

/// Resolve the project at `project_root`'s list (`project`, as its caller
/// read it) against the installed plugins and activate the result (problems
/// are logged and returned). A list that cannot be read turns no plugin on
/// that it may have turned off ([`ProjectPlugins::of_unreadable`]), and is told
/// of in [`unreadable_list`].
pub fn activate_project(
    project_root: &Path,
    project: Result<ProjectPlugins, UnreadableList>,
) -> Resolution {
    let project = project.unwrap_or_else(|error| {
        tracing::error!("the project's plugin list: {error}; plugins it may turn off are off");
        ProjectPlugins::of_unreadable(error)
    });
    let project = without_other_projects_plugins(project_root, project);
    let resolution = resolve(installed(), &project);
    for problem in &resolution.problems {
        tracing::warn!("{}", resolution.explain(problem));
    }
    tracing::info!(
        enabled = ?resolution.enabled,
        "plugins of {}",
        project_root.display()
    );
    for (origin, categories) in unknown_origins() {
        tracing::error!(
            "registrations from `{origin}` ({categories:?}) name no installed plugin's root and              are not the engine's (`pulsar_plugins::engine_origin!()`); the plugin gate cannot              skip them"
        );
    }
    activate_with(&resolution, Some(project));
    // After activating: only what the project has on can clash.
    for twice in duplicates(&active_contributions()) {
        tracing::error!(
            "`{}` registers two `{}` contributions with the id `{}`, so one of them is never \
             used. Rename one of them in that plugin, or turn the plugin off for this project",
            twice.origin,
            twice.category,
            twice.id
        );
    }
    resolution
}

/// Every linked registration's origin that is neither an installed plugin's
/// root nor the engine's ([`Owner::Unknown`]), with the categories it
/// registers into: each is an error.
pub fn unknown_origins() -> BTreeMap<&'static str, BTreeSet<&'static str>> {
    let mut unknown: BTreeMap<&'static str, BTreeSet<&'static str>> = BTreeMap::new();
    for summary in contributions() {
        if let Owner::Unknown(origin) = owner_of(summary.origin) {
            unknown.entry(origin).or_default().insert(summary.category);
        }
    }
    unknown
}

/// Changes on every [`activate`]/[`deactivate`]: a registry caching what
/// passes the gate rebuilds when it changes.
pub fn generation() -> u64 {
    match shared::attached() {
        Some(host) => (host.generation)(),
        None => local_generation(),
    }
}

pub(crate) fn local_generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

/// Whether plugin `id` is enabled: installed and in the activated set (or
/// installed, with nothing activated).
pub fn is_enabled(id: &str) -> bool {
    match shared::attached() {
        Some(host) => (host.is_enabled)(id),
        None => local_is_enabled(id),
    }
}

pub(crate) fn local_is_enabled(id: &str) -> bool {
    let active = ACTIVE.read().unwrap_or_else(|poison| poison.into_inner());
    match active.as_ref() {
        Some(active) => active.resolution.is_enabled(id),
        None => local_installed().iter().any(|plugin| plugin.id == id),
    }
}

/// Whether a registration from `origin` ([`origin!`]) counts: its plugin is
/// enabled, or it is the engine's ([`engine_origin!`]), or nothing is
/// activated. An unknown origin ([`Owner::Unknown`]) still counts, so a
/// mistake never silently drops a registration, but it is an error the
/// editor logs when it opens a project ([`unknown_origins`]) and the
/// installed set's tests fail on.
pub fn origin_enabled(origin: &str) -> bool {
    match shared::attached() {
        Some(host) => (host.origin_enabled)(origin),
        None => local_origin_enabled(origin),
    }
}

pub(crate) fn local_origin_enabled(origin: &str) -> bool {
    let active = ACTIVE.read().unwrap_or_else(|poison| poison.into_inner());
    let Some(active) = active.as_ref() else {
        return true;
    };
    match active.root_plugin.get(&normalized(origin)) {
        Some(plugin) => active.resolution.is_enabled(plugin),
        None => true,
    }
}

/// The installed plugin `id`'s descriptor (a plugin's own crates read its
/// name and description here: only its root links the descriptor).
pub fn descriptor(id: &str) -> Option<&'static PluginDescriptor> {
    installed().iter().find(|plugin| plugin.id == id)
}

/// The installed plugin whose root crate is `origin` (the package a
/// registration names), if any. `None`: a registration that is not a
/// plugin's (the engine's own); [`contributions`] keeps its origin as its
/// provenance rather than guessing an owner from its name.
pub fn plugin_of(origin: &str) -> Option<&'static PluginDescriptor> {
    installed().iter().find(|plugin| plugin.owns(origin))
}

#[cfg(test)]
mod tests;
