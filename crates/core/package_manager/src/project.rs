//! The `[packages]` table of `Pulsar.toml`, and the project's files.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use engine_fs::virtual_fs;
use semver::Version;
use toml_edit::{DocumentMut, InlineTable, Item, Value};

use crate::id::{check_folder, check_local_path, check_package_id, is_commit, GitHubRepo};
use crate::lock::{Lock, LOCK_FILE};
use crate::manifest::version;
use crate::resolve::Source;
use crate::{refused, Error, Result};

const DESCRIPTOR: &str = pulsar_plugins::PROJECT_FILE;
const TABLE: &str = "packages";

/// What `Pulsar.toml` asks for.
#[derive(Clone, Debug)]
pub(crate) enum Asked {
    Version(Version),
    /// A commit, or the start of one.
    Rev(String),
}

#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub source: Source,
    pub asked: Asked,
}

pub(crate) type Entries = BTreeMap<String, Entry>;

/// Where a `path` package was copied from ([`crate::edit_in_project`]), kept
/// beside its `path` so that [`crate::plan_return`] can go back.
#[derive(Clone, Debug)]
pub(crate) struct Published {
    /// What `Pulsar.toml` asked for, with the version or commit then in use.
    pub entry: Entry,
    /// The commit that was copied.
    pub commit: String,
    /// `false` for a package only another one had brought in.
    pub listed: bool,
}

pub(crate) fn disk_error(path: &Path, error: impl std::fmt::Display) -> Error {
    Error::Disk(format!("{}: {error:#}", path.display()))
}

pub(crate) fn read_optional(path: &Path) -> Result<Option<String>> {
    match virtual_fs::exists(path) {
        Ok(false) => Ok(None),
        _ => virtual_fs::read_to_string(path)
            .map(Some)
            .map_err(|e| disk_error(path, e)),
    }
}

/// Replace `path` with `text`, or remove it.
pub(crate) fn write_or_remove(path: &Path, text: Option<&str>) -> Result<()> {
    let result = match text {
        Some(text) => virtual_fs::write_file_atomically(path, text.as_bytes()),
        None if virtual_fs::is_file(path) => virtual_fs::delete_path(path),
        None => Ok(()),
    };
    result.map_err(|e| disk_error(path, e))
}

/// The two files a project's packages are written in, as they are now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Files {
    pub descriptor: String,
    pub lock: Option<String>,
}

pub(crate) fn descriptor_path(project: &Path) -> PathBuf {
    project.join(DESCRIPTOR)
}

pub(crate) fn lock_path(project: &Path) -> PathBuf {
    project.join(LOCK_FILE)
}

impl Files {
    pub fn read(project: &Path) -> Result<Self> {
        let path = descriptor_path(project);
        let Some(descriptor) = read_optional(&path)? else {
            return refused(format!(
                "{} is not a project: it has no {DESCRIPTOR}",
                project.display()
            ));
        };
        Ok(Self {
            descriptor,
            lock: read_optional(&lock_path(project))?,
        })
    }

    pub fn entries(&self) -> Result<Entries> {
        entries(&self.descriptor)
    }

    /// The lock, empty without one. A lock that cannot be read (a merge left
    /// conflict markers in it) is as good as none: it can be worked out again.
    pub fn lock_or_empty(&self) -> Lock {
        self.lock
            .as_deref()
            .and_then(|text| Lock::parse(text).ok())
            .unwrap_or_else(|| Lock::new(Vec::new()))
    }
}

pub(crate) fn entries(descriptor: &str) -> Result<Entries> {
    let document: toml::Table = toml::from_str(descriptor)
        .or_else(|error| refused(format!("{DESCRIPTOR} cannot be read: {error}")))?;
    let Some(table) = document.get(TABLE) else {
        return Ok(Entries::new());
    };
    let Some(table) = table.as_table() else {
        return refused(format!("`{TABLE}` in {DESCRIPTOR} must be a table"));
    };
    table
        .iter()
        .filter(|(_, value)| value.get("path").is_none())
        .map(|(id, value)| -> Result<(String, Entry)> { Ok((id.clone(), entry(id, value)?)) })
        .collect()
}

