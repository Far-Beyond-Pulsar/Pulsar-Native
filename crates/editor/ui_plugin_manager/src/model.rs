//! What the Extensions viewer shows, built from one catalog snapshot
//! (`plugin_manager::CatalogSnapshot`) and nothing else, so the list, its
//! counts and filters, each entry's dependencies and its enabled state
//! cannot disagree. GPUI-free: the viewer draws it, the tests read it.
//!
//! Entries are the installed plugins (object kinds and editor tools, by
//! their descriptors), the plugin libraries loaded at runtime, and the
//! engine itself, whose own registrations are labelled as the engine's.
//! Each entry's contributions are grouped by category (render features with
//! their nodes and the buffers they read, settings, editors, importers...),
//! as the registrations summarize themselves.

use std::collections::{BTreeMap, HashSet};

use package_manager::{Overview, PackageInfo};
use plugin_manager::{CatalogPlugin, CatalogSnapshot, PluginDetails, Provider, RequirementState};
use pulsar_plugins::{
    Contribution as _, PluginDescriptor, PluginDocument, PluginLink, ProjectPlugins, Summary,
};
use pulsar_project::external::{ExternalStore, State};
use pulsar_project::local_plugins::editor::{LoadState, Status};
use pulsar_project::local_plugins::LocalPlugins;
use rust_i18n::t;

use crate::license_window::VendorFiles;

/// What an entry is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    /// An installed plugin a game links (an object kind, physics, input...).
    Plugin,
    /// An installed editor tool (`editor_only`).
    EditorTool,
    /// A plugin library loaded at runtime.
    Library,
    /// A plugin of the open project's own (`extensions/`).
    Project,
    /// The engine's own registrations.
    Engine,
    /// A content package of the project, from GitHub.
    Package,
}

impl EntryKind {
    pub fn label(self) -> String {
        match self {
            Self::Plugin => "Plugin",
            Self::EditorTool => "Editor tool",
            Self::Library => "Library",
            Self::Project => "Project",
            Self::Engine => "Engine",
            Self::Package => return t!("Packages.Kind").into_owned(),
        }
        .to_owned()
    }
}

/// One row of the list, with everything its details page shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub description: String,
    /// Its version, when it names one.
    pub version: Option<String>,
    /// Who made it, when known.
    pub author: Option<String>,
    /// Web pages about it, in the fixed order and with the fixed labels.
    pub links: Vec<PluginLink>,
    /// Its license, when it names one.
    pub license: Option<String>,
    /// Its README, by top-level block ([`crate::readme::blocks`]). Shared, as
    /// the view copies entries to draw them.
    pub readme: std::sync::Arc<Vec<String>>,
    /// Its changelog, likewise.
    pub changelog: std::sync::Arc<Vec<String>>,
    pub kind: EntryKind,
    /// Whether the open project has it (the engine and loaded libraries
    /// always do).
    pub enabled: bool,
    /// Where its registrations come from: its root crate, its library file,
    /// or the engine's crates.
    pub source: String,
    /// Its contributions, grouped by category.
    pub groups: Vec<Group>,
    /// The contracts it provides.
    pub provides: Vec<String>,
    /// The contracts (or, for a library, the plugins) it requires, each
    /// with its state.
    pub requirements: Vec<RequirementRow>,
    /// The entries that require what it provides.
    pub required_by: Vec<String>,
    /// What does not hold together, naming it: activation problems
    /// (consumer, contract, provider) and catalog problems.
    pub problems: Vec<String>,
    /// The files of a vendor's it needs; for a package, those its allowed
    /// plugins need.
    pub external: Vec<VendorFiles>,
    /// For a package: what it is and how it stands.
    pub package: Option<PackageRow>,
}

/// A package's row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PackageRow {
    pub info: PackageInfo,
    pub state: PackageState,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PackageState {
    Installed,
    /// Its files are not on this computer.
    Missing,
    /// A newer release, as last checked.
    Update(String),
}

/// A category of contributions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Group {
    pub category: String,
    pub title: String,
    pub items: Vec<Item>,
}

/// One contribution, with what it brings in turn (a feature's nodes and
/// the buffers it reads, a provider's file types and editors).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub id: String,
    pub label: String,
    pub details: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RequirementRow {
    pub contract: String,
    pub optional: bool,
    pub state: RowState,
    /// What a person reads: who meets it, or why not.
    pub note: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RowState {
    Met,
    Absent,
    Unmet,
    Inactive,
}

impl Entry {
    /// How many registrations it contributes (top level).
    pub fn contribution_count(&self) -> usize {
        self.groups.iter().map(|group| group.items.len()).sum()
    }

    pub fn needs_attention(&self) -> bool {
        !self.problems.is_empty()
            || self
                .requirements
                .iter()
                .any(|requirement| requirement.state == RowState::Unmet)
    }

    /// The group of the list that this entry is in.
    pub fn section(&self) -> Section {
        if self.needs_attention() {
            return Section::NeedsAttention;
        }
        match self.kind {
            EntryKind::Library | EntryKind::Project | EntryKind::Package => Section::Installed,
            EntryKind::Plugin | EntryKind::EditorTool | EntryKind::Engine => {
                Section::ComesWithPulsar
            }
        }
    }

    /// How good a match of `query` (lower case) this entry is, best first: in
    /// the name, a file type, the description, then anything else. A query
    /// with a leading dot is a file type, so it matches a name only as a
    /// whole word.
    fn match_rank(&self, query: &str) -> u8 {
        let term = query.trim_start_matches('.');
        let name = self.name.to_lowercase();
        let in_name = if term == query {
            name.contains(query)
        } else {
            name.split(|c: char| !c.is_alphanumeric())
                .any(|word| word == term)
        };
        if in_name {
            0
        } else if self.handles_file_type(term) {
            1
        } else if self.description.to_lowercase().contains(query) {
            2
        } else {
            3
        }
    }

    /// Whether a contribution names the file type `extension`, which it writes
    /// as `(.extension)` at its end.
    fn handles_file_type(&self, extension: &str) -> bool {
        let suffix = format!("(.{extension})");
        self.groups
            .iter()
            .flat_map(|group| &group.items)
            .flat_map(|item| std::iter::once(&item.label).chain(&item.details))
            .any(|text| text.to_lowercase().ends_with(&suffix))
    }

    fn matches(&self, query: &str) -> bool {
        let hit = |text: &str| text.to_lowercase().contains(query);
        hit(&self.id)
            || hit(&self.name)
            || hit(&self.description)
            || self.groups.iter().any(|group| {
                hit(&group.title)
                    || group.items.iter().any(|item| {
                        hit(&item.id) || hit(&item.label) || item.details.iter().any(|d| hit(d))
                    })
            })
            || (self.package.is_some() && hit(&self.source))
            || self.provides.iter().any(|c| hit(c))
            || self.requirements.iter().any(|r| hit(&r.contract))
    }
}

/// A group of the list, in the order the list shows them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Section {
    NeedsAttention,
    /// What was added to the engine: packages, the project's own plugins and
    /// loaded libraries.
    Installed,
    ComesWithPulsar,
}

