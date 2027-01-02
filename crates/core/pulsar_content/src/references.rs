//! Which files of a project name which: what the editor's References view and
//! its delete warning show.
//!
//! **The files are the truth.** A level, class or asset names another by its
//! id or its path, in whatever field its format has, so a reference is found
//! by the rule the cook follows: a JSON string (or a quoted string of other
//! text) that is another file's id or path, and what an [`AssetIdReader`]
//! lists for a binary file. No format needs an extractor to be seen. The edges
//! the file index has recorded (`asset_deps`) are added, for formats that name
//! assets in ways this cannot read.
//!
//! **What each file names is kept in memory** for the last project searched,
//! as hashes of the strings ([`Cache`]). Every search lists the project and
//! looks at each file's size and time, and reads again what changed, so it
//! does not depend on anything having reported the change: a delete is never
//! checked against an old answer. Nothing is written to disk.
//!
//! A name a script puts together while the game runs is not found. A search
//! reads the file system: call it off the UI thread.

use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{Hash as _, Hasher as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::Result;
use engine_fs::virtual_fs;
use rayon::prelude::*;

use crate::{AssetIdReader, AssetReferenceReader};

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
    /// Files that could not be read, so they may use the set too.
    pub unchecked: Vec<PathBuf>,
}

/// What one file is called, and what it names, as read from it.
#[derive(Default)]
struct Read {
    ids: HashSet<String>,
    mentions: HashSet<String>,
    /// The `(class, class_name)` of each placed class in it: the name stands
    /// for a class whose id is empty or not in the project.
    placed: HashSet<(String, String)>,
    unread: bool,
}

/// [`Read`] as it is kept: [`hash`]es, sorted. Two strings with one hash can
/// only add a user that is none, never lose one.
#[derive(Default)]
struct Names {
    ids: Box<[u64]>,
    mentions: Box<[u64]>,
    /// `(hash of the class id, class name)`.
    placed: Box<[(u64, String)]>,
    unread: bool,
}

impl Read {
    /// `project` is its folder with `/`, for the paths written in full.
    fn keep(self, project: &str) -> Names {
        let mut mentions = Vec::with_capacity(self.mentions.len());
        for mention in &self.mentions {
            let mention = mention
                .strip_prefix(project)
                .map_or(mention.as_str(), |rest| rest.trim_start_matches('/'));
            let id = normalize_id(mention);
            // A file's own id is not a reference to its copies.
            if self.ids.contains(&id) {
                continue;
            }
            mentions.push(hash(mention));
            if id != mention {
                mentions.push(hash(&id));
            }
            // `car.gltf#0`, a part of a file.
            if let Some((file, _)) = mention.rsplit_once('#') {
                mentions.push(hash(file));
            }
        }
        Names {
            ids: sorted(self.ids.iter().map(|id| hash(id)).collect()),
            mentions: sorted(mentions),
            placed: self
                .placed
                .into_iter()
                .map(|(class, name)| (hash(&normalize_id(&class)), name))
                .collect(),
            unread: self.unread,
        }
    }
}

fn sorted(mut hashes: Vec<u64>) -> Box<[u64]> {
    hashes.sort_unstable();
    hashes.dedup();
    hashes.into()
}

fn hash(text: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    text.hash(&mut hasher);
    hasher.finish()
}

/// Whether the two share a value that `counts`. It walks the smaller one.
fn shares(sorted: &[u64], set: &HashSet<u64>, counts: impl Fn(u64) -> bool) -> bool {
    if set.len() < sorted.len() {
        set.iter()
            .any(|h| sorted.binary_search(h).is_ok() && counts(*h))
    } else {
        sorted.iter().any(|h| set.contains(h) && counts(*h))
    }
}

/// A file's size and time of change, in nanoseconds: another of either, and
/// it is read again.
type Stamp = (u64, u128);

/// What the files of one project named when last read.
#[derive(Default)]
struct Cache {
    project: PathBuf,
    /// The readers it was read with: a plugin loaded since may see more.
    readers: Vec<(&'static str, usize)>,
    files: HashMap<String, (Stamp, Arc<Names>)>,
}

fn cache() -> &'static Mutex<Arc<Cache>> {
    static CACHE: OnceLock<Mutex<Arc<Cache>>> = OnceLock::new();
    CACHE.get_or_init(Mutex::default)
}