/// The `path` packages `Pulsar.toml` lists: id and folder.
pub(crate) fn local_entries(descriptor: &str) -> Result<BTreeMap<String, String>> {
    let document: toml::Table = toml::from_str(descriptor)
        .or_else(|error| refused(format!("{DESCRIPTOR} cannot be read: {error}")))?;
    let Some(table) = document.get(TABLE).and_then(toml::Value::as_table) else {
        return Ok(BTreeMap::new());
    };
    table
        .iter()
        .filter_map(|(id, value)| Some((id, value.as_table()?, value.get("path")?)))
        .map(|(id, table, path)| -> Result<(String, String)> {
            check_package_id(id)?;
            let known = table.len() == 1 || published_in(id, table)?.is_some();
            let Some(path) = path.as_str().filter(|_| known) else {
                return refused(format!(
                    "`{id}` in {DESCRIPTOR}: write `{{ path = \"packages/{id}\" }}`"
                ));
            };
            check_local_path(path)?;
            Ok((id.clone(), path.to_owned()))
        })
        .collect()
}

/// Where the `path` package `id` of `descriptor` was copied from; `None` for
/// one made in the project.
pub(crate) fn published(descriptor: &str, id: &str) -> Result<Option<Published>> {
    let document: toml::Table = toml::from_str(descriptor)
        .or_else(|error| refused(format!("{DESCRIPTOR} cannot be read: {error}")))?;
    let table = document
        .get(TABLE)
        .and_then(toml::Value::as_table)
        .and_then(|packages| packages.get(id))
        .and_then(toml::Value::as_table)
        .filter(|table| table.contains_key("path"));
    match table {
        Some(table) => published_in(id, table),
        None => Ok(None),
    }
}

/// The keys of a `path` entry besides `path`: none, or those of a package's
/// entry with the `commit` that was copied and, when it was not listed,
/// `listed = false`.
fn published_in(id: &str, table: &toml::Table) -> Result<Option<Published>> {
    let mut asked = table.clone();
    asked.remove("path");
    let commit = asked.remove("commit");
    let listed = asked.remove("listed");
    if asked.is_empty() && commit.is_none() && listed.is_none() {
        return Ok(None);
    }
    let Some(commit) = commit
        .as_ref()
        .and_then(toml::Value::as_str)
        .filter(|commit| is_commit(commit))
    else {
        return refused(format!(
            "`{id}` in {DESCRIPTOR}: `commit` is the 40 characters of the commit that was copied"
        ));
    };
    let listed = match listed {
        None => true,
        Some(toml::Value::Boolean(listed)) => listed,
        Some(_) => {
            return refused(format!("`{id}` in {DESCRIPTOR}: `listed` is true or false"));
        }
    };
    Ok(Some(Published {
        entry: entry(id, &toml::Value::Table(asked))?,
        commit: commit.to_owned(),
        listed,
    }))
}

fn edit(descriptor: &str, change: impl FnOnce(&mut toml_edit::Table)) -> Result<String> {
    let mut document: DocumentMut = descriptor
        .parse::<DocumentMut>()
        .or_else(|error| refused(format!("{DESCRIPTOR} cannot be read: {error}")))?;
    let item = document.entry(TABLE).or_insert_with(toml_edit::table);
    let Some(table) = item.as_table_mut() else {
        return refused(format!("write `[{TABLE}]` in {DESCRIPTOR} as a table"));
    };
    change(table);
    Ok(document.to_string())
}

/// `descriptor` with `id` listed as the `path` package in `path`, and where it
/// was copied from when it was.
pub(crate) fn set_local(
    descriptor: &str,
    id: &str,
    path: &str,
    published: Option<&Published>,
) -> Result<String> {
    edit(descriptor, |table| {
        let mut value = InlineTable::new();
        value.insert("path", Value::from(path));
        if let Some(published) = published {
            insert_entry(&mut value, &published.entry);
            value.insert("commit", Value::from(published.commit.as_str()));
            if !published.listed {
                value.insert("listed", Value::from(false));
            }
        }
        table.insert(id, Item::Value(Value::InlineTable(value)));
    })
}

/// `descriptor` without the entry of `id`.
pub(crate) fn remove_entry(descriptor: &str, id: &str) -> Result<String> {
    edit(descriptor, |table| {
        table.remove(id);
    })
}

