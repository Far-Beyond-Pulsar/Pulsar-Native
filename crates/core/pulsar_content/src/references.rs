//! Which files of a project name which: what the editor's References view and
//! its delete warning show.
//!
//! **The files are read, not a cache.** A level, class or asset names another
//! by its id or its path, in whatever field its format has, so a reference is
//! found by the rule the cook follows: a JSON string (or a quoted string of
//! other text) that is another file's id or path, and what an
//! [`AssetIdReader`] lists for a binary file. No format needs an extractor to
//! be seen, and nothing is out of date. The edges the file index has recorded
//! (`asset_deps`) are added, for formats that name assets in ways this cannot
//! read.
//!
//! A name a script puts together while the game runs is not found. It reads
//! the whole project: call it off the UI thread.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::Result;
use engine_fs::virtual_fs;
use rayon::prelude::*;

use crate::AssetIdReader;

/// A text file larger than this is not searched.
const LARGEST_TEXT: u64 = 256 * 1024 * 1024;

/// Ids shorter than this are names, as the cook takes them.
const SHORTEST_ID: usize = 32;

/// The files that name a set of files, and those the set names, both without
/// the set's own, sorted. A split level's objects count as the level.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct References {
    pub used_by: Vec<PathBuf>,
    pub uses: Vec<PathBuf>,
}

/// What one file is called, and what it names.
#[derive(Default)]
struct Names {
    ids: HashSet<String>,
    mentions: HashSet<String>,
}