impl Section {
    pub fn label(self) -> &'static str {
        match self {
            Self::NeedsAttention => "Needs attention",
            Self::Installed => "Installed",
            Self::ComesWithPulsar => "Comes with Pulsar",
        }
    }
}

/// One row of the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListRow {
    /// A group's heading, with how many entries it holds.
    Section(Section, usize),
    /// An index into [`Extensions::entries`].
    Entry(usize),
}

/// The first sentence of `text`, for a row of the list.
pub fn first_sentence(text: &str) -> &str {
    let line = text.trim().lines().next().unwrap_or_default();
    let end = line.char_indices().find_map(|(at, c)| match c {
        '\u{3002}' => Some(at + c.len_utf8()),
        // Not the dot of "e.g. this".
        '.' => {
            let mut rest = line[at + 1..].chars();
            (rest.next() == Some(' ') && rest.next().is_some_and(char::is_uppercase))
                .then_some(at + 1)
        }
        _ => None,
    });
    &line[..end.unwrap_or(line.len())]
}

/// Which entries the list shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Filter {
    #[default]
    All,
    Enabled,
    Disabled,
    NeedsAttention,
    /// Packages with a newer release.
    Updates,
}

impl Filter {
    pub const ALL: [Filter; 5] = [
        Filter::All,
        Filter::Enabled,
        Filter::Disabled,
        Filter::NeedsAttention,
        Filter::Updates,
    ];

    pub fn label(self) -> String {
        match self {
            Self::All => "All",
            Self::Enabled => "Enabled",
            Self::Disabled => "Disabled",
            Self::NeedsAttention => "Needs attention",
            Self::Updates => return t!("Packages.Filter.Updates").into_owned(),
        }
        .to_owned()
    }