/// Whether a file changed at `modified` could change again without its time
/// showing it: some file systems keep whole seconds, or two, and the others
/// move their clock in steps of some milliseconds.
fn may_change_unseen(modified: u128, now: u128) -> bool {
    const SECOND: u128 = 1_000_000_000;
    let step = if modified.is_multiple_of(SECOND) {
        3 * SECOND
    } else {
        SECOND / 20
    };
    modified + step >= now
}

/// What every file of `project` names, reading only what changed since the
/// last call. In the order of the paths.
fn project_names(project: &Path) -> Result<BTreeMap<String, Arc<Names>>> {
    let readers: Vec<&AssetIdReader> = pulsar_plugins::registered::<AssetIdReader>().collect();
    let listers: Vec<&AssetReferenceReader> =
        pulsar_plugins::registered::<AssetReferenceReader>().collect();
    let mut loaded: Vec<(&'static str, usize)> = readers
        .iter()
        .map(|reader| (reader.extension, reader.read as *const () as usize))
        .chain(
            listers
                .iter()
                .map(|lister| (lister.extension, lister.read as *const () as usize)),
        )
        .collect();
    loaded.sort_unstable();
    let files: Vec<String> = virtual_fs::manifest(project)?
        .into_iter()
        .filter(|entry| !entry.is_dir && searched(&entry.path))
        .map(|entry| entry.path.replace('\\', "/"))
        .collect();
    let known = cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    let known = (known.project == project && known.readers == loaded).then_some(known);
    let project_text = project.to_string_lossy().replace('\\', "/");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos());
    let found: Vec<(String, Option<Stamp>, Arc<Names>)> = files
        .into_par_iter()
        .map(|file| {
            let path = project.join(&file);
            // Taken before the file is read, so a write during the read shows.
            let metadata = virtual_fs::metadata(&path).ok();
            let stamp = metadata
                .as_ref()
                .and_then(|m| Some((m.size, m.modified_ns?)));
            let kept = known
                .as_ref()
                .and_then(|known| known.files.get(&file))
                .filter(|(of, _)| Some(*of) == stamp);
            if let Some((_, names)) = kept {
                return (file, stamp, names.clone());
            }
            let size = metadata.map_or(u64::MAX, |m| m.size);
            let names = read(&path, size, &readers, &listers).keep(&project_text);
            (file, stamp, Arc::new(names))
        })
        .collect();
    let next = Cache {
        project: project.to_path_buf(),
        readers: loaded,
        files: found
            .iter()
            .filter(|(_, _, names)| !names.unread)
            .filter_map(|(file, stamp, names)| {
                let stamp = (*stamp)?;
                (!may_change_unseen(stamp.1, now)).then(|| (file.clone(), (stamp, names.clone())))
            })
            .collect(),
    };
    *cache()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Arc::new(next);
    Ok(found
        .into_iter()
        .map(|(file, _, names)| (file, names))
        .collect())
}

/// Read `project` ahead of the first search, which then only reads what
/// changed. It reads the whole project: call it off the UI thread.
pub fn read_references_ahead(project: &Path) -> Result<()> {
    project_names(project).map(drop)
}

