//! What a settings window shows, as plain data: its pages, each page's
//! sections, and the navigation tree over them (a folder, its pages, a
//! page's sections; a page with several setting groups nests each group's
//! sections under it, so at most four levels).
//!
//! The Project Settings window has one page per engine owner of the
//! `project` namespace at the top level, then a "Plugins" folder with one
//! page per plugin: every project owner a plugin's registration added
//! (`pulsar_settings::project::owner_origin`) and the plugin's own `plugin`
//! namespace groups. The Editor Settings window has one page per engine owner
//! of the `editor` namespace, then a "Plugins" folder with one page per plugin
//! that registered editor settings.
//!
//! Nothing here touches GPUI: the model is built from the settings database
//! and tested on its own.

use std::collections::{BTreeMap, BTreeSet};

use engine_state::settings::FieldType;
use engine_state::{global_config, SettingInfo, NS_EDITOR, NS_PROJECT};
use pulsar_settings::plugin::NS as NS_PLUGIN;

/// Which settings a window edits.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WindowKind {
    /// The open project's settings: the engine's and every enabled plugin's.
    Project,
    /// The editor's own settings, for every project.
    Editor,
}

/// A setting's place in the database: its namespace, owner path and key.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SettingId {
    pub namespace: String,
    pub owner: String,
    pub key: String,
}

impl SettingId {
    pub fn of(info: &SettingInfo) -> Self {
        Self {
            namespace: info.namespace.clone(),
            owner: info.owner.clone(),
            key: info.key.clone(),
        }
    }

    /// Plugin-namespace settings are layered (`engine_state::plugin_settings`):
    /// they are written through that module, not straight into the database.
    pub fn is_plugin(&self) -> bool {
        self.namespace == NS_PLUGIN
    }

    /// A string unique to this setting (an element or state key).
    pub fn key_string(&self) -> String {
        format!("{}/{}/{}", self.namespace, self.owner, self.key)
    }
}

/// One heading of a page and the settings under it, in declaration order.
#[derive(Clone, Debug)]
pub struct Section {
    /// The heading on the page (`<group>: <name>` when grouped).
    pub title: String,
    /// The settings group (owner) the section belongs to, on a page that
    /// shows several.
    pub group: Option<String>,
    /// The label of the section's tree row inside its group.
    pub name: String,
    pub settings: Vec<SettingInfo>,
    /// Every setting in it is one few people need
    /// (`pulsar_settings::project::TAG_ADVANCED`): it stands after the page's
    /// other sections, under "Advanced".
    pub advanced: bool,
    /// The tab of the page it stands on (`pulsar_settings::project::TAB_PREFIX`),
    /// `None` for the first one.
    pub tab: Option<String>,
}

/// The label of the tab of the settings that name none.
const FIRST_TAB: &str = "General";

impl Section {
    /// The label of the tab it stands on.
    pub fn tab_label(&self) -> &str {
        self.tab.as_deref().unwrap_or(FIRST_TAB)
    }
}

/// What the navigation tree and the content show for one entry.
#[derive(Clone, Debug)]
pub struct Page {
    /// Stable across rebuilds (`project:<owner>`, `plugin:<plugin id>`, ...).
    pub id: String,
    pub title: String,
    pub description: Option<String>,
    pub sections: Vec<Section>,
    /// The page sits in the Plugins folder.
    pub plugin: bool,
}

impl Page {
    pub fn setting_count(&self) -> usize {
        self.sections.iter().map(|s| s.settings.len()).sum()
    }

    /// The labels of its tabs, in order; empty when it has only one.
    pub fn tabs(&self) -> Vec<&str> {
        let mut tabs: Vec<&str> = Vec::new();
        for section in &self.sections {
            if !tabs.contains(&section.tab_label()) {
                tabs.push(section.tab_label());
            }
        }
        if tabs.len() < 2 {
            tabs.clear();
        }
        tabs
    }
}

/// The id of the Plugins folder in the tree.
pub const PLUGINS_FOLDER: &str = "folder:plugins";

/// What a tree row selects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    Folder,
    Page(usize),
    Section(usize, usize),
    /// A settings group of a page: the page and the group's first section.
    Group(usize, usize),
}

/// One visible row of the navigation tree.
#[derive(Clone, Debug)]
pub struct TreeRow {
    /// Stable id: the folder's, the page's, `<page id>/<group>`, or
    /// `<page id>#<section index>`.
    pub id: String,
    pub label: String,
    pub depth: usize,
    pub target: Target,
    /// The row has children (it shows a disclosure chevron).
    pub expandable: bool,
    pub expanded: bool,
}

