//! How a plugin's page is split into tabs, and what each one says. GPUI-free.

use std::collections::BTreeSet;

use crate::model::{title_of, Entry};

/// A tab of a plugin's page.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Tab {
    #[default]
    Details,
    Features,
    Changelog,
}

impl Tab {
    pub fn label(self) -> &'static str {
        match self {
            Self::Details => "Details",
            Self::Features => "Features",
            Self::Changelog => "Changelog",
        }
    }
}

/// Something the plugin adds, in words for the person using it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Feature {
    pub title: &'static str,
    pub text: String,
}

/// The tabs `entry` has.
pub fn tabs(entry: &Entry) -> Vec<Tab> {
    let mut tabs = vec![Tab::Details, Tab::Features];
    if !entry.changelog.is_empty() {
        tabs.push(Tab::Changelog);
    }
    tabs
}

/// Where the page of `entry` opens, and whether the developer section is open:
/// where `query` (the list's search) matched, else the README, else what the
/// plugin adds.
pub fn opens_at(entry: &Entry, query: &str) -> (Tab, bool) {
    let first = if entry.readme.is_empty() {
        Tab::Features
    } else {
        Tab::Details
    };
    let query = query.trim().to_lowercase();
    let hit = |text: &str| text.to_lowercase().contains(&query);
    if query.is_empty() || hit(&entry.id) || hit(&entry.name) || hit(&entry.description) {
        return (first, false);
    }
    if features(entry)
        .iter()
        .any(|feature| hit(feature.title) || hit(&feature.text))
    {
        return (Tab::Features, false);
    }
    let developers = entry.groups.iter().any(|group| {
        hit(&group.title)
            || group.items.iter().any(|item| {
                hit(&item.id) || hit(&item.label) || item.details.iter().any(|d| hit(d))
            })
    }) || entry.provides.iter().any(|contract| hit(contract))
        || entry.requirements.iter().any(|r| hit(&r.contract));
    if developers {
        (Tab::Features, true)
    } else {
        (first, false)
    }
}

/// What `entry` adds: the files it opens, then languages, components, asset
/// types, editors, settings and AI tools.
pub fn features(entry: &Entry) -> Vec<Feature> {
    // The labels of a category's own items, and of those another item (an
    // editor provider) brings.
    let of = |category: &str| -> BTreeSet<String> {
        let prefix = format!("{}: ", title_of(category));
        let mut found = BTreeSet::new();
        for group in &entry.groups {
            for item in &group.items {
                if group.category == category {
                    found.insert(item.label.clone());
                }
                found.extend(
                    item.details
                        .iter()
                        .filter_map(|detail| detail.strip_prefix(&prefix))
                        .map(str::to_owned),
                );
            }
        }
        found
    };
    // A file type is listed as `Name (.extension)`. A language's is not an
    // asset type.
    let mut extensions = BTreeSet::new();
    let mut asset_types = BTreeSet::new();
    for (category, is_asset) in [("language.file_type", false), ("editor.file_type", true)] {
        for file_type in of(category) {
            let (name, extension) = match file_type.rsplit_once(" (") {
                Some((name, extension)) if extension.starts_with('.') => {
                    (name, Some(extension.trim_end_matches(')')))
                }
                _ => (file_type.as_str(), None),
            };
            extensions.extend(extension.map(str::to_owned));
            if is_asset {
                asset_types.insert(name.to_owned());
            }
        }
    }
    let list = |names: BTreeSet<String>| names.into_iter().collect::<Vec<_>>().join(", ");
    let mut components = of("component.class");
    components.extend(of("component.definition"));
    let mut project_settings = of("settings.group");
    project_settings.extend(of("settings.project"));
    project_settings.extend(of("plugin.settings"));
    let editor_settings = of("plugin.editor_settings");
    let settings: Vec<String> = [
        ("In Project Settings", project_settings),
        ("In Editor Settings", editor_settings),
    ]
    .into_iter()
    .filter(|(_, names)| !names.is_empty())
    .map(|(place, names)| format!("{place}: {}", list(names)))
    .collect();
    let tools = match of("editor.ai_tool").len() {
        0 => String::new(),
        1 => "1 tool that an AI agent can use".to_owned(),
        count => format!("{count} tools that an AI agent can use"),
    };
    let extensions: Vec<String> = extensions.into_iter().collect();
    let files = match extensions.as_slice() {
        [] => String::new(),
        [one] => format!("Opens {one} files"),
        [rest @ .., last] => format!("Opens {} and {last} files", rest.join(", ")),
    };
    [
        ("Files", files),
        ("Languages", list(of("language"))),
        ("Components", list(components)),
        ("Asset types", list(asset_types)),
        ("Editors", list(of("editor.editor"))),
        ("Settings", settings.join(". ")),
        ("AI tools", tools),
    ]
    .into_iter()
    .filter(|(_, text)| !text.is_empty())
    .map(|(title, text)| Feature { title, text })
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Extensions, Group, Item};

    fn entry() -> Entry {
        let mut entry = Extensions::from_snapshot(&plugin_manager::CatalogSnapshot::from_parts(
            &[],
            Vec::new(),
            None,
        ))
        .entries
        .remove(0);
        let group = |category: &str, id: &str, label: &str, details: &[&str]| Group {
            category: category.into(),
            title: title_of(category),
            items: vec![Item {
                id: id.into(),
                label: label.into(),
                details: details.iter().map(|d| (*d).to_owned()).collect(),
            }],
        };
        entry.id = "p.notation".into();
        entry.name = "Notation".into();
        entry.description = String::new();
        entry.groups = vec![
            group(
                "language",
                "json",
                "JSON",
                &[
                    "Language file type: JSON (.json)",
                    "Language file type: JSON (.jsonc)",
                ],
            ),
            group("editor.ai_tool", "outline_symbols", "outline_symbols", &[]),
        ];
        entry.requirements = Vec::new();
        entry.provides = vec!["p.json.rows".into()];
        entry
    }

    #[test]
    fn features_are_said_in_words() {
        let found = features(&entry());
        let text: Vec<(&str, &str)> = found.iter().map(|f| (f.title, f.text.as_str())).collect();
        assert_eq!(
            text,
            [
                ("Files", "Opens .json and .jsonc files"),
                ("Languages", "JSON"),
                ("AI tools", "1 tool that an AI agent can use"),
            ]
        );
    }

    #[test]
    fn a_search_opens_the_page_where_it_matched() {
        let mut entry = entry();
        assert_eq!(opens_at(&entry, ""), (Tab::Features, false));
        entry.readme = std::sync::Arc::new(vec!["Text".into()]);
        assert_eq!(opens_at(&entry, ""), (Tab::Details, false));
        assert_eq!(opens_at(&entry, ".json"), (Tab::Features, false));
        assert_eq!(opens_at(&entry, "outline_symbols"), (Tab::Features, true));
        assert_eq!(opens_at(&entry, "p.json.rows"), (Tab::Features, true));
        assert_eq!(opens_at(&entry, "notation"), (Tab::Details, false));
    }
}