    fn admits(self, entry: &Entry) -> bool {
        match self {
            Self::All => true,
            Self::Enabled => entry.enabled,
            Self::Disabled => !entry.enabled,
            Self::NeedsAttention => entry.needs_attention(),
            Self::Updates => entry
                .package
                .as_ref()
                .is_some_and(|row| matches!(row.state, PackageState::Update(_))),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Sort {
    #[default]
    Name,
    Contributions,
}

/// The viewer's whole model.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Extensions {
    pub entries: Vec<Entry>,
    /// Problems naming no entry (a registration from an unknown origin).
    pub unattributed_problems: Vec<String>,
    /// By package, the vendors' files that its allowed plugins need.
    pub package_files: BTreeMap<String, Vec<VendorFiles>>,
}

impl Extensions {
    /// The model of `catalog`.
    pub fn from_snapshot(catalog: &CatalogSnapshot) -> Self {
        let mut entries: Vec<Entry> = catalog
            .plugins
            .iter()
            .map(|plugin| plugin_entry(catalog, plugin))
            .collect();
        // A library is the loaded form of a plugin whose descriptor id it
        // carries (one library per plugin): its row folds into the plugin's.
        // One with no descriptor of that id (a bundle, a plugin of its own
        // metadata) keeps a row of its own.
        merge_libraries(&mut entries, catalog.libraries.iter().map(library_entry));
        entries.push(Entry {
            id: "engine".into(),
            name: "Pulsar engine".into(),
            description: "What the engine itself registers: its own editors, roles, \
                          settings and scene seams."
                .into(),
            version: None,
            author: None,
            links: Vec::new(),
            license: None,
            readme: Default::default(),
            changelog: Default::default(),
            kind: EntryKind::Engine,
            enabled: true,
            source: "engine crates".into(),
            groups: groups(&catalog.engine),
            provides: Vec::new(),
            requirements: Vec::new(),
            required_by: Vec::new(),
            problems: Vec::new(),
            external: Vec::new(),
            package: None,
        });
        let attributed: Vec<String> = entries
            .iter()
            .flat_map(|entry| entry.problems.clone())
            .collect();
        let unattributed_problems = catalog
            .problems
            .iter()
            .map(ToString::to_string)
            .chain(
                catalog
                    .activation_problems()
                    .iter()
                    .map(ToString::to_string),
            )
            .filter(|problem| !attributed.contains(problem))
            .collect();
        Self {
            entries,
            unattributed_problems,
            package_files: BTreeMap::new(),
        }
    }

    /// The vendors' files that plugin `id` still waits for.
    pub fn waits_for(&self, id: &str) -> Option<&VendorFiles> {
        let of_entries = self.entries.iter().flat_map(|entry| &entry.external);
        of_entries
            .chain(self.package_files.values().flatten())
            .find(|files| files.request.plugin == id && files.state != State::Ready)
    }

    /// List the open project's own plugins. They are not in the catalog: the
    /// game built from the project links them; a loaded one is in the catalog
    /// already (`apply_build_status`).
    /// `allowed`: whether the user allowed this project's plugins; `listed`:
    /// its `Pulsar.toml` `[plugins]`.
    pub fn add_project_plugins(
        &mut self,
        local: &LocalPlugins,
        allowed: bool,
        listed: &ProjectPlugins,
        store: &ExternalStore,
    ) {
        for plugin in &local.plugins {
            let descriptor = &plugin.descriptor;
            // The catalog does not know it, so listing it in Pulsar.toml is
            // not "not installed".
            let not_installed = pulsar_plugins::Problem::NotInstalled {
                plugin: descriptor.id.clone(),
            }
            .to_string();
            self.unattributed_problems
                .retain(|problem| *problem != not_installed);
            let taken = self.entry(&descriptor.id).is_some();
            let mut problems = Vec::new();
            if taken {
                problems.push(format!(
                    "the id `{}` is taken by another extension, so this one is not built",
                    descriptor.id
                ));
            }
            if !allowed {
                problems.push(
                    "Not built: this project's plugins are not allowed on this machine".to_owned(),
                );
            }
            let wanted = listed
                .says(&descriptor.id)
                .unwrap_or(descriptor.enabled_by_default);
            self.entries.push(Entry {
                id: if taken {
                    plugin.dir.clone()
                } else {
                    descriptor.id.clone()
                },
                name: descriptor.name.clone(),
                description: descriptor.description.clone(),
                version: descriptor.version.clone(),
                author: descriptor.authors.clone(),
                links: descriptor.links(),
                license: descriptor.license.clone(),
                readme: blocks_of(plugin.readme.as_ref(), descriptor.repository.as_deref()),
                changelog: blocks_of(plugin.changelog.as_ref(), descriptor.repository.as_deref()),
                kind: EntryKind::Project,
                enabled: wanted && allowed && !taken,
                source: plugin.dir.clone(),
                groups: Vec::new(),
                provides: descriptor.provides.iter().map(|c| c.id.clone()).collect(),
                requirements: Vec::new(),
                required_by: Vec::new(),
                problems,
                external: VendorFiles::of(descriptor, store),
                package: None,
            });
        }
        for broken in &local.broken {
            self.entries.push(Entry {
                id: broken.dir.clone(),
                name: broken.dir.clone(),
                description: "A plugin of this project that cannot be built.".into(),
                version: None,
                author: None,
                links: Vec::new(),
                license: None,
                readme: Default::default(),
                changelog: Default::default(),
                kind: EntryKind::Project,
                enabled: false,
                source: broken.dir.clone(),
                groups: Vec::new(),
                provides: Vec::new(),
                requirements: Vec::new(),
                required_by: Vec::new(),
                problems: vec![broken.message.clone()],
                external: Vec::new(),
                package: None,
            });
        }
    }

    /// How the project's plugins stand in the editor: a loaded one is shown
    /// as the project's, a failed one with why.
    pub fn apply_build_status(&mut self, statuses: &[Status]) {
        for status in statuses {
            let Some(entry) = self.entries.iter_mut().find(|entry| {
                entry.id == status.id || entry.id == status.dir || entry.source == status.dir
            }) else {
                continue;
            };
            match &status.state {
                LoadState::Loaded => {
                    entry.kind = EntryKind::Project;
                    entry.enabled = true;
                    entry.source = status.dir.clone();
                }
                LoadState::NeedsBuild => {
                    entry
                        .problems
                        .push("Needs building for the editor (the Build button above).".into());
                }
                LoadState::Building => {
                    entry.description = format!("{} (building for the editor)", entry.description);
                }
                LoadState::Failed(why) => {
                    entry
                        .problems
                        .push(format!("Not loaded in the editor: {why}"));
                }
            }
        }
    }

    /// The vendors' files of the plugins this program links, and how each
    /// stands.
    pub fn add_installed_externals(
        &mut self,
        installed: &[PluginDescriptor],
        store: &ExternalStore,
    ) {
        for descriptor in installed {
            let entry = self.entries.iter_mut().find(|e| e.id == descriptor.id);
            if let Some(entry) = entry {
                entry.external = VendorFiles::of(descriptor, store);
            }
        }
    }

    /// List the project's packages. `updates`: the newer release of each, as
    /// last checked. A plugin's id and a package's can be the same, so the
    /// entry's id is `package:<id>`.
    pub fn add_packages(&mut self, overview: &Overview, updates: &BTreeMap<String, String>) {
        for info in &overview.packages {
            let state = if !info.downloaded {
                PackageState::Missing
            } else {
                match updates.get(&info.id) {
                    Some(newer)
                        if info.listed
                            && !info.pinned
                            && info.local.is_none()
                            && info.version.as_ref() != Some(newer) =>
                    {
                        PackageState::Update(newer.clone())
                    }
                    _ => PackageState::Installed,
                }
            };
            let problems = match state {
                PackageState::Missing => vec![t!("Packages.Problem.Missing").into_owned()],
                _ => Vec::new(),
            };
            let source = match (&info.local, &info.folder) {
                (Some(local), _) => local.clone(),
                (None, Some(folder)) => format!("{}/{folder}", info.repository),
                (None, None) => info.repository.clone(),
            };
            let shown = of_package(PackageText {
                version: info.version.as_deref(),
                license: &info.license,
                repository: Some(&info.repository).filter(|_| info.local.is_none()),
                folder: info.folder.as_deref(),
                readme: info.readme.as_deref(),
                plugin_files: info.plugin_files.as_ref(),
            });
            self.entries.push(Entry {
                id: format!("package:{}", info.id),
                name: info.name.clone(),
                description: info.description.clone(),
                version: shown.version,
                author: shown.author,
                links: shown.links,
                license: shown.license,
                readme: shown.readme,
                changelog: Default::default(),
                kind: EntryKind::Package,
                enabled: info.downloaded,
                source,
                groups: Vec::new(),
                provides: Vec::new(),
                requirements: Vec::new(),
                required_by: info.needed_by.clone(),
                problems,
                external: self
                    .package_files
                    .get(&info.id)
                    .cloned()
                    .unwrap_or_default(),
                package: Some(PackageRow {
                    info: info.clone(),
                    state,
                }),
            });
        }
    }

    pub fn entry(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    /// How many entries `filter` admits (before any search).
    pub fn count(&self, filter: Filter) -> usize {
        self.entries
            .iter()
            .filter(|entry| filter.admits(entry))
            .count()
    }

    /// The rows that show `visible` (from [`Self::visible`] with the same
    /// `query`): each group under its heading, without the entries of a
    /// `closed` one. A search is one list, so that the best match is first.
    pub fn rows(&self, visible: &[usize], query: &str, closed: &HashSet<Section>) -> Vec<ListRow> {
        if !query.trim().is_empty() {
            return visible.iter().copied().map(ListRow::Entry).collect();
        }
        let mut rows = Vec::new();
        for section in [
            Section::NeedsAttention,
            Section::Installed,
            Section::ComesWithPulsar,
        ] {
            let members: Vec<usize> = visible
                .iter()
                .copied()
                .filter(|&index| self.entries[index].section() == section)
                .collect();
            if members.is_empty() {
                continue;
            }
            rows.push(ListRow::Section(section, members.len()));
            if !closed.contains(&section) {
                rows.extend(members.into_iter().map(ListRow::Entry));
            }
        }
        rows
    }

    /// The entries to list, as indices into [`Self::entries`]: by group, or by
    /// how well they match a search, and then by `sort`.
    pub fn visible(&self, filter: Filter, query: &str, sort: Sort) -> Vec<usize> {
        let query = query.trim().to_lowercase();
        let mut indices: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| {
                filter.admits(entry) && (query.is_empty() || entry.matches(&query))
            })
            .map(|(index, _)| index)
            .collect();
        let name = |index: &usize| self.entries[*index].name.to_lowercase();
        // Packages first, those the project asked for before those they
        // brought in.
        let rank = |index: &usize| match &self.entries[*index].package {
            Some(row) if row.info.listed => 0,
            Some(_) => 1,
            None => 2,
        };
        match sort {
            Sort::Name => indices.sort_by_key(|index| (rank(index), name(index))),
            Sort::Contributions => indices.sort_by(|a, b| {
                rank(a)
                    .cmp(&rank(b))
                    .then_with(|| {
                        self.entries[*b]
                            .contribution_count()
                            .cmp(&self.entries[*a].contribution_count())
                    })
                    .then_with(|| name(a).cmp(&name(b)))
            }),
        }
        // Both keep the order above among equals.
        if query.is_empty() {
            indices.sort_by_key(|&index| self.entries[index].section());
        } else {
            indices.sort_by_key(|&index| self.entries[index].match_rank(&query));
        }
        indices
    }
}

fn plugin_entry(catalog: &CatalogSnapshot, plugin: &CatalogPlugin) -> Entry {
    let descriptor = plugin.descriptor;
    let mut problems: Vec<String> = catalog
        .activation
        .iter()
        .flat_map(|resolution| {
            resolution
                .problems_of(&descriptor.id)
                .map(|problem| resolution.explain(problem))
        })
        .collect();
    problems.extend(
        catalog
            .problems
            .iter()
            .filter(|problem| names(problem, descriptor))
            .map(ToString::to_string),
    );
    let requirements = plugin
        .requirements
        .iter()
        .map(|requirement| {
            let (state, note) = match &requirement.state {
                RequirementState::Met { provider } => (RowState::Met, format!("met by {provider}")),
                RequirementState::AbsentOptional => (
                    RowState::Absent,
                    "optional; nothing enabled provides it".to_string(),
                ),
                RequirementState::Unmet(problem) => (RowState::Unmet, problem.to_string()),
                RequirementState::Inactive => (
                    RowState::Inactive,
                    if requirement.providers.is_empty() {
                        "no installed plugin provides it".to_string()
                    } else {
                        format!("provided by {}", requirement.providers.join(", "))
                    },
                ),
            };
            RequirementRow {
                contract: requirement.required.id.clone(),
                optional: requirement.required.optional,
                state,
                note,
            }
        })
        .collect();
    let mut groups = groups(&plugin.contributions);
    // Each feature's reads, linked to their provider.
    for group in groups.iter_mut().filter(|g| g.category == "render.feature") {
        for item in &mut group.items {
            for link in plugin.reads.iter().filter(|link| link.feature == item.id) {
                let provider = match &link.provider {
                    Provider::Plugin { plugin, contract } => format!("{contract} ({plugin})"),
                    Provider::Engine => "the engine".to_string(),
                    Provider::Nobody => "nobody".to_string(),
                };
                let read = format!("reads {}", link.key);
                if let Some(detail) = item.details.iter_mut().find(|d| **d == read) {
                    *detail = format!("reads {} from {provider}", link.key);
                }
            }
        }
    }
    let repository = descriptor.repository.as_deref();
    let readme = blocks_of(
        pulsar_plugins::document_of(&descriptor.id, PluginDocument::README).as_ref(),
        repository,
    );
    let changelog = blocks_of(
        pulsar_plugins::document_of(&descriptor.id, PluginDocument::CHANGELOG).as_ref(),
        repository,
    );
    Entry {
        id: descriptor.id.clone(),
        name: descriptor.name.clone(),
        description: descriptor.description.clone(),
        version: descriptor.version.clone(),
        author: descriptor.authors.clone(),
        links: descriptor.links(),
        license: descriptor.license.clone(),
        readme,
        changelog,
        kind: if descriptor.editor_only {
            EntryKind::EditorTool
        } else {
            EntryKind::Plugin
        },
        enabled: plugin.enabled,
        source: descriptor.root.clone(),
        groups,
        provides: descriptor
            .provides
            .iter()
            .map(|contract| {
                format!(
                    "{} ({} v{}: {})",
                    contract.id,
                    contract.kind,
                    contract.version,
                    contract.members.join(", ")
                )
            })
            .collect(),
        requirements,
        required_by: plugin.required_by.iter().map(|id| id.to_string()).collect(),
        external: Vec::new(),
        problems,
        package: None,
    }
}

/// What is read of a package to show its page.
pub(crate) struct PackageText<'a> {
    pub version: Option<&'a str>,
    pub license: &'a str,
    /// `owner/repository`; `None` for a folder of the project.
    pub repository: Option<&'a String>,
    pub folder: Option<&'a str>,
    pub readme: Option<&'a str>,
    /// The `pulsar-plugin.toml` and `Cargo.toml` of its first plugin.
    pub plugin_files: Option<&'a (String, Option<String>)>,
}

/// What a package's page says about it.
pub(crate) struct PackageShown {
    pub version: Option<String>,
    pub author: Option<String>,
    pub license: Option<String>,
    pub links: Vec<PluginLink>,
    pub readme: std::sync::Arc<Vec<String>>,
}

/// The facts and README of a package, the same before and after it is added.
pub(crate) fn of_package(package: PackageText<'_>) -> PackageShown {
    let repository = package
        .repository
        .filter(|repository| !repository.is_empty())
        .map(|repository| format!("https://github.com/{repository}"));
    // What its first plugin's files say; without them, only where it is.
    let mut plugin = package
        .plugin_files
        .and_then(|(descriptor, _)| PluginDescriptor::parse(descriptor).ok())
        .unwrap_or_else(|| {
            PluginDescriptor::parse("id = \"package\"\nname = \"package\"\nroot = \"package\"")
                .expect("an empty descriptor parses")
        });
    let manifest = package
        .plugin_files
        .and_then(|(_, manifest)| manifest.as_deref())
        .and_then(|manifest| toml::from_str::<toml::Table>(manifest).ok());
    if let Some(manifest) = manifest {
        plugin.apply_manifest(&manifest);
    }
    if plugin.repository.is_none() {
        plugin.repository.clone_from(&repository);
    }
    let links = plugin.links();
    // Relative links start where the README is in the repository.
    let path = match package.folder {
        Some(folder) => format!("{folder}/README.md"),
        None => "README.md".to_owned(),
    };
    let readme = package
        .readme
        .map(|text| crate::readme::blocks(text, &path, repository.as_deref()))
        .unwrap_or_default();
    // The package's version and license, not its plugin's.
    let license = Some(package.license)
        .filter(|license| !license.is_empty())
        .map(str::to_owned)
        .or(plugin.license);
    PackageShown {
        version: package.version.map(str::to_owned),
        author: plugin.authors,
        license,
        links,
        readme: std::sync::Arc::new(readme),
    }
}

/// The blocks of `document`, its relative links going to `repository`.
fn blocks_of(
    document: Option<&pulsar_plugins::Document>,
    repository: Option<&str>,
) -> std::sync::Arc<Vec<String>> {
    std::sync::Arc::new(
        document
            .map(|document| crate::readme::blocks(&document.text, &document.path, repository))
            .unwrap_or_default(),
    )
}

/// Whether a catalog problem names `descriptor`'s plugin.
fn names(
    problem: &plugin_manager::CatalogProblem,
    descriptor: &pulsar_plugins::PluginDescriptor,
) -> bool {
    use plugin_manager::CatalogProblem as P;
    match problem {
        P::UnknownOrigin { .. } => false,
        P::DuplicateId { origin, .. } => descriptor.owns(origin),
        P::UnprovidedBuffer { plugin, .. }
        | P::UndeclaredRead { plugin, .. }
        | P::UndeclaredTraitUse { plugin, .. }
        | P::UndeclaredTraitDefinition { plugin, .. } => *plugin == descriptor.id,
    }
}

/// Add the library entries to `entries`: each folds into the plugin entry of
/// its id, or is a row of its own when no plugin has it.
fn merge_libraries(entries: &mut Vec<Entry>, libraries: impl IntoIterator<Item = Entry>) {
    for library in libraries {
        match entries
            .iter_mut()
            .find(|entry| entry.kind != EntryKind::Library && entry.id == library.id)
        {
            Some(plugin) => fold_library(plugin, library),
            None => entries.push(library),
        }
    }
}

/// Fold the loaded library of `plugin` into its entry: what the library's
/// editor plugin brings joins the plugin's contributions, and its file is part
/// of the entry's source.
fn fold_library(plugin: &mut Entry, library: Entry) {
    for group in library.groups {
        match plugin
            .groups
            .iter_mut()
            .find(|existing| existing.category == group.category)
        {
            Some(existing) => {
                for item in group.items {
                    if !existing.items.iter().any(|have| have.id == item.id) {
                        existing.items.push(item);
                    }
                }
            }
            None => plugin.groups.push(group),
        }
    }
    plugin.groups.sort_by(|a, b| a.category.cmp(&b.category));
    if plugin.version.is_none() {
        plugin.version = library.version;
    }
    if plugin.author.is_none() {
        plugin.author = library.author;
    }
    plugin.source = format!("{} · {}", plugin.source, library.source);
}

fn library_entry(library: &PluginDetails) -> Entry {
    let item = |label: &String| Item {
        id: label.clone(),
        label: label.clone(),
        details: Vec::new(),
    };
    let group = |category: &str, title: &str, items: &[String]| Group {
        category: category.into(),
        title: title.into(),
        items: items.iter().map(item).collect(),
    };
    let groups = [
        group("editor.file_type", "File types", &library.file_types),
        group("editor.editor", "Editors", &library.editors),
        group("component.definition", "Components", &library.components),
        group("editor.ai_tool", "AI tools", &library.ai_tools),
    ]
    .into_iter()
    .filter(|group| !group.items.is_empty())
    .collect();
    let metadata = &library.metadata;
    Entry {
        id: metadata.id.to_string(),
        name: metadata.name.clone(),
        description: metadata.description.clone(),
        version: (!metadata.version.trim().is_empty()).then(|| metadata.version.clone()),
        author: (!metadata.author.trim().is_empty()).then(|| metadata.author.clone()),
        links: Vec::new(),
        license: None,
        readme: Default::default(),
        changelog: Default::default(),
        kind: EntryKind::Library,
        enabled: true,
        source: library.library_path.display().to_string(),
        groups,
        provides: Vec::new(),
        requirements: Vec::new(),
        required_by: Vec::new(),
        problems: Vec::new(),
        external: Vec::new(),
        package: None,
    }
}

/// `summaries` grouped by category, in category order. A render feature
/// registration is shown as its features (each with its nodes and reads),
/// a linked editor provider with what it brings.
fn groups(summaries: &[Summary]) -> Vec<Group> {
    let mut groups: Vec<Group> = Vec::new();
    let mut push =
        |category: &str, item: Item| match groups.iter_mut().find(|g| g.category == category) {
            Some(group) => group.items.push(item),
            None => groups.push(Group {
                category: category.to_string(),
                title: title_of(category),
                items: vec![item],
            }),
        };
    for summary in summaries {
        // Shown in the page's header and links, not as something it adds.
        if summary.category == PluginDocument::CATEGORY {
            continue;
        }
        if summary.category == "render.features" {
            for feature in &summary.children {
                push(
                    "render.feature",
                    Item {
                        id: feature.id.clone(),
                        label: feature.label.clone(),
                        details: feature.children.iter().map(child_line).collect(),
                    },
                );
            }
            continue;
        }
        push(
            summary.category,
            Item {
                id: summary.id.clone(),
                label: summary.label.clone(),
                details: summary.children.iter().map(child_line).collect(),
            },
        );
    }
    groups.sort_by(|a, b| a.category.cmp(&b.category));
    groups
}

fn child_line(child: &Summary) -> String {
    match child.category {
        "render.node" => format!("node {} ({})", child.id, child.label),
        "render.reads" => format!("reads {}", child.id),
        _ => format!("{}: {}", title_of(child.category), child.label),
    }
}

/// A person's name for a category id (`render.feature` -> "Render
/// features"): the known ones by name, any other from its words.
pub fn title_of(category: &str) -> String {
    let known = match category {
        "render.feature" => Some("Render features"),
        "component.class" => Some("Component classes"),
        "settings.group" => Some("Settings groups"),
        "settings.project" => Some("Project settings"),
        "plugin.translations" => Some("Translations"),
        "editor.provider" => Some("Editors"),
        "editor.create_entry" => Some("Create menu entries"),
        "asset.importer" => Some("Importers"),
        "asset.import_companion" => Some("Import companions"),
        "asset.exporter" => Some("Exporters"),
        "asset.surface_reader" => Some("Surface readers"),
        "asset.switch" => Some("Asset switches"),
        "fs.file_providers" => Some("Plugin folders"),
        "gameplay.roles" => Some("Gameplay roles"),
        "traits.definition" => Some("Traits"),
        "traits.implementer_sources" => Some("Trait implementer sources"),
        "traits.native_implementers" => Some("Trait implementations"),
        _ => None,
    };
    if let Some(known) = known {
        return known.to_string();
    }
    let words = category.replace(['.', '_'], " ");
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod project_plugin_tests {
    use pulsar_project::local_plugins::{BrokenPlugin, LocalPlugin};

    use super::*;

    fn local() -> LocalPlugins {
        LocalPlugins {
            plugins: vec![LocalPlugin {
                dir: "extensions/spinner".into(),
                descriptor: pulsar_plugins::PluginDescriptor::parse(
                    "id = \"game.spinner\"\nname = \"Spinner\"\nroot = \"spinner_plugin\"\n",
                )
                .unwrap(),
                readme: None,
                changelog: None,
                crates: Vec::new(),
            }],
            broken: vec![BrokenPlugin {
                dir: "extensions/garbled".into(),
                message: "no descriptor".into(),
            }],
        }
    }

    /// One where nothing was accepted.
    fn store() -> ExternalStore {
        ExternalStore::at("no-such-folder".into())
    }

    #[test]
    fn what_a_plugin_needs_of_its_vendor_is_listed_with_how_it_stands() {
        let mut local = local();
        local.plugins[0].descriptor = with_an_sdk("game.spinner");
        let mut model = Extensions::default();
        model.add_project_plugins(&local, true, &ProjectPlugins::default(), &store());
        let external = &model.entry("game.spinner").unwrap().external;
        assert_eq!(external.len(), 1);
        assert_eq!(external[0].request.external.name, "Example SDK");
        assert_eq!(external[0].state, State::NeedsLicense);
        assert!(model.waits_for("game.spinner").is_some());
    }

    #[test]
    fn a_package_lists_what_its_plugins_need_of_their_vendors() {
        let plugin = with_an_sdk("acme.talk");
        let mut model = Extensions::default();
        model
            .package_files
            .insert("acme.pack".into(), VendorFiles::of(&plugin, &store()));
        let overview = Overview {
            packages: vec![PackageInfo {
                id: "acme.pack".into(),
                ..PackageInfo::default()
            }],
            disagreement: None,
        };
        model.add_packages(&overview, &BTreeMap::new());
        let files = &model.entry("package:acme.pack").unwrap().external;
        // The license is accepted for the plugin, not for its package.
        assert_eq!(files[0].request.plugin, "acme.talk");
        assert_eq!(model.waits_for("acme.talk"), Some(&files[0]));
        assert_eq!(model.waits_for("acme.pack"), None);
    }

    fn with_an_sdk(id: &str) -> PluginDescriptor {
        let sha = "0".repeat(64);
        PluginDescriptor::parse(&format!(
            r#"
            id = "{id}"
            name = "Spinner"
            root = "spinner_plugin"
            [[external]]
            id = "sdk"
            name = "Example SDK"
            vendor = "Example"
            version = "1"
            url = "https://x.test"
            license = {{ path = "LICENSE.txt", size = 5, sha256 = "{sha}" }}
            files = [{{ path = "x.h", size = 6, sha256 = "{sha}" }}]
            "#
        ))
        .unwrap()
    }

    #[test]
    fn a_project_plugin_is_listed_as_the_projects_and_waits_to_be_allowed() {
        let mut model = Extensions::default();
        model.add_project_plugins(&local(), false, &ProjectPlugins::default(), &store());
        let spinner = model.entry("game.spinner").unwrap();
        assert_eq!(spinner.kind, EntryKind::Project);
        assert!(!spinner.enabled && spinner.needs_attention());
        let broken = model.entry("extensions/garbled").unwrap();
        assert_eq!(broken.problems, ["no descriptor"]);

        let mut model = Extensions::default();
        model.add_project_plugins(&local(), true, &ProjectPlugins::default(), &store());
        let spinner = model.entry("game.spinner").unwrap();
        assert!(spinner.enabled && !spinner.needs_attention());

        model.apply_build_status(&[Status {
            id: "game.spinner".into(),
            dir: "extensions/spinner".into(),
            state: LoadState::Failed("no sources".into()),
        }]);
        let spinner = model.entry("game.spinner").unwrap();
        assert!(spinner.problems[0].contains("no sources"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulsar_plugins::{PluginDescriptor, ProjectPlugins};

    fn installed() -> &'static [PluginDescriptor] {
        let parse = |source: &str| PluginDescriptor::parse(source).unwrap();
        Box::leak(Box::new([
            parse(
                r#"
                id = "p.fog"
                name = "Fog"
                description = "Media"
                root = "fog_plugin"
                requires = [{ id = "p.lights.rows" }]
                "#,
            ),
            parse(
                r#"
                id = "p.lights"
                name = "Lights"
                root = "lights_plugin"
                provides = [{ id = "p.lights.rows", kind = "buffer", members = ["lights"] }]
                "#,
            ),
            parse(
                r#"
                id = "p.viewer"
                name = "Viewer"
                root = "viewer_plugin"
                editor_only = true
                "#,
            ),
        ]))
    }

    fn contributions() -> Vec<Summary> {
        let mut features = Summary::new("render.features", "fog", "Render features", "fog_plugin");
        features.children = vec![Summary {
            children: vec![
                Summary::new("render.node", "fog.march", "March", "fog_plugin"),
                Summary::new("render.reads", "lights", "lights", "fog_plugin"),
            ],
            ..Summary::new("render.feature", "helio.fog", "helio.fog", "fog_plugin")
        }];
        vec![
            features,
            Summary::new("settings.group", "fog", "Fog", "fog_plugin"),
            Summary::new(
                "editor.provider",
                "levels",
                "Level Editor",
                "engine:ui_core",
            ),
        ]
    }

    /// The viewer's model, headless: one snapshot gives every entry (the
    /// engine labelled as such), each feature with its nodes and the buffer
    /// it reads linked to its provider, and the counts the filters show.
    #[test]
    fn the_model_is_read_from_one_snapshot() {
        let resolution = pulsar_plugins::resolve(installed(), &ProjectPlugins::default());
        let catalog = CatalogSnapshot::from_parts(installed(), contributions(), Some(resolution));
        let model = Extensions::from_snapshot(&catalog);
        assert_eq!(
            model
                .entries
                .iter()
                .map(|e| (e.id.as_str(), e.kind))
                .collect::<Vec<_>>(),
            [
                ("p.fog", EntryKind::Plugin),
                ("p.lights", EntryKind::Plugin),
                ("p.viewer", EntryKind::EditorTool),
                ("engine", EntryKind::Engine),
            ]
        );
        let fog = model.entry("p.fog").unwrap();
        let features = fog
            .groups
            .iter()
            .find(|g| g.category == "render.feature")
            .unwrap();
        assert_eq!(features.title, "Render features");
        assert_eq!(
            features.items[0].details,
            [
                "node fog.march (March)",
                "reads lights from p.lights.rows (p.lights)"
            ]
        );
        assert_eq!(fog.requirements[0].note, "met by p.lights");
        assert_eq!(model.entry("p.lights").unwrap().required_by, ["p.fog"]);
        let engine = model.entry("engine").unwrap();
        assert_eq!(engine.groups[0].title, "Editors");
        assert_eq!(engine.groups[0].items[0].label, "Level Editor");

        assert_eq!(model.count(Filter::All), 4);
        assert_eq!(model.count(Filter::Enabled), 4);
        assert_eq!(model.count(Filter::NeedsAttention), 0);
        // Search reaches contributions: a node id finds its plugin.
        let found = model.visible(Filter::All, "MARCH", Sort::Name);
        assert_eq!(found.len(), 1);
        assert_eq!(model.entries[found[0]].id, "p.fog");
        // By contributions, the plugin with most comes first.
        assert_eq!(
            model.entries[model.visible(Filter::All, "", Sort::Contributions)[0]].id,
            "p.fog"
        );
    }

    #[test]
    fn a_plugin_entry_uses_its_metadata_and_link_list() {
        let parse = |source: &str| PluginDescriptor::parse(source).unwrap();
        let installed: &'static [PluginDescriptor] = Box::leak(Box::new([parse(
            r#"
            id = "p.links"
            name = "Links"
            root = "links_plugin"
            version = "1.2.3"
            authors = "Alice <alice@example.com>: Bob <bob@example.com>"
            documentation = "https://docs.example/a"
            homepage = "https://home.example/a"
            repository = "https://github.com/acme/a"
            "#,
        )]));
        let resolution = pulsar_plugins::resolve(installed, &ProjectPlugins::default());
        let catalog = CatalogSnapshot::from_parts(installed, Vec::new(), Some(resolution));
        let model = Extensions::from_snapshot(&catalog);
        let entry = model.entry("p.links").unwrap();
        assert_eq!(entry.version.as_deref(), Some("1.2.3"));
        assert_eq!(entry.author.as_deref(), Some("Alice, Bob"));
        assert_eq!(
            entry
                .links
                .iter()
                .map(|link| (link.label.as_str(), link.url.as_str()))
                .collect::<Vec<_>>(),
            [
                ("Documentation", "https://docs.example/a"),
                ("Homepage", "https://home.example/a"),
                ("Repository", "https://github.com/acme/a"),
            ]
        );
    }