/// A package under `[packages]`: one from GitHub, with a `version` or a
/// `rev`, or a folder of the project.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[cfg_attr(
    feature = "schema",
    schemars(extend("oneOf" = [
        { "required": ["path"] },
        { "required": ["github", "version"], "not": { "anyOf": [{ "required": ["path"] }, { "required": ["rev"] }] } },
        { "required": ["github", "rev"], "not": { "anyOf": [{ "required": ["path"] }, { "required": ["version"] }] } },
    ]))
)]
pub struct PackageTable {
    /// `owner/repository`, or its https://github.com address.
    #[cfg_attr(
        feature = "schema",
        schemars(regex(
            pattern = r"^(https://github\.com/)?[A-Za-z0-9][A-Za-z0-9-]{0,38}/[A-Za-z0-9._-]{1,100}/?$"
        ))
    )]
    github: Option<String>,
    /// The oldest version that will do, like `1.4.0`.
    #[cfg_attr(
        feature = "schema",
        schemars(regex(pattern = r"^[0-9]+\.[0-9]+\.[0-9]+([-+].*)?$"))
    )]
    version: Option<String>,
    /// The commit to take instead of a version: its id, or the start of it.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = r"^[0-9a-fA-F]{7,40}$")))]
    rev: Option<String>,
    /// The package's folder in the repository, if it is not at the root.
    folder: Option<String>,
    /// A package the project is writing: its folder in the project.
    path: Option<String>,
    /// Of a `path` package copied from GitHub: the commit that was copied.
    #[cfg_attr(feature = "schema", schemars(regex(pattern = r"^[0-9a-f]{40}$")))]
    commit: Option<String>,
    /// Of a `path` package: `false` if only another package had brought it in.
    listed: Option<bool>,
}

fn entry(id: &str, value: &toml::Value) -> Result<Entry> {
    check_package_id(id)?;
    let bad = |why: &str| refused(format!("`{id}` in {DESCRIPTOR}: {why}"));
    if !value.is_table() {
        return bad("write `{ github = \"owner/repository\", version = \"1.0.0\" }`");
    }
    let table: PackageTable = match value.clone().try_into() {
        Ok(table) => table,
        Err(error) => return bad(error.to_string().trim_end()),
    };
    if table.path.is_some() || table.commit.is_some() || table.listed.is_some() {
        return bad("`path`, `commit` and `listed` are of a `path` package");
    }
    let Some(github) = table.github else {
        return bad("it names no `github` repository");
    };
    let folder = table.folder;
    if let Some(folder) = &folder {
        check_folder(folder)?;
    }
    let asked = match (table.version, table.rev) {
        (Some(text), None) => Asked::Version(version(&text, &format!("`{id}`"))?),
        (None, Some(rev)) => {
            let rev = rev.to_ascii_lowercase();
            if !(7..=40).contains(&rev.len()) || !rev.bytes().all(|b| b.is_ascii_hexdigit()) {
                return bad("`rev` is a commit id of 7 to 40 characters");
            }
            Asked::Rev(rev)
        }
        _ => return bad("give a `version` or a `rev`"),
    };
    Ok(Entry {
        source: Source {
            repo: GitHubRepo::parse(&github)?,
            folder,
        },
        asked,
    })
}

/// `descriptor`, the text of a `Pulsar.toml`, with each of `plugins` turned on
/// or off under `[plugins]`. Everything else stays as the person wrote it: what
/// stands above and beside a changed value, and how the lines end.
pub fn switch_plugins(descriptor: &str, plugins: &[String], enabled: bool) -> Result<String> {
    if plugins.is_empty() {
        return Ok(descriptor.to_owned());
    }
    let mut document: DocumentMut = descriptor
        .parse::<DocumentMut>()
        .or_else(|error| refused(format!("{DESCRIPTOR} cannot be read: {error}")))?;
    let item = document.entry("plugins").or_insert_with(toml_edit::table);
    let Some(table) = item.as_table_like_mut() else {
        return refused(format!("write `[plugins]` in {DESCRIPTOR} as a table"));
    };
    for plugin in plugins {
        // In place: inserting would drop the comments above the entry.
        if let Some(old) = table.get_mut(plugin).and_then(Item::as_value_mut) {
            let mut value = Value::from(enabled);
            *value.decor_mut() = old.decor().clone();
            *old = value;
        } else {
            table.insert(plugin, toml_edit::value(enabled));
        }
    }
    let text = document.to_string();
    // toml_edit ends every line with a line feed alone, except in a string of
    // several lines.
    let is_crlf = descriptor
        .split_once('\n')
        .is_some_and(|(first, _)| first.ends_with('\r'));
    Ok(if is_crlf {
        text.replace("\r\n", "\n").replace('\n', "\r\n")
    } else {
        text
    })
}