/// Every page of a window, in display order (engine pages, then plugin pages).
pub fn build_pages(kind: WindowKind) -> Vec<Page> {
    match kind {
        WindowKind::Editor => {
            let from_plugins = pulsar_settings::plugin::editor_owners();
            let mut pages = owner_pages(NS_EDITOR, |owner| !from_plugins.contains(owner), "editor");
            pages.extend(grouped_by_plugin(plugin_editor_owners(&from_plugins)));
            pages.push(disk_usage_page(
                "editor",
                "What the editor keeps in your app data folder, for every project.",
            ));
            pages
        }
        WindowKind::Project => {
            let mut pages = vec![
                game_page(),
                Page {
                    id: "project:temp-files".into(),
                    title: "Temp Files".into(),
                    description: None,
                    sections: Vec::new(),
                    plugin: false,
                },
                disk_usage_page(
                    "project",
                    "What the engine keeps in this project's .pulsar folder.",
                ),
            ];
            pages.extend(owner_pages(
                NS_PROJECT,
                |owner| pulsar_settings::project::owner_origin(owner).is_none(),
                "project",
            ));
            pages.extend(plugin_pages());
            pages
        }
    }
}

/// The Disk Usage page of a window. It has no settings: the screen draws it
/// (`components/disk_usage.rs`).
fn disk_usage_page(prefix: &str, description: &str) -> Page {
    Page {
        id: format!("{prefix}:disk-usage"),
        title: "Disk Usage".into(),
        description: Some(description.into()),
        sections: Vec::new(),
        plugin: false,
    }
}

/// The project's first page: what the game starts with. Its rows are not
/// database settings: they are keys of the project file
/// ([`super::game::GameSettings`]).
pub fn multiuser_page(participant: bool) -> Page {
    Page {
        id: "project:multiuser".into(),
        title: "Multi user".into(),
        description: Some("How your copy follows a shared session. Yours alone.".into()),
        sections: vec![Section {
            title: "This copy".into(),
            group: None,
            advanced: false,
            tab: None,
            name: "This copy".into(),
            settings: super::multiuser::rows(participant),
        }],
        plugin: false,
    }
}

/// The project's first page: what the game starts with. Its rows are not
fn game_page() -> Page {
    Page {
        id: "project:game".into(),
        title: "Game".into(),
        description: Some("What the game starts with. Saved in Pulsar/project.json.".into()),
        sections: vec![Section {
            title: "Startup".into(),
            group: None,
            advanced: false,
            tab: None,
            name: "Startup".into(),
            settings: super::game::rows(),
        }],
        plugin: false,
    }
}

/// One page per owner of `ns` that `keep` accepts, ordered by title.
fn owner_pages(ns: &str, keep: impl Fn(&str) -> bool, id_prefix: &str) -> Vec<Page> {
    let cfg = global_config();
    let mut pages: Vec<Page> = cfg
        .list_owners(ns)
        .into_iter()
        .map(|segments| segments.join("/"))
        .filter(|owner| keep(owner))
        .filter_map(|owner| {
            let (title, description) = owner_title(ns, &owner);
            let sections = sections_of(&[(ns, owner.as_str())], false);
            (!sections.is_empty()).then(|| Page {
                id: format!("{id_prefix}:{owner}"),
                title,
                description,
                sections,
                plugin: false,
            })
        })
        .collect();
    pages.sort_by_key(|page| page.title.to_lowercase());
    pages
}

/// The root of the plugin that registered `owner`, `None` for the engine's.
fn owner_origin(ns: &str, owner: &str) -> Option<&'static str> {
    if ns == NS_PROJECT {
        return pulsar_settings::project::owner_origin(owner);
    }
    let plugin = owner.split('/').next()?;
    pulsar_plugins::descriptor(plugin).map(|descriptor| descriptor.root.as_str())
}

/// `english` as the plugin at `origin` translates it (the engine's own text
/// is shown as registered).
fn translated(origin: Option<&str>, english: &str) -> String {
    match origin {
        Some(origin) => pulsar_plugins::translated_by(origin, english),
        None => english.to_string(),
    }
}