/// The references to and from `targets`, files or folders of `project`.
/// Files `generated` says are made from another asset do not count as users.
pub fn references(
    project: &Path,
    targets: &[PathBuf],
    generated: &(dyn Fn(&str) -> bool + Sync),
) -> Result<References> {
    let readers: Vec<&AssetIdReader> = pulsar_plugins::registered::<AssetIdReader>().collect();
    let files: Vec<String> = virtual_fs::manifest(project)?
        .into_iter()
        .filter(|entry| !entry.is_dir && searched(&entry.path))
        .map(|entry| entry.path.replace('\\', "/"))
        .collect();
    let levels = level_of_objects(&files);
    let owner = |file: &str| -> String {
        levels
            .iter()
            .find(|(folder, _)| file.starts_with(folder.as_str()))
            .map_or_else(|| file.to_owned(), |(_, level)| level.clone())
    };
    let target_rels: Vec<String> = targets
        .iter()
        .filter_map(|target| relative(project, target))
        .collect();
    let is_target = |file: &str| {
        let owner = owner(file);
        target_rels.iter().any(|target| {
            [file, owner.as_str()].iter().any(|f| {
                f.strip_prefix(target.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
            })
        })
    };

    let project_text = project.to_string_lossy().replace('\\', "/");
    let mut names: BTreeMap<&str, Names> = files
        .par_iter()
        .map(|file| (file.as_str(), read(&project.join(file), &readers)))
        .collect();

    // The ids the editor recorded, and the edges its extractors did.
    let index = engine_fs::open_project_file_index(project).ok().flatten();
    let mut indexed: Vec<(String, String, String)> = Vec::new();
    if let Some(index) = &index {
        for (kind, id, path) in index.all_asset_ids()? {
            let Some(rel) = relative(project, &path) else {
                continue;
            };
            let spelled = normalize_id(&id);
            if let Some(file) = names.get_mut(rel.as_str()) {
                if spelled.len() >= SHORTEST_ID {
                    file.ids.insert(spelled);
                }
            }
            indexed.push((kind, id, rel));
        }
    }

    // Every way a file can be named, and by which files.
    let mut keys: HashMap<String, Vec<&str>> = HashMap::new();
    for (file, own) in &names {
        for key in path_keys(file).chain(own.ids.iter().cloned()) {
            keys.entry(key).or_default().push(file);
        }
    }
    // A folder that is one asset (a class) is named by its own path or id.
    let folders: Vec<&str> = target_rels
        .iter()
        .map(String::as_str)
        .filter(|target| !names.contains_key(target))
        .filter(|target| target.contains(['/', '.']))
        .collect();
    let folder_keys: HashSet<String> = folders
        .iter()
        .flat_map(|folder| {
            let ids = indexed
                .iter()
                .filter(move |(_, _, rel)| rel.as_str() == *folder)
                .map(|(_, id, _)| normalize_id(id))
                .filter(|id| id.len() >= SHORTEST_ID);
            // `assets/audio` must not be found by every string `audio`.
            path_keys(folder)
                .filter(|key| key.contains(['/', '.']))
                .chain(ids)
        })
        .collect();

    let mut used_by = BTreeSet::new();
    let mut uses = BTreeSet::new();
    for (file, own) in &names {
        let inside = is_target(file);
        for mention in &own.mentions {
            let mention = mention
                .strip_prefix(&project_text)
                .map_or(mention.as_str(), |rest| rest.trim_start_matches('/'));
            let id = normalize_id(mention);
            // A file's own id is not a reference to its copies.
            if own.ids.contains(&id) {
                continue;
            }
            let named = keys.get(mention).or_else(|| keys.get(&id));
            if inside {
                for found in named.into_iter().flatten() {
                    if !is_target(found) {
                        uses.insert(owner(found));
                    }
                }
            } else if !generated(file)
                && (folder_keys.contains(mention)
                    || folder_keys.contains(&id)
                    || named.is_some_and(|named| named.iter().any(|f| is_target(f))))
            {
                used_by.insert(owner(file));
            }
        }
    }

    if let Some(index) = &index {
        for (kind, id, rel) in &indexed {
            if !is_target(rel) {
                continue;
            }
            for dependent in index.asset_used_by(kind, id)? {
                if let Some(user) = relative(project, &dependent.path) {
                    if !is_target(&user) {
                        used_by.insert(owner(&user));
                    }
                }
            }
            for dep in index.asset_deps_of(kind, id)? {
                let target = normalize_id(&dep.target_id);
                for found in keys.get(&target).into_iter().flatten() {
                    if !is_target(found) {
                        uses.insert(owner(found));
                    }
                }
            }
        }
    }
    let absolute = |set: BTreeSet<String>| -> Vec<PathBuf> {
        set.iter().map(|rel| project.join(rel)).collect()
    };
    Ok(References {
        used_by: absolute(used_by),
        uses: absolute(uses),
    })
}

/// Whether the project file at `rel` can name an asset: the project's own
/// files and saved settings, not the editor's state or its packages' files.
fn searched(rel: &str) -> bool {
    let rel = rel.replace('\\', "/");
    if rel
        .strip_prefix(crate::settings::ENGINE_SETTINGS_DIR)
        .is_some_and(|rest| rest.starts_with('/'))
    {
        return true;
    }
    rel.split('/').next() != Some(virtual_fs::PLUGINS_FOLDER)
        && !rel
            .split('/')
            .any(|part| part == ".pulsar" || engine_fs::is_unindexed_dir(part))
}

/// `(objects folder with its slash, level file)` of each split level.
fn level_of_objects(files: &[String]) -> Vec<(String, String)> {
    files
        .iter()
        .filter_map(|file| {
            let path = Path::new(file);
            let extension = path.extension()?.to_str()?;
            if !extension.starts_with("level") {
                return None;
            }
            let folder = level_files::objects_folder(path);
            let folder = format!("{}/", folder.to_string_lossy().replace('\\', "/"));
            files
                .iter()
                .any(|f| f.starts_with(&folder))
                .then(|| (folder, file.clone()))
        })
        .collect()
}

fn relative(project: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(project).ok()?;
    let rel = rel.to_string_lossy().replace('\\', "/");
    (!rel.is_empty()).then_some(rel)
}

/// The paths a file is named by: project-relative, and below `assets/`.
fn path_keys(rel: &str) -> impl Iterator<Item = String> + '_ {
    std::iter::once(rel)
        .chain(rel.strip_prefix("assets/"))
        .map(str::to_owned)
}

fn normalize_id(id: &str) -> String {
    id.trim()
        .trim_matches(|c| c == '{' || c == '}')
        .to_ascii_lowercase()
}

fn normalize_mention(text: &str) -> Option<String> {
    let text = text.trim().replace('\\', "/");
    let text = text.strip_prefix("./").unwrap_or(&text);
    // Longer than any path: a blob or prose, which names nothing.
    (!text.is_empty() && text.len() <= 1024).then(|| text.to_owned())
}