/// `descriptor` with its `[packages]` saying `entries`. Everything else, and
/// every entry that did not change, stays as the person wrote it.
pub(crate) fn rewrite(descriptor: &str, entries: &Entries) -> Result<String> {
    let before = self::entries(descriptor)?;
    let mut document: DocumentMut = descriptor
        .parse::<DocumentMut>()
        .or_else(|error| refused(format!("{DESCRIPTOR} cannot be read: {error}")))?;
    let unchanged = |id: &str, entry: &Entry| {
        before.get(id).is_some_and(|old| {
            old.source.same(&entry.source)
                && match (&old.asked, &entry.asked) {
                    (Asked::Version(a), Asked::Version(b)) => a == b,
                    (Asked::Rev(a), Asked::Rev(b)) => a == b,
                    _ => false,
                }
        })
    };
    if before.len() == entries.len() && entries.iter().all(|(id, e)| unchanged(id, e)) {
        return Ok(descriptor.to_owned());
    }
    let item = document.entry(TABLE).or_insert_with(toml_edit::table);
    let Some(table) = item.as_table_mut() else {
        return refused(format!("write `[{TABLE}]` in {DESCRIPTOR} as a table"));
    };
    for id in before.keys().filter(|id| !entries.contains_key(*id)) {
        table.remove(id);
    }
    for (id, entry) in entries.iter().filter(|(id, e)| !unchanged(id, e)) {
        let mut value = InlineTable::new();
        insert_entry(&mut value, entry);
        table.insert(id, Item::Value(Value::InlineTable(value)));
    }
    Ok(document.to_string())
}