/// The references to and from `targets`, files or folders of `project`.
/// Files `generated` says are made from another asset do not count as users.
pub fn references(
    project: &Path,
    targets: &[PathBuf],
    generated: &(dyn Fn(&str) -> bool + Sync),
) -> Result<References> {
    let names = project_names(project)?;
    let levels = level_of_objects(names.keys());
    let owner = |file: &str| owner(&levels, file);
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

    // The ids the editor recorded, and the edges its extractors did.
    let index = engine_fs::open_project_file_index(project).ok().flatten();
    let mut indexed: Vec<(String, String, String)> = Vec::new();
    let mut recorded: HashMap<String, Vec<u64>> = HashMap::new();
    if let Some(index) = &index {
        for (kind, id, path) in index.all_asset_ids()? {
            let Some(rel) = relative(project, &path) else {
                continue;
            };
            let spelled = normalize_id(&id);
            if spelled.len() >= SHORTEST_ID && names.contains_key(&rel) {
                recorded
                    .entry(rel.clone())
                    .or_default()
                    .push(hash(&spelled));
            }
            indexed.push((kind, id, rel));
        }
    }
    let is_own_id = |file: &str, own: &Names, h: u64| {
        own.ids.binary_search(&h).is_ok() || recorded.get(file).is_some_and(|ids| ids.contains(&h))
    };
    let called = |file: &str, own: &Names| -> Vec<u64> {
        path_keys(file)
            .map(|key| hash(&key))
            .chain(own.ids.iter().copied())
            .chain(recorded.get(file).into_iter().flatten().copied())
            .collect()
    };

    // Every way the targets can be named, and what they name.
    let mut targeted: HashSet<u64> = HashSet::new();
    let mut named_by_targets: HashSet<u64> = HashSet::new();
    // The classes among the targets, by the name levels also call them.
    let mut classes: HashSet<&str> = HashSet::new();
    for (file, own) in names.iter().filter(|(file, _)| is_target(file)) {
        targeted.extend(called(file, own));
        named_by_targets.extend(
            own.mentions
                .iter()
                .filter(|h| !is_own_id(file, own, **h))
                .copied(),
        );
        classes.extend(class_name_of(file));
    }
    // A folder that is one asset (a class) is named by its own path or id.
    for folder in target_rels
        .iter()
        .filter(|target| !names.contains_key(*target))
        .filter(|target| target.contains(['/', '.']))
    {
        // `assets/audio` must not be found by every string `audio`.
        targeted.extend(
            path_keys(folder)
                .filter(|key| key.contains(['/', '.']))
                .map(|key| hash(&key)),
        );
        targeted.extend(
            indexed
                .iter()
                .filter(|(_, _, rel)| rel == folder)
                .map(|(_, id, _)| normalize_id(id))
                .filter(|id| id.len() >= SHORTEST_ID)
                .map(|id| hash(&id)),
        );
    }

    // Every id of the project, gathered if a placed class asks for it.
    let ids = OnceLock::new();
    let is_known_id = |h: u64| {
        ids.get_or_init(|| {
            names
                .values()
                .flat_map(|own| own.ids.iter())
                .chain(recorded.values().flatten())
                .copied()
                .collect::<HashSet<u64>>()
        })
        .contains(&h)
    };

    if let Some(index) = &index {
        for (kind, id, rel) in &indexed {
            if is_target(rel) {
                for dep in index.asset_deps_of(kind, id)? {
                    named_by_targets.insert(hash(&normalize_id(&dep.target_id)));
                }
            }
        }
    }

    let mut used_by = BTreeSet::new();
    let mut uses = BTreeSet::new();
    let mut unchecked = BTreeSet::new();
    for (file, own) in &names {
        if is_target(file) {
            continue;
        }
        if own.unread {
            unchecked.insert(file.clone());
        }
        if called(file, own)
            .iter()
            .any(|h| named_by_targets.contains(h))
        {
            uses.insert(owner(file));
        }
        if generated(file) {
            continue;
        }
        let places_a_target = own
            .placed
            .iter()
            .any(|(class, name)| classes.contains(name.as_str()) && !is_known_id(*class));
        if places_a_target || shares(&own.mentions, &targeted, |h| !is_own_id(file, own, h)) {
            used_by.insert(owner(file));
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
        }
    }
    let absolute = |set: BTreeSet<String>| -> Vec<PathBuf> {
        set.iter().map(|rel| project.join(rel)).collect()
    };
    Ok(References {
        used_by: absolute(used_by),
        uses: absolute(uses),
        unchecked: absolute(unchecked),
    })
}

/// What loading some files of a project reads.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Needed {
    /// The files, by their paths in the project, sorted.
    pub files: Vec<String>,
    /// The ids the file index has recorded for them, as `(kind, id, path)`.
    /// A copy of the files elsewhere records them again.
    pub ids: Vec<(String, String, String)>,
}