fn read(path: &Path, readers: &[&AssetIdReader]) -> Names {
    let mut names = Names::default();
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let readers: Vec<_> = readers
        .iter()
        .filter(|reader| reader.extension.eq_ignore_ascii_case(extension))
        .collect();
    let Ok(start) = virtual_fs::read_file_prefix(path, 1024) else {
        return names;
    };
    let binary = start.contains(&0);
    if binary && readers.is_empty() {
        return names;
    }
    let small = virtual_fs::metadata(path).is_ok_and(|m| m.size <= LARGEST_TEXT);
    if !small && readers.is_empty() {
        return names;
    }
    let Ok(bytes) = virtual_fs::read_file(path) else {
        return names;
    };
    for reader in readers {
        if let Ok(file) = (reader.read)(&bytes) {
            let id = normalize_id(&file.id);
            if id.len() >= SHORTEST_ID {
                names.ids.insert(id);
            }
            let listed = file.references.iter().flatten().chain(&file.editor_only);
            names
                .mentions
                .extend(listed.filter_map(|text| normalize_mention(text)));
        }
    }
    if binary || !small {
        return names;
    }
    let Ok(text) = std::str::from_utf8(&bytes) else {
        return names;
    };
    if text.trim_start().starts_with(['{', '[']) {
        if let Ok(value) = serde_json::from_str::<serde_json::Value>(text) {
            if let Some(id) = value.get("id").and_then(serde_json::Value::as_str) {
                let id = normalize_id(id);
                if id.len() >= SHORTEST_ID {
                    names.ids.insert(id);
                }
            }
            strings(&value, &mut names.mentions);
            return names;
        }
    }
    names
        .mentions
        .extend(quoted(text).filter_map(normalize_mention));
    names
}

/// Every string of `value`, the keys of its objects among them.
fn strings(value: &serde_json::Value, into: &mut HashSet<String>) {
    match value {
        serde_json::Value::String(text) => into.extend(normalize_mention(text)),
        serde_json::Value::Array(items) => items.iter().for_each(|v| strings(v, into)),
        serde_json::Value::Object(map) => map.iter().for_each(|(key, v)| {
            into.extend(normalize_mention(key));
            strings(v, into);
        }),
        _ => {}
    }
}