/// The keys an entry is written with.
fn insert_entry(value: &mut InlineTable, entry: &Entry) {
    value.insert("github", Value::from(entry.source.repo.to_string()));
    if let Some(folder) = &entry.source.folder {
        value.insert("folder", Value::from(folder.as_str()));
    }
    match &entry.asked {
        Asked::Version(version) => value.insert("version", Value::from(version.to_string())),
        Asked::Rev(rev) => value.insert("rev", Value::from(rev.as_str())),
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_switch_changes_one_value_and_nothing_else() {
        let text = "# mine\n[project]\nname = \"A\"\nabout = \"\"\"one\ntwo\"\"\"\n\n[plugins]\n\n# off until the bug is fixed\n\
                    'a.b' = false # today\n\n# last\n\"c.d\" = true\n";
        let on = |text: &str| switch_plugins(text, &["a.b".to_owned()], true).unwrap();
        assert_eq!(on(text), text.replace("= false", "= true"));
        let windows = text.replace('\n', "\r\n");
        assert_eq!(on(&windows), windows.replace("= false", "= true"));
        let added = switch_plugins(&windows, &["e.f".to_owned()], false).unwrap();
        assert_eq!(added, format!("{windows}\"e.f\" = false\r\n"));
    }

    #[test]
    fn what_the_person_wrote_stays() {
        let text = "# mine\n[project]\nname = \"A\"\n\n[packages]\n# keep\n\"acme.rocks\" = { github = \"acme/rocks\", version = \"1.0.0\" }\n";
        let mut list = entries(text).unwrap();
        assert_eq!(rewrite(text, &list).unwrap(), text);
        list.insert(
            "acme.pack".into(),
            Entry {
                source: Source {
                    repo: GitHubRepo::parse("acme/pack").unwrap(),
                    folder: None,
                },
                asked: Asked::Rev("0123456".into()),
            },
        );
        let written = rewrite(text, &list).unwrap();
        assert!(written.starts_with("# mine\n") && written.contains("# keep\n"));
        assert_eq!(entries(&written).unwrap().len(), 2);
    }

    #[test]
    fn turning_a_plugin_on_or_off_keeps_the_rest() {
        let text = "# mine\n[plugins]\n\"pulsar.ui\" = false # why\n\"pulsar.water\" = false\n";
        let written = switch_plugins(text, &["pulsar.ui".into()], true).unwrap();
        assert_eq!(written, text.replacen("false", "true", 1));
        let back = switch_plugins(&written, &["pulsar.ui".into()], false).unwrap();
        assert_eq!(back, text);
        let list = pulsar_plugins::ProjectPlugins::parse(&written).unwrap();
        assert_eq!(list.listed.get("pulsar.ui"), Some(&true));
        assert_eq!(list.listed.get("pulsar.water"), Some(&false));
    }

    #[test]
    fn a_path_package_is_listed_apart_and_stays_as_written() {
        let text = "[packages]\n\"me.kit\" = { path = \"packages/me.kit\" }\n";
        assert!(entries(text).unwrap().is_empty());
        assert_eq!(local_entries(text).unwrap()["me.kit"], "packages/me.kit");
        assert_eq!(rewrite(text, &Entries::new()).unwrap(), text);
        assert!(local_entries(&remove_entry(text, "me.kit").unwrap())
            .unwrap()
            .is_empty());
    }

    #[test]
    fn removing_an_entry_keeps_the_rest() {
        let kit = "\"me.kit\" = { path = \"packages/me.kit\" }\n";
        let rest = "\"me.sky\" = { path = \"packages/me.sky\" }\n[plugins]\n\"pulsar.ui\" = true\n";
        let text = format!("# mine\n[packages]\n{kit}{rest}");
        let without = format!("# mine\n[packages]\n{rest}");
        assert_eq!(remove_entry(&text, "me.kit").unwrap(), without);
        assert_eq!(remove_entry(&without, "me.kit").unwrap(), without);
    }

    #[test]
    fn a_copied_package_remembers_where_it_came_from() {
        let commit = "0123456789012345678901234567890123456789";
        let published = Published {
            entry: Entry {
                source: Source {
                    repo: GitHubRepo::parse("acme/pack").unwrap(),
                    folder: Some("packages/kit".into()),
                },
                asked: Asked::Version(Version::new(1, 2, 0)),
            },
            commit: commit.into(),
            listed: false,
        };
        let text = set_local("", "acme.kit", "packages/acme.kit", Some(&published)).unwrap();
        assert!(entries(&text).unwrap().is_empty());
        assert_eq!(
            local_entries(&text).unwrap()["acme.kit"],
            "packages/acme.kit"
        );
        let back = super::published(&text, "acme.kit").unwrap().unwrap();
        assert!(back.entry.source.same(&published.entry.source));
        assert!(matches!(back.entry.asked, Asked::Version(v) if v == Version::new(1, 2, 0)));
        assert_eq!((back.commit.as_str(), back.listed), (commit, false));

        let made = set_local("", "me.kit", "packages/me.kit", None).unwrap();
        assert!(super::published(&made, "me.kit").unwrap().is_none());
        for extra in [
            "github = \"a/b\"",
            "commit = \"0123\"",
            "other = 1",
            "version = \"1.0.0\"",
        ] {
            let text = format!("[packages]\nx = {{ path = \"packages/x\", {extra} }}\n");
            assert!(local_entries(&text).is_err(), "{extra}");
        }
    }

    #[test]
    fn an_unsafe_path_or_folder_is_refused() {
        for path in [
            "../x",
            "/x",
            "C:/x",
            ".",
            ".pulsar/x",
            "src/x",
            "Extensions/x",
            "plugins/x",
        ] {
            let text = format!("[packages]\nx = {{ path = \"{path}\" }}\n");
            assert!(local_entries(&text).is_err(), "{path}");
        }
        for entry in [
            "{ github = \"a/b\", version = \"1.0.0\", folder = \"../x\" }",
            "{ github = \"a/b\", version = \"1.0.0\", folder = \"C:/x\" }",
            "{ github = \"https://example.com/a/b\", version = \"1.0.0\" }",
        ] {
            assert!(
                entries(&format!("[packages]\nx = {entry}\n")).is_err(),
                "{entry}"
            );
        }
    }

    #[test]
    fn removing_a_package_takes_its_entry_and_no_other() {
        let descriptor = "# Mine.\n[project]\nname = \"game\"\n\n[packages]\n\
            \"acme.one\" = { github = \"acme/one\", version = \"1.0.0\" }\n\
            \"acme.two\" = { github = \"acme/two\", version = \"2.0.0\" }\n";
        let after = remove_entry(descriptor, "acme.one").unwrap();
        assert!(!after.contains("acme/one"), "{after}");
        assert!(after.contains("acme/two"), "{after}");
        assert!(after.starts_with("# Mine.\n[project]"), "{after}");
    }
}