    /// One library per plugin: the library's row folds into its plugin's (so
    /// the list shows each plugin once), and a library no descriptor owns
    /// keeps a row of its own.
    #[test]
    fn a_library_folds_into_the_plugin_of_its_id() {
        let resolution = pulsar_plugins::resolve(installed(), &ProjectPlugins::default());
        let catalog = CatalogSnapshot::from_parts(installed(), contributions(), Some(resolution));
        let mut entries = Extensions::from_snapshot(&catalog).entries;
        let before = entries.len();
        let library = |id: &str, editor: &str| Entry {
            id: id.into(),
            name: "lib".into(),
            description: String::new(),
            version: None,
            author: None,
            links: Vec::new(),
            license: None,
            readme: Default::default(),
            changelog: Default::default(),
            kind: EntryKind::Library,
            enabled: true,
            source: format!("plugins/editor/{id}.dll"),
            groups: vec![Group {
                category: "editor.editor".into(),
                title: "Editors".into(),
                items: vec![Item {
                    id: editor.into(),
                    label: editor.into(),
                    details: Vec::new(),
                }],
            }],
            provides: Vec::new(),
            requirements: Vec::new(),
            required_by: Vec::new(),
            problems: Vec::new(),
            external: Vec::new(),
            package: None,
        };
        merge_libraries(
            &mut entries,
            [library("p.fog", "Fog Editor"), library("bundle.x", "X")],
        );
        // The fog library folded in; the unowned one is a row of its own.
        assert_eq!(entries.len(), before + 1);
        assert_eq!(
            entries.iter().filter(|e| e.id == "p.fog").count(),
            1,
            "each plugin is listed once"
        );
        let fog = entries.iter().find(|e| e.id == "p.fog").unwrap();
        assert_eq!(fog.kind, EntryKind::Plugin);
        assert!(fog.source.contains("fog_plugin") && fog.source.contains("p.fog.dll"));
        assert!(fog
            .groups
            .iter()
            .any(|g| g.category == "editor.editor" && g.items[0].label == "Fog Editor"));
        // Its own contributions are still there.
        assert!(fog.groups.iter().any(|g| g.category == "render.feature"));
        let bundle = entries.iter().find(|e| e.id == "bundle.x").unwrap();
        assert_eq!(bundle.kind, EntryKind::Library);
    }