/// A plugin's setting with the text its window shows in the current language.
/// Keys and dropdown values stay as registered.
fn localize(origin: Option<&str>, info: &mut SettingInfo) {
    if origin.is_none() {
        return;
    }
    let shown = |text: &mut String| *text = translated(origin, text);
    shown(&mut info.description);
    if let Some(label) = info.label.as_mut() {
        shown(label);
    }
    match info.field_type.as_mut() {
        Some(FieldType::Dropdown { options }) => {
            options
                .iter_mut()
                .for_each(|option| shown(&mut option.label));
        }
        Some(FieldType::TextInput {
            placeholder: Some(placeholder),
            ..
        }) => shown(placeholder),
        _ => {}
    }
}

/// The display name and description `owner` registered with.
fn owner_title(ns: &str, owner: &str) -> (String, Option<String>) {
    match global_config().owner_info(ns, owner) {
        Some((title, description)) => {
            let title = if title.is_empty() {
                humanize(owner)
            } else {
                title
            };
            let origin = owner_origin(ns, owner);
            (
                translated(origin, &title),
                (!description.is_empty()).then(|| translated(origin, &description)),
            )
        }
        None => (humanize(owner), None),
    }
}

/// `virtual_geometry` → `Virtual geometry`.
fn humanize(owner: &str) -> String {
    let last = owner
        .rsplit('/')
        .next()
        .unwrap_or(owner)
        .replace(['_', '-', '.'], " ");
    let mut chars = last.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// The name the advanced sections of a page stand under.
const ADVANCED: &str = "Advanced";

fn is_advanced(info: &SettingInfo) -> bool {
    info.tags
        .iter()
        .any(|tag| tag == pulsar_settings::project::TAG_ADVANCED)
}

/// The sections of the owners `(namespace, owner)`: one per schema page
/// (in the order each first appears), settings in declaration order, the
/// advanced ones last (a page that holds both kinds is two sections). The
/// sections of a tab stand together, those that name no tab first. With
/// several owners, a section title that two owners share is told apart by
/// the owner's name.
fn sections_of(owners: &[(&str, &str)], name_owners: bool) -> Vec<Section> {
    let cfg = global_config();
    let mut sections: Vec<(String, Section)> = Vec::new();
    for (ns, owner) in owners {
        let Some(mut settings) = cfg.list_settings(ns, owner) else {
            continue;
        };
        settings.sort_by_key(|info| info.order);
        let (owner_name, _) = owner_title(ns, owner);
        let origin = owner_origin(ns, owner);
        for mut info in settings
            .into_iter()
            .filter(|info| info.field_type.is_some())
        {
            let page = info.page.clone().unwrap_or_else(|| owner_name.clone());
            let page = page.rsplit(" / ").next().unwrap_or(&page).to_string();
            let advanced = is_advanced(&info);
            let tab = pulsar_settings::project::tab_of(&info.tags).map(str::to_string);
            let key = format!("{ns}/{owner}#{page}#{advanced}#{tab:?}");
            let tab = tab.map(|tab| translated(origin, &tab));
            let page = translated(origin, &page);
            localize(origin, &mut info);
            match sections.iter_mut().find(|(k, _)| *k == key) {
                Some((_, section)) => section.settings.push(info),
                None => sections.push((
                    key,
                    Section {
                        title: if name_owners && page != owner_name {
                            format!("{owner_name}: {page}")
                        } else {
                            page.clone()
                        },
                        group: match (name_owners, advanced) {
                            (true, true) => Some(format!("{ADVANCED}: {owner_name}")),
                            (true, false) => Some(owner_name.clone()),
                            (false, true) => Some(ADVANCED.to_string()),
                            (false, false) => None,
                        },
                        name: page,
                        settings: vec![info],
                        advanced,
                        tab,
                    },
                )),
            }
        }
    }
    let mut sections: Vec<Section> = sections.into_iter().map(|(_, section)| section).collect();
    let mut tabs: Vec<Option<String>> = vec![None];
    for section in &sections {
        if !tabs.contains(&section.tab) {
            tabs.push(section.tab.clone());
        }
    }
    sections.sort_by_key(|section| {
        let tab = tabs.iter().position(|tab| *tab == section.tab);
        (tab, section.advanced)
    });
    sections
}

/// A plugin page key to the `(namespace, owner)` groups on it.
type PluginOwners = BTreeMap<String, Vec<(&'static str, String)>>;

/// The registered `editor` owners among `from_plugins`, by the plugin each
/// is filed under (the first segment of its owner path).
fn plugin_editor_owners(from_plugins: &BTreeSet<String>) -> PluginOwners {
    let mut by_plugin = PluginOwners::new();
    for segments in global_config().list_owners(NS_EDITOR) {
        let owner = segments.join("/");
        if from_plugins.contains(&owner) {
            if let Some(page) = segments.first() {
                by_plugin
                    .entry(page.clone())
                    .or_default()
                    .push((NS_EDITOR, owner));
            }
        }
    }
    by_plugin
}

/// One page per enabled plugin with project settings.
fn plugin_pages() -> Vec<Page> {
    grouped_by_plugin(plugin_project_owners())
}

/// The registered project owners of each plugin: those its registrations
/// added and its `plugin` namespace groups.
fn plugin_project_owners() -> PluginOwners {
    let cfg = global_config();
    let mut by_plugin = PluginOwners::new();
    for owner in cfg.list_owners(NS_PROJECT) {
        let owner = owner.join("/");
        if let Some(origin) = pulsar_settings::project::owner_origin(&owner) {
            by_plugin
                .entry(pulsar_settings::plugin::page_key(origin))
                .or_default()
                .push((NS_PROJECT, owner));
        }
    }
    for owner in cfg.list_owners(NS_PLUGIN) {
        if let Some(page) = owner.first().cloned() {
            by_plugin
                .entry(page)
                .or_default()
                .push((NS_PLUGIN, owner.join("/")));
        }
    }
    by_plugin
}

/// The title of the page that the window of `kind` has for plugin `id`, or
/// `None` when the plugin has no setting there.
pub fn plugin_page_title(kind: WindowKind, id: &str) -> Option<String> {
    let mut by_plugin = match kind {
        WindowKind::Editor => plugin_editor_owners(&pulsar_settings::plugin::editor_owners()),
        WindowKind::Project => plugin_project_owners(),
    };
    let owners = by_plugin.remove(id)?;
    grouped_by_plugin(PluginOwners::from([(id.to_owned(), owners)]))
        .pop()
        .map(|page| page.title)
}

/// One page per plugin of `by_plugin` that has a setting to show.
fn grouped_by_plugin(by_plugin: PluginOwners) -> Vec<Page> {
    let cfg = global_config();
    let mut pages: Vec<Page> = by_plugin
        .into_iter()
        .filter_map(|(page_key, mut owners)| {
            owners.sort();
            let named: BTreeSet<&str> = owners.iter().map(|(_, o)| o.as_str()).collect();
            let refs: Vec<(&str, &str)> = owners.iter().map(|(ns, o)| (*ns, o.as_str())).collect();
            let sections = sections_of(&refs, named.len() > 1);
            if sections.is_empty() {
                return None;
            }
            let descriptor = pulsar_plugins::descriptor(&page_key);
            let title = descriptor
                .map(|plugin| plugin.name.clone())
                .unwrap_or_else(|| pulsar_settings::plugin::page_title(cfg, &page_key));
            let description = descriptor
                .map(|plugin| plugin.description.clone())
                .filter(|d| !d.is_empty());
            Some(Page {
                id: format!("plugin:{page_key}"),
                title,
                description,
                sections,
                plugin: true,
            })
        })
        .collect();
    pages.sort_by_key(|page| page.title.to_lowercase());
    pages
}

/// Whether `info` matches the search `query` (already lowercased): its
/// label, key or description.
pub fn setting_matches(info: &SettingInfo, query: &str) -> bool {
    query.is_empty()
        || info.key.to_lowercase().contains(query)
        || info
            .label
            .as_deref()
            .is_some_and(|label| label.to_lowercase().contains(query))
        || info.description.to_lowercase().contains(query)
}

/// `pages` narrowed to the settings matching `query` (lowercased). A page or
/// section whose own title matches keeps everything under it.
pub fn filter_pages(pages: &[Page], query: &str) -> Vec<Page> {
    if query.is_empty() {
        return pages.to_vec();
    }
    pages
        .iter()
        .filter_map(|page| {
            if page.title.to_lowercase().contains(query) {
                return Some(page.clone());
            }
            let sections: Vec<Section> = page
                .sections
                .iter()
                .filter_map(|section| {
                    if section.title.to_lowercase().contains(query) {
                        return Some(section.clone());
                    }
                    let settings: Vec<SettingInfo> = section
                        .settings
                        .iter()
                        .filter(|info| setting_matches(info, query))
                        .cloned()
                        .collect();
                    (!settings.is_empty()).then(|| Section {
                        settings,
                        ..section.clone()
                    })
                })
                .collect();
            (!sections.is_empty()).then(|| Page {
                sections,
                ..page.clone()
            })
        })
        .collect()
}

/// `pages` with only the settings `keep` takes; a section or page left with
/// none is gone.
pub fn keep_settings(pages: &[Page], keep: impl Fn(&SettingInfo) -> bool) -> Vec<Page> {
    pages
        .iter()
        .filter_map(|page| {
            let sections: Vec<Section> = page
                .sections
                .iter()
                .filter_map(|section| {
                    let settings: Vec<SettingInfo> = section
                        .settings
                        .iter()
                        .filter(|info| keep(info))
                        .cloned()
                        .collect();
                    (!settings.is_empty()).then(|| Section {
                        settings,
                        ..section.clone()
                    })
                })
                .collect();
            (!sections.is_empty()).then(|| Page {
                sections,
                ..page.clone()
            })
        })
        .collect()
}

/// The visible tree rows over `pages`: engine pages at the top level, then
/// the Plugins folder holding the plugin pages; a page with two or more
/// sections lists them under it, and a group with two or more of them nests
/// those under a row of its own. `expanded` holds the ids of open rows;
/// `force_open` opens every row (while the pages are narrowed).
pub fn tree_rows(pages: &[Page], expanded: &BTreeSet<String>, force_open: bool) -> Vec<TreeRow> {
    let mut rows = Vec::new();
    let is_open = |id: &str| force_open || expanded.contains(id);

    let section_row = |ix: usize, section_ix: usize, label: &str, depth: usize| TreeRow {
        id: format!("{}#{section_ix}", pages[ix].id),
        label: label.to_string(),
        depth,
        target: Target::Section(ix, section_ix),
        expandable: false,
        expanded: false,
    };

    let push_sections = |rows: &mut Vec<TreeRow>, ix: usize, depth: usize| {
        let page = &pages[ix];
        let mut done = BTreeSet::new();
        for (section_ix, section) in page.sections.iter().enumerate() {
            let Some(group) = section.group.as_deref() else {
                rows.push(section_row(ix, section_ix, &section.title, depth));
                continue;
            };
            if !done.insert(group) {
                continue;
            }
            let members: Vec<(usize, &Section)> = page
                .sections
                .iter()
                .enumerate()
                .filter(|(_, s)| s.group.as_deref() == Some(group))
                .collect();
            if members.len() < 2 {
                rows.push(section_row(ix, section_ix, &section.title, depth));
                continue;
            }
            let id = format!("{}/{group}", page.id);
            let open = is_open(&id);
            rows.push(TreeRow {
                id,
                label: group.to_string(),
                depth,
                target: Target::Group(ix, section_ix),
                expandable: true,
                expanded: open,
            });
            if open {
                for (member_ix, member) in members {
                    rows.push(section_row(ix, member_ix, &member.name, depth + 1));
                }
            }
        }
    };

    let push_page = |rows: &mut Vec<TreeRow>, ix: usize, depth: usize| {
        let page = &pages[ix];
        let expandable = page.sections.len() > 1;
        let open = expandable && is_open(&page.id);
        rows.push(TreeRow {
            id: page.id.clone(),
            label: page.title.clone(),
            depth,
            target: Target::Page(ix),
            expandable,
            expanded: open,
        });
        if open {
            push_sections(rows, ix, depth + 1);
        }
    };
    for ix in (0..pages.len()).filter(|&ix| !pages[ix].plugin) {
        push_page(&mut rows, ix, 0);
    }
    let plugin_pages: Vec<usize> = (0..pages.len()).filter(|&ix| pages[ix].plugin).collect();
    if !plugin_pages.is_empty() {
        let open = is_open(PLUGINS_FOLDER);
        rows.push(TreeRow {
            id: PLUGINS_FOLDER.to_string(),
            label: "Plugins".to_string(),
            depth: 0,
            target: Target::Folder,
            expandable: true,
            expanded: open,
        });
        if open {
            for ix in plugin_pages {
                push_page(&mut rows, ix, 1);
            }
        }
    }
    rows
}

/// One row of a page's content list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ContentRow {
    /// The page's title and description.
    PageHeader,
    /// The page's tabs.
    Tabs,
    /// A section heading (the row a tree section jumps to).
    SectionHeader(usize),
    /// A setting: section index, setting index within the section.
    Setting(usize, usize),
    /// In place of a page's advanced sections while they are closed: how many
    /// settings they hold.
    ShowAdvanced(usize),
}

/// The content rows of `page`, and for each section the row its heading is
/// on (what a section jump scrolls to). `tab`: the one tab to show, `None` for
/// every section; a section of another tab has no row (`usize::MAX`).
/// `advanced`: whether the advanced sections are open; closed, one row stands
/// for them when there are others to show first.
pub fn content_rows(
    page: &Page,
    tab: Option<&str>,
    advanced: bool,
) -> (Vec<ContentRow>, Vec<usize>) {
    let shown = |section: &Section| tab.is_none_or(|tab| section.tab_label() == tab);
    let closed = !advanced && page.sections.iter().any(|s| shown(s) && !s.advanced);
    let mut rows = vec![ContentRow::PageHeader];
    if tab.is_some() {
        rows.push(ContentRow::Tabs);
    }
    let mut headings = Vec::with_capacity(page.sections.len());
    // The advanced settings behind the one row. That row is the last, as the
    // advanced sections of a tab come after its others.
    let mut hidden = 0;
    for (section_ix, section) in page.sections.iter().enumerate() {
        if !shown(section) {
            headings.push(usize::MAX);
            continue;
        }
        headings.push(rows.len());
        if closed && section.advanced {
            hidden += section.settings.len();
            continue;
        }
        rows.push(ContentRow::SectionHeader(section_ix));
        rows.extend((0..section.settings.len()).map(|ix| ContentRow::Setting(section_ix, ix)));
    }
    if hidden > 0 {
        rows.push(ContentRow::ShowAdvanced(hidden));
    }
    (rows, headings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use engine_state::{ConfigValue, FieldType};

    fn info(key: &str, page: &str) -> SettingInfo {
        SettingInfo {
            key: key.into(),
            namespace: "project".into(),
            owner: "o".into(),
            label: Some(key.to_uppercase()),
            page: Some(page.into()),
            description: format!("about {key}"),
            current_value: ConfigValue::Bool(false),
            default_value: ConfigValue::Bool(false),
            tags: vec![],
            read_only: false,
            field_type: Some(FieldType::Checkbox),
            order: 0,
        }
    }

    fn page(id: &str, plugin: bool, sections: &[(&str, &[&str])]) -> Page {
        Page {
            id: id.into(),
            title: id.into(),
            description: None,
            plugin,
            sections: sections
                .iter()
                .map(|(title, keys)| Section {
                    title: (*title).into(),
                    group: None,
                    advanced: false,
                    tab: None,
                    name: (*title).into(),
                    settings: keys.iter().map(|k| info(k, title)).collect(),
                })
                .collect(),
        }
    }

    fn pages() -> Vec<Page> {
        vec![
            page(
                "engine",
                false,
                &[("Budgets", &["pool"]), ("Loading", &["bind"])],
            ),
            page(
                "alpha",
                true,
                &[("Probes", &["spacing"]), ("Rays", &["count"])],
            ),
            page("beta", true, &[("Beta", &["reflection"])]),
        ]
    }

    /// The Nebula window opens Editor Settings on this page by its title.
    #[test]
    fn the_build_cluster_page_is_in_the_editor_settings() {
        engine_state::register_default_settings();
        let pages = build_pages(WindowKind::Editor);
        assert!(pages
            .iter()
            .any(|page| page.title == pulsar_settings::editor::nebula::PAGE));
    }

    #[test]
    fn a_plugin_has_a_page_only_where_it_registered_settings() {
        use engine_state::{NamespaceSchema, SchemaEntry};

        let schema = NamespaceSchema::new("Button test", "").setting(
            "on",
            SchemaEntry::new("On", false).field_type(FieldType::Checkbox),
        );
        global_config()
            .register(NS_PLUGIN, "test.settings-button", schema)
            .unwrap();
        let title = |kind| plugin_page_title(kind, "test.settings-button");
        assert_eq!(title(WindowKind::Project).as_deref(), Some("Button test"));
        assert_eq!(title(WindowKind::Editor), None);
        assert_eq!(plugin_page_title(WindowKind::Project, "test.none"), None);
        assert_eq!(plugin_page_title(WindowKind::Editor, "test.none"), None);
    }

    #[test]
    fn plugins_fold_under_one_folder_three_levels_deep() {
        let all: BTreeSet<String> = ["engine", "alpha", PLUGINS_FOLDER]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let rows = tree_rows(&pages(), &all, false);
        let shape: Vec<(usize, &str)> = rows.iter().map(|r| (r.depth, r.label.as_str())).collect();
        assert_eq!(
            shape,
            [
                (0, "engine"),
                (1, "Budgets"),
                (1, "Loading"),
                (0, "Plugins"),
                (1, "alpha"),
                (2, "Probes"),
                (2, "Rays"),
                (1, "beta"),
            ]
        );
        assert_eq!(rows[5].target, Target::Section(1, 0));
        assert!(
            !rows[7].expandable,
            "a page with one section lists none under it"
        );
    }

    #[test]
    fn a_group_with_several_sections_nests_them_one_level_deeper() {
        let mut meshes = page(
            "meshes",
            true,
            &[("A: One", &["a"]), ("A: Two", &["b"]), ("B: Only", &["c"])],
        );
        for (section, (group, name)) in
            meshes
                .sections
                .iter_mut()
                .zip([("A", "One"), ("A", "Two"), ("B", "Only")])
        {
            section.group = Some(group.into());
            section.name = name.into();
        }
        let pages = [meshes];
        let shape = |expanded: &[&str]| -> Vec<(usize, String)> {
            let expanded = expanded.iter().map(|s| s.to_string()).collect();
            tree_rows(&pages, &expanded, false)
                .into_iter()
                .map(|r| (r.depth, r.label))
                .collect()
        };
        let row = |depth: usize, label: &str| (depth, label.to_string());
        assert_eq!(
            shape(&[PLUGINS_FOLDER, "meshes"]),
            [
                row(0, "Plugins"),
                row(1, "meshes"),
                row(2, "A"),
                row(2, "B: Only")
            ]
        );
        assert_eq!(
            shape(&[PLUGINS_FOLDER, "meshes", "meshes/A"]),
            [
                row(0, "Plugins"),
                row(1, "meshes"),
                row(2, "A"),
                row(3, "One"),
                row(3, "Two"),
                row(2, "B: Only"),
            ]
        );
    }

    #[test]
    fn a_closed_folder_hides_its_plugins() {
        let rows = tree_rows(&pages(), &BTreeSet::new(), false);
        let labels: Vec<&str> = rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(labels, ["engine", "Plugins"]);
    }

    #[test]
    fn search_keeps_matching_settings_and_titled_matches() {
        let filtered = filter_pages(&pages(), "spac");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id, "alpha");
        assert_eq!(filtered[0].sections.len(), 1);
        let by_section = filter_pages(&pages(), "rays");
        assert_eq!(by_section[0].sections[0].settings.len(), 1);
        let by_page = filter_pages(&pages(), "beta");
        assert_eq!(by_page[0].setting_count(), 1);
    }

    #[test]
    fn keeping_some_settings_drops_what_is_left_empty() {
        let kept = keep_settings(&pages(), |info| info.key == "count");
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].id, "alpha");
        assert_eq!(kept[0].sections.len(), 1);
        assert_eq!(kept[0].sections[0].title, "Rays");
        assert!(keep_settings(&pages(), |_| false).is_empty());
    }

    #[test]
    fn the_texture_streaming_settings_have_pages_and_are_found_by_search() {
        // The engine registers every owner at startup; a test registers the two it reads.
        let cfg = global_config();
        pulsar_settings::project::streaming::register(cfg);
        pulsar_settings::editor::memory_explorer::register(cfg);

        let project = build_pages(WindowKind::Project);
        let streaming = project
            .iter()
            .find(|page| page.title == "Streaming")
            .expect("Streaming is an engine page");
        let titles: Vec<&str> = streaming
            .sections
            .iter()
            .map(|s| s.title.as_str())
            .collect();
        for wanted in [
            "Textures",
            "Asset Loading",
            "Caches",
            "Texture Demand",
            "Texture Eviction",
            "Texture Slots",
            "Texture Advanced",
        ] {
            assert!(
                titles.contains(&wanted),
                "{wanted} is a section: {titles:?}"
            );
        }
        let editor = build_pages(WindowKind::Editor);
        let explorer = editor
            .iter()
            .find(|page| page.title == "Memory Explorer")
            .expect("an editor page");
        assert_eq!(explorer.sections[0].title, "Textures View");
        assert_eq!(explorer.setting_count(), 6);

        // Every one is found by its label, by its key and by a word of its description, in a
        // window of its own kind; and a dependent shows as text until its switch is on (the tag).
        for (pages, page) in [(&project, streaming), (&editor, explorer)] {
            for section in &page.sections {
                for setting in &section.settings {
                    let found = |query: &str| {
                        filter_pages(pages, &query.to_lowercase()).iter().any(|p| {
                            p.sections
                                .iter()
                                .any(|s| s.settings.iter().any(|i| i.key == setting.key))
                        })
                    };
                    let label = setting.label.clone().expect("a label");
                    assert!(found(&label), "{} by label {label}", setting.key);
                    assert!(found(&setting.key), "{}", setting.key);
                    let word = setting
                        .description
                        .split_whitespace()
                        .nth(3)
                        .unwrap_or("")
                        .trim_matches(|c: char| !c.is_alphanumeric());
                    assert!(
                        found(word),
                        "{} by a word of its description: {word}",
                        setting.key
                    );
                }
            }
        }
        let demand = streaming
            .sections
            .iter()
            .flat_map(|section| &section.settings)
            .find(|info| info.key == "texture_evict_unseen_seconds")
            .expect("registered");
        let off = |key: &str| (key == "texture_evict_unseen").then(|| "false".to_string());
        assert!(!pulsar_settings::project::enabled_by_siblings(
            &demand.tags,
            off
        ));
    }

    /// The upscaler's tuning is advanced: it stands last on its page, under a tree row of its own, and one row
    /// stands for it until it is opened.
    #[test]
    fn advanced_settings_wait_at_the_end_of_their_page() {
        pulsar_settings::project::rendering::register(global_config());
        let pages = build_pages(WindowKind::Project);
        let page = pages
            .iter()
            .find(|page| page.id == "project:rendering")
            .expect("registered");
        let first = page
            .sections
            .iter()
            .position(|s| s.advanced)
            .expect("an advanced section");
        assert!(first > 0 && page.sections[first..].iter().all(|s| s.advanced));
        assert!(page.sections[first..]
            .iter()
            .all(|s| s.group.as_deref() == Some(ADVANCED)));
        assert!(page.sections[..first]
            .iter()
            .flat_map(|s| &s.settings)
            .any(|s| s.key == "tsr_quality"));

        let (closed, headings) = content_rows(page, None, false);
        let hidden: usize = page.sections[first..]
            .iter()
            .map(|s| s.settings.len())
            .sum();
        assert_eq!(closed.last(), Some(&ContentRow::ShowAdvanced(hidden)));
        assert_eq!(headings.len(), page.sections.len());
        assert_eq!(
            headings[first],
            closed.len() - 1,
            "a jump to a closed section lands on that row"
        );
        let (open, headings) = content_rows(page, None, true);
        assert_eq!(open[headings[first]], ContentRow::SectionHeader(first));
        assert_eq!(
            open.len(),
            closed.len() - 1 + hidden + (page.sections.len() - first)
        );

        // A page that is all advanced has nothing to show first: it is open.
        let only = Page {
            sections: page.sections[first..].to_vec(),
            ..page.clone()
        };
        assert!(!content_rows(&only, None, false)
            .0
            .contains(&ContentRow::ShowAdvanced(hidden)));
    }

    #[test]
    fn a_tab_shows_only_its_own_sections() {
        let mut page = pages().remove(0);
        assert!(page.tabs().is_empty(), "one tab is no choice");
        page.sections[1].tab = Some("System".into());
        assert_eq!(page.tabs(), [FIRST_TAB, "System"]);
        let (rows, headings) = content_rows(&page, Some("System"), false);
        assert_eq!(
            rows,
            [
                ContentRow::PageHeader,
                ContentRow::Tabs,
                ContentRow::SectionHeader(1),
                ContentRow::Setting(1, 0),
            ]
        );
        assert_eq!(headings, [usize::MAX, 2]);
    }

    #[test]
    fn settings_without_a_tab_come_first() {
        use engine_state::{NamespaceSchema, SchemaEntry};
        let setting = |page: &str| {
            SchemaEntry::new("", false)
                .page(page)
                .field_type(FieldType::Checkbox)
        };
        let schema = NamespaceSchema::new("Tabs", "")
            .setting("path", setting("Server").tag("tab:System"))
            .setting("style", setting("Format"));
        global_config()
            .register("editor", "test_tabs", schema)
            .expect("a new owner");
        let sections = sections_of(&[("editor", "test_tabs")], false);
        let order: Vec<_> = sections.iter().map(|s| (s.tab_label(), &*s.name)).collect();
        assert_eq!(order, [(FIRST_TAB, "Format"), ("System", "Server")]);
    }

    #[test]
    fn every_section_heading_has_a_row_to_jump_to() {
        let (rows, headings) = content_rows(&pages()[0], None, false);
        assert_eq!(headings, [1, 3]);
        assert_eq!(rows[headings[1]], ContentRow::SectionHeader(1));
        assert_eq!(rows.last(), Some(&ContentRow::Setting(1, 0)));
    }
}