/// The files of `project` that `seeds` need, themselves included: what they
/// name, what that names, and so on. With a file goes what lies beside it
/// under its name (`<file>.*`), and with a `class.json` its class's folder. A
/// named folder is needed whole, and a split level with its objects.
///
/// It finds what [`references`] finds: a name a script puts together while the
/// game runs is not one.
pub fn needed(project: &Path, seeds: &[PathBuf]) -> Result<Needed> {
    let names = project_names(project)?;
    let levels = level_of_objects(names.keys());
    let index = engine_fs::open_project_file_index(project).ok().flatten();
    let mut indexed: HashMap<String, Vec<(String, String)>> = HashMap::new();
    if let Some(index) = &index {
        for (kind, id, path) in index.all_asset_ids()? {
            if let Some(rel) = relative(project, &path) {
                indexed.entry(rel).or_default().push((kind, id));
            }
        }
    }

    // Every way a file or folder can be named.
    let mut called: HashMap<u64, Vec<&str>> = HashMap::new();
    let mut folders: HashMap<&str, Vec<&str>> = HashMap::new();
    // The folders of classes, by the name levels also call them.
    let mut classes: HashMap<&str, &str> = HashMap::new();
    for (file, own) in &names {
        let recorded = indexed.get(file).into_iter().flatten();
        let ids = recorded.map(|(_, id)| normalize_id(id));
        let ids = ids.filter(|id| id.len() >= SHORTEST_ID).map(|id| hash(&id));
        for h in path_keys(file)
            .map(|key| hash(&key))
            .chain(own.ids.iter().copied())
            .chain(ids)
        {
            called.entry(h).or_default().push(file);
        }
        for (end, _) in file.match_indices('/') {
            folders.entry(&file[..end]).or_default().push(file);
        }
        if let Some(name) = class_name_of(file) {
            classes.insert(name, &file[..file.len() - "/class.json".len()]);
        }
    }
    // `assets/audio` must not be taken for every string `audio`.
    for (folder, files) in &folders {
        for key in path_keys(folder).filter(|key| key.contains(['/', '.'])) {
            called.entry(hash(&key)).or_default().extend(files);
        }
    }

    let mut found: BTreeSet<&str> = BTreeSet::new();
    let mut pending: Vec<&str> = Vec::new();
    let seeds: Vec<String> = seeds
        .iter()
        .filter_map(|seed| relative(project, seed))
        .collect();
    for file in names.keys() {
        if seeds.contains(file) || seeds.contains(&owner(&levels, file)) {
            pending.push(file);
        }
    }
    while let Some(file) = pending.pop() {
        if !found.insert(file) {
            continue;
        }
        let Some(own) = names.get(file) else {
            continue;
        };
        for mention in &own.mentions {
            if let Some(files) = called.get(mention) {
                pending.extend(files);
            }
        }
        // A placed class whose id is not here is known by its name.
        for (class, name) in &own.placed {
            let folder = classes
                .get(name.as_str())
                .filter(|_| !called.contains_key(class));
            pending.extend(folder.and_then(|f| folders.get(f)).into_iter().flatten());
        }
        if let Some(folder) = file.strip_suffix("/class.json") {
            pending.extend(folders.get(folder).into_iter().flatten());
        }
        let beside = format!("{file}.");
        pending.extend(
            names
                .range(beside.clone()..)
                .map(|(other, _)| other.as_str())
                .take_while(|other| other.starts_with(&beside)),
        );
        if let (Some(index), Some(ids)) = (&index, indexed.get(file)) {
            for (kind, id) in ids {
                for dep in index.asset_deps_of(kind, id)? {
                    let target = hash(&normalize_id(&dep.target_id));
                    pending.extend(called.get(&target).into_iter().flatten());
                }
            }
        }
    }

    let ids = found
        .iter()
        .flat_map(|file| {
            let recorded = indexed.get(*file).into_iter().flatten();
            recorded.map(|(kind, id)| (kind.clone(), id.clone(), (*file).to_owned()))
        })
        .collect();
    Ok(Needed {
        files: found.into_iter().map(str::to_owned).collect(),
        ids,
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

/// The files of a project, and which of them name a file or folder by its path.
pub(crate) struct PathUsers {
    names: BTreeMap<String, Arc<Names>>,
    levels: HashMap<String, String>,
}

impl PathUsers {
    pub(crate) fn of(project: &Path) -> Result<Self> {
        let names = project_names(project)?;
        let levels = level_of_objects(names.keys());
        Ok(Self { names, levels })
    }

    pub(crate) fn files(&self) -> impl Iterator<Item = &str> {
        self.names.keys().map(String::as_str)
    }

    pub(crate) fn is_file(&self, rel: &str) -> bool {
        self.names.contains_key(rel)
    }

    /// The files that name one of `paths`, project-relative, as [`references`] finds
    /// them, and those that could not be read.
    pub(crate) fn naming<'a>(
        &self,
        paths: impl Iterator<Item = &'a str>,
    ) -> (Vec<String>, Vec<String>) {
        let named: HashSet<u64> = paths
            .flat_map(path_keys)
            .filter(|key| key.contains(['/', '.']))
            .map(|key| hash(&key))
            .collect();
        let naming = |names: &Names| shares(&names.mentions, &named, |_| true);
        let having = |found: &dyn Fn(&Names) -> bool| -> Vec<String> {
            let files = self.names.iter().filter(|(_, names)| found(names));
            files.map(|(file, _)| file.clone()).collect()
        };
        (having(&naming), having(&|names| names.unread))
    }

    /// The files with a placed class that is known by one of the names `classes` only,
    /// and not by an id.
    pub(crate) fn placing_by_name(&self, classes: &HashSet<&str>) -> Vec<String> {
        let nameless = hash("");
        let places = |names: &&Arc<Names>| {
            let mut placed = names.placed.iter();
            placed.any(|(id, name)| *id == nameless && classes.contains(name.as_str()))
        };
        let files = self.names.iter().filter(|(_, names)| places(names));
        files.map(|(file, _)| file.clone()).collect()
    }

    /// The level that `file` is an object of, or `file`.
    pub(crate) fn owner(&self, file: &str) -> String {
        owner(&self.levels, file)
    }
}

/// The level, of those [`level_of_objects`] found, that `file` is an object of, or `file`.
fn owner(levels: &HashMap<String, String>, file: &str) -> String {
    file.match_indices(".objects/")
        .find_map(|(at, found)| levels.get(&file[..at + found.len()]))
        .cloned()
        .unwrap_or_else(|| file.to_owned())
}

/// Objects folder, with its slash, to level file, of each split level.
fn level_of_objects<'a>(
    files: impl Iterator<Item = &'a String> + Clone,
) -> HashMap<String, String> {
    let folders: HashSet<&str> = files
        .clone()
        .flat_map(|file| {
            file.match_indices(".objects/")
                .map(move |(at, found)| &file[..at + found.len()])
        })
        .collect();
    files
        .filter_map(|file| {
            let path = Path::new(file);
            let extension = path.extension()?.to_str()?;
            if !extension.starts_with("level") {
                return None;
            }
            let folder = level_files::objects_folder(path);
            let folder = format!("{}/", folder.to_string_lossy().replace('\\', "/"));
            folders
                .contains(folder.as_str())
                .then(|| (folder, file.clone()))
        })
        .collect()
}

pub(crate) fn relative(project: &Path, path: &Path) -> Option<String> {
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

/// The name of the class whose `class.json` the file at `rel` is.
pub(crate) fn class_name_of(rel: &str) -> Option<&str> {
    let folder = rel.strip_suffix("/class.json")?;
    let name = folder.rsplit('/').next()?;
    Some(name.strip_suffix(".class").unwrap_or(name))
}

fn placed_classes(value: &serde_json::Value, into: &mut HashSet<(String, String)>) {
    match value {
        serde_json::Value::Array(items) => items.iter().for_each(|v| placed_classes(v, into)),
        serde_json::Value::Object(map) => {
            let text = |key: &str| map.get(key).and_then(serde_json::Value::as_str);
            if let Some(name) = text("class_name").filter(|name| !name.is_empty()) {
                // A component's record also has a `class_name`, the type's;
                // only a placed class has a `class` with it.
                if let Some(class) = text("class") {
                    into.insert((class.to_owned(), name.to_owned()));
                }
            }
            map.values().for_each(|v| placed_classes(v, into));
        }
        _ => {}
    }
}

fn read(
    path: &Path,
    size: u64,
    readers: &[&AssetIdReader],
    listers: &[&AssetReferenceReader],
) -> Read {
    let mut names = Read::default();
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let readers: Vec<_> = readers
        .iter()
        .filter(|reader| reader.extension.eq_ignore_ascii_case(extension))
        .collect();
    for lister in listers {
        if !lister.extension.eq_ignore_ascii_case(extension) {
            continue;
        }
        match (lister.read)(path) {
            Some(listed) => names
                .mentions
                .extend(listed.iter().filter_map(|text| normalize_mention(text))),
            None => names.unread = true,
        }
    }
    let Ok(start) = virtual_fs::read_file_prefix(path, 1024) else {
        names.unread = true;
        return names;
    };
    let binary = start.contains(&0);
    if binary && readers.is_empty() {
        return names;
    }
    let small = size <= LARGEST_TEXT;
    if !small && readers.is_empty() {
        return names;
    }
    let Ok(bytes) = virtual_fs::read_file(path) else {
        names.unread = true;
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
            placed_classes(&value, &mut names.placed);
            // A class is named by the id in its `class.json`.
            if path.file_name().is_some_and(|name| name == "class.json") {
                if let Some(id) = value.get("class_id").and_then(serde_json::Value::as_str) {
                    let id = normalize_id(id);
                    if id.len() >= SHORTEST_ID {
                        names.ids.insert(id);
                    }
                }
            }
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
    fn what_a_level_needs_is_followed_to_the_end() {
        let dir = project();
        let root = dir.path();
        write(
            root,
            "assets/paints/stone.paint",
            r#"{"graph":"graphs/stone"}"#,
        );
        write(root, "assets/graphs/stone/graph.json", "{}");
        write(root, "assets/graphs/stone/nodes.json", "{}");
        write(root, "assets/things/rock.thing.import", "{}");
        let all = needed(root, &[root.join("maps/by_id.level")]).unwrap();
        assert_eq!(
            all.files,
            [
                "assets/graphs/stone/graph.json",
                "assets/graphs/stone/nodes.json",
                "assets/paints/stone.paint",
                "assets/things/rock.thing",
                "assets/things/rock.thing.import",
                "maps/by_id.level",
            ]
        );
    }

    #[test]
    fn a_part_of_a_file_is_a_use_of_the_file() {
        let dir = project();
        let level = r#"{"mesh":"things/rock.thing#0"}"#;
        write(dir.path(), "maps/part.level", level);
        let (used_by, _) = found(dir.path(), &["assets/things/rock.thing"]);
        assert!(used_by.contains(&"maps/part.level".to_owned()));
    }

    #[test]
    fn a_placed_class_is_found_by_its_id_and_else_by_its_name() {
        let dir = project();
        let root = dir.path();
        let id = "22222222-2222-4222-8222-222222222222";
        let meta = format!(r#"{{"class_id":"{id}"}}"#);
        write(root, "src/classes/Coin/class.json", &meta);
        let by_id = format!(r#"{{"data":{{"class":"{id}"}}}}"#);
        write(root, "maps/coins.level", &by_id);
        let by_name = r#"{"data":{"class":"","class_name":"Coin"}}"#;
        write(root, "maps/old.level", by_name);
        // A component type, not a placed class.
        write(root, "maps/type.level", r#"{"class_name":"Coin"}"#);
        let (used_by, _) = found(root, &["src/classes/Coin"]);
        assert_eq!(used_by, ["maps/coins.level", "maps/old.level"]);
    }

    #[test]
    fn what_is_deleted_together_is_not_its_own_user() {
        let dir = project();
        let (used_by, uses) = found(dir.path(), &["assets", "maps/by_id.level"]);
        assert_eq!(used_by, ["maps/by_path.level", "scripts/spawn.ts"]);
        assert!(uses.is_empty(), "{uses:?}");
    }

    #[test]
    fn a_search_after_a_change_sees_it() {
        let dir = project();
        let root = dir.path();
        let rock = &["assets/things/rock.thing"];
        let before = found(root, rock).0;
        // Long enough for what was read to be kept.
        std::thread::sleep(std::time::Duration::from_millis(100));
        assert_eq!(found(root, rock).0, before);
        write(root, "maps/other.level", r#"{"thing":"things/rock.thing"}"#);
        std::fs::remove_file(root.join("maps/by_id.level")).unwrap();
        assert_eq!(
            found(root, rock).0,
            ["maps/by_path.level", "maps/other.level", "scripts/spawn.ts"]
        );
    }

    #[test]
    fn a_new_file_time_of_whole_seconds_is_trusted_later() {
        const SECOND: u128 = 1_000_000_000;
        assert!(may_change_unseen(10 * SECOND, 12 * SECOND));
        assert!(!may_change_unseen(10 * SECOND, 14 * SECOND));
        assert!(!may_change_unseen(10 * SECOND + 1, 11 * SECOND));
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