    /// Packages come before plugins, the listed ones first, each with its
    /// state; an update is offered only where Update would move it.
    #[test]
    fn packages_are_listed_first_with_how_they_stand() {
        let package = |id: &str, listed: bool, downloaded: bool, pinned: bool| PackageInfo {
            id: id.into(),
            name: id.into(),
            version: Some("1.0.0".into()),
            repository: "acme/pack".into(),
            listed,
            downloaded,
            pinned,
            ..PackageInfo::default()
        };
        let overview = Overview {
            packages: vec![
                package("a.brought", false, true, false),
                package("b.gone", true, false, false),
                package("c.newer", true, true, false),
                package("d.pinned", true, true, true),
            ],
            disagreement: None,
        };
        let updates = overview
            .packages
            .iter()
            .map(|p| (p.id.clone(), "1.1.0".to_owned()))
            .collect();
        let catalog = CatalogSnapshot::from_parts(installed(), contributions(), None);
        let mut model = Extensions::from_snapshot(&catalog);
        model.add_packages(&overview, &updates);

        let shown: Vec<&str> = model
            .visible(Filter::All, "", Sort::Name)
            .into_iter()
            .map(|index| model.entries[index].id.as_str())
            .take(4)
            .collect();
        assert_eq!(
            shown,
            [
                "package:b.gone",
                "package:c.newer",
                "package:d.pinned",
                "package:a.brought"
            ]
        );
        let state = |id: &str| {
            let entry = model.entry(&format!("package:{id}")).unwrap();
            entry.package.as_ref().unwrap().state.clone()
        };
        assert_eq!(state("a.brought"), PackageState::Installed);
        assert_eq!(state("b.gone"), PackageState::Missing);
        assert_eq!(state("c.newer"), PackageState::Update("1.1.0".into()));
        assert_eq!(state("d.pinned"), PackageState::Installed);
        assert!(model.entry("package:b.gone").unwrap().needs_attention());
        assert_eq!(model.count(Filter::Updates), 1);
        assert_eq!(model.visible(Filter::All, "acme/pack", Sort::Name).len(), 4);
    }