/// What stands between a pair of quotes on one line of `text`.
fn quoted(text: &str) -> impl Iterator<Item = &str> {
    text.lines().flat_map(|line| {
        let mut rest = line;
        std::iter::from_fn(move || {
            let open = rest.find(['"', '\''])?;
            let quote = rest[open..].chars().next()?;
            let after = &rest[open + 1..];
            match after.find(quote) {
                Some(close) => {
                    rest = &after[close + 1..];
                    Some(&after[..close])
                }
                // An apostrophe of prose; what follows may still be quoted.
                None => {
                    rest = after;
                    Some("")
                }
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROCK_ID: &str = "11111111-1111-4111-8111-111111111111";

    fn write(root: &Path, rel: &str, text: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn found(root: &Path, targets: &[&str]) -> (Vec<String>, Vec<String>) {
        let targets: Vec<_> = targets.iter().map(|t| root.join(t)).collect();
        let found = references(root, &targets, &|file| file.ends_with(".cooked")).unwrap();
        let rel = |paths: Vec<PathBuf>| {
            paths
                .iter()
                .map(|p| relative(root, p).unwrap())
                .collect::<Vec<_>>()
        };
        (rel(found.used_by), rel(found.uses))
    }

    fn project() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write(
            root,
            "assets/things/rock.thing",
            &format!(r#"{{"id":"{ROCK_ID}","paint":"paints/stone.paint"}}"#),
        );
        write(root, "assets/paints/stone.paint", "{}");
        write(
            root,
            "maps/by_id.level",
            &format!(r#"{{"objects":[{{"thing":"{ROCK_ID}"}}]}}"#),
        );
        write(
            root,
            "maps/by_path.level",
            r#"{"thing":"assets\\things\\rock.thing"}"#,
        );
        write(root, "maps/other.level", r#"{"thing":"things/tree.thing"}"#);
        write(
            root,
            "scripts/spawn.ts",
            "// don't\nspawn('things/rock.thing');",
        );
        write(
            root,
            "assets/things/rock.cooked",
            r#"{"from":"things/rock.thing"}"#,
        );
        dir
    }

    #[test]
    fn users_are_found_by_id_and_by_path_and_what_a_file_uses() {
        let dir = project();
        let (used_by, uses) = found(dir.path(), &["assets/things/rock.thing"]);
        assert_eq!(
            used_by,
            ["maps/by_id.level", "maps/by_path.level", "scripts/spawn.ts"]
        );
        assert_eq!(uses, ["assets/paints/stone.paint"]);
    }

    #[test]
    fn what_is_deleted_together_is_not_its_own_user() {
        let dir = project();
        let (used_by, uses) = found(dir.path(), &["assets", "maps/by_id.level"]);
        assert_eq!(used_by, ["maps/by_path.level", "scripts/spawn.ts"]);
        assert!(uses.is_empty(), "{uses:?}");
    }

    #[test]
    fn a_folder_is_not_named_by_a_bare_word() {
        let dir = project();
        let root = dir.path();
        std::fs::create_dir_all(root.join("assets/thing")).unwrap();
        let (used_by, _) = found(root, &["assets/thing"]);
        assert!(used_by.is_empty(), "{used_by:?}");
    }

    #[test]
    fn the_objects_of_a_split_level_count_as_the_level() {
        let dir = project();
        let root = dir.path();
        write(root, "maps/town.level", r#"{"version":"split"}"#);
        write(
            root,
            "maps/town.objects/a.json",
            r#"{"thing":"paints/stone.paint"}"#,
        );
        let (used_by, _) = found(root, &["assets/paints/stone.paint"]);
        assert_eq!(used_by, ["assets/things/rock.thing", "maps/town.level"]);
        let (_, uses) = found(root, &["maps/town.level"]);
        assert_eq!(uses, ["assets/paints/stone.paint"]);
    }

    /// A project of `assets` small assets and one level per 50 of them, each
    /// level with 500 objects naming assets by id or by path.
    fn large_project(assets: usize) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let id = |i: usize| format!("{i:08x}-1111-4111-8111-111111111111");
        for i in 0..assets {
            let text = format!(
                r#"{{"id":"{}","paint":"paints/{}.paint","weight":1.5,"tags":["a","b"]}}"#,
                id(i),
                i % 100
            );
            write(root, &format!("assets/things/{}/{i}.thing", i / 500), &text);
        }
        for i in 0..100 {
            write(root, &format!("assets/paints/{i}.paint"), "{}");
        }
        for level in 0..assets / 50 {
            let objects: Vec<String> = (0..500)
                .map(|n| {
                    let i = (level * 37 + n * 13) % assets;
                    let thing = match n % 2 {
                        0 => id(i),
                        _ => format!("things/{}/{i}.thing", i / 500),
                    };
                    format!(r#"{{"id":"object-{n}","position":[{n}.0,0.0,0.0],"thing":"{thing}"}}"#)
                })
                .collect();
            let text = format!(r#"{{"objects":[{}]}}"#, objects.join(","));
            write(root, &format!("maps/{level}.level"), &text);
        }
        dir
    }

    /// What Show References and the check before a delete take: both are one
    /// call of [`references`]. The files are in the system's cache after the
    /// first run, so the first is printed on its own.
    ///
    /// cargo test --release -p pulsar_content what_a_search_costs -- --ignored --nocapture
    #[test]
    #[ignore = "benchmark"]
    fn what_a_search_costs() {
        for assets in [1_000, 10_000, 50_000] {
            let project = large_project(assets);
            let root = project.path();
            // A search may not keep what was written only just now.
            std::thread::sleep(std::time::Duration::from_millis(100));
            for (what, target) in [
                ("one asset", "assets/things/0/0.thing"),
                ("a folder", "assets/things/0"),
            ] {
                let targets = [root.join(target)];
                let mut times: Vec<f64> = (0..6)
                    .map(|_| {
                        let start = std::time::Instant::now();
                        let found = references(root, &targets, &|_| false).unwrap();
                        assert!(!found.used_by.is_empty());
                        start.elapsed().as_secs_f64() * 1e3
                    })
                    .collect();
                let first = times.remove(0);
                times.sort_by(f64::total_cmp);
                println!(
                    "REFERENCES {what}, {assets} assets and {} levels: {:.1} ms (first {first:.1} ms)",
                    assets / 50,
                    times[2]
                );
            }

            // And with 1% of the assets rewritten since the last search.
            let changed = assets / 100;
            let mut times: Vec<f64> = (0..5)
                .map(|_| {
                    for i in (0..changed).map(|i| i * 100) {
                        let file = root.join(format!("assets/things/{}/{i}.thing", i / 500));
                        let text = std::fs::read_to_string(&file).unwrap();
                        std::fs::write(&file, text + "\n").unwrap();
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    let start = std::time::Instant::now();
                    let targets = [root.join("assets/things/0/0.thing")];
                    references(root, &targets, &|_| false).unwrap();
                    start.elapsed().as_secs_f64() * 1e3
                })
                .collect();
            times.sort_by(f64::total_cmp);
            println!(
                "REFERENCES after {changed} of {assets} assets changed: {:.1} ms",
                times[2]
            );
        }
    }
}