    fn entry(id: &str, name: &str, description: &str, detail: &str) -> Entry {
        Entry {
            id: id.into(),
            name: name.into(),
            description: description.into(),
            version: None,
            author: None,
            links: Vec::new(),
            license: None,
            readme: Default::default(),
            changelog: Default::default(),
            kind: EntryKind::Plugin,
            enabled: true,
            source: String::new(),
            groups: vec![Group {
                category: "language".into(),
                title: "Language".into(),
                items: vec![Item {
                    id: id.into(),
                    label: id.into(),
                    details: vec![detail.into()],
                }],
            }],
            provides: Vec::new(),
            requirements: Vec::new(),
            required_by: Vec::new(),
            problems: Vec::new(),
            external: Vec::new(),
            package: None,
        }
    }

    #[test]
    fn a_search_puts_the_best_match_first() {
        let model = Extensions {
            entries: vec![
                entry("a", "Alpha", "Reads scene.json files.", ""),
                entry("b", "Beta", "", "Editor file type: Data (.json)"),
                entry("c", "Aardvark", "", "writes a.json"),
                entry("d", "JSON tools", "", ""),
            ],
            ..Extensions::default()
        };
        let found = |query: &str| -> Vec<&str> {
            model
                .visible(Filter::All, query, Sort::Name)
                .into_iter()
                .map(|index| model.entries[index].id.as_str())
                .collect()
        };
        assert_eq!(found("json"), ["d", "b", "a", "c"]);
        // "JSON tools" has no ".json" anywhere, so the dot leaves it out.
        assert_eq!(found(".json"), ["b", "a", "c"]);
    }

    #[test]
    fn the_list_is_grouped_until_a_search() {
        let mut broken = entry("broken", "Broken", "", "");
        broken.problems.push("does not load".into());
        let mut own = entry("own", "Own", "", "");
        own.kind = EntryKind::Project;
        let model = Extensions {
            entries: vec![entry("shipped", "Apple", "", ""), own, broken],
            ..Extensions::default()
        };
        let visible = model.visible(Filter::All, "", Sort::Name);
        assert_eq!(
            model.rows(&visible, "", &HashSet::new()),
            [
                ListRow::Section(Section::NeedsAttention, 1),
                ListRow::Entry(2),
                ListRow::Section(Section::Installed, 1),
                ListRow::Entry(1),
                ListRow::Section(Section::ComesWithPulsar, 1),
                ListRow::Entry(0),
            ]
        );
        let closed = HashSet::from([Section::Installed]);
        assert_eq!(model.rows(&visible, "", &closed).len(), 5);
        let found = model.visible(Filter::All, "apple", Sort::Name);
        assert_eq!(model.rows(&found, "apple", &closed), [ListRow::Entry(0)]);
    }

    #[test]
    fn a_row_shows_the_first_sentence() {
        assert_eq!(
            first_sentence("Edits e.g. json files. Needs jjp: https://x.test"),
            "Edits e.g. json files."
        );
        assert_eq!(first_sentence("One line\nand another"), "One line");
        assert_eq!(first_sentence(""), "");
    }

    /// A disabled provider: its consumer is disabled too, and both entries
    /// carry the named problem; the filters count them from the same data.
    #[test]
    fn a_disabled_provider_shows_its_named_problem() {
        let resolution = pulsar_plugins::resolve(
            installed(),
            &ProjectPlugins::default().with(&["p.lights"], false),
        );
        let catalog = CatalogSnapshot::from_parts(installed(), contributions(), Some(resolution));
        let model = Extensions::from_snapshot(&catalog);
        let fog = model.entry("p.fog").unwrap();
        assert!(!fog.enabled && fog.needs_attention());
        let named = "plugin p.fog needs contract p.lights.rows, provided by p.lights, which the \
                     project disables; p.fog is disabled";
        assert_eq!(fog.problems, [named]);
        assert_eq!(fog.requirements[0].state, RowState::Unmet);
        assert_eq!(model.entry("p.lights").unwrap().problems, [named]);
        assert!(model.unattributed_problems.is_empty());
        assert_eq!(model.count(Filter::Disabled), 2);
        assert_eq!(model.count(Filter::NeedsAttention), 2);
        assert_eq!(
            model.visible(Filter::Enabled, "", Sort::Name).len(),
            2,
            "the viewer and the engine"
        );
    }
}
