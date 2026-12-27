//! Choosing one version of each package.
//!
//! `1.4.0` means 1.4.0 or later of the same major version (of the same minor
//! version below 1.0). Each package is used at the highest version anything
//! asks for, counting everything reachable from the project's list, also what
//! is asked for by a version a higher one then replaced. What nothing in the
//! result needs is dropped. A new release changes no answer, and the answer
//! does not depend on order.

use std::collections::{BTreeMap, BTreeSet};

use semver::Version;

use crate::id::GitHubRepo;
use crate::{refused, Result};

/// The most versions one resolution reads, so that a chain of packages ends.
const MAX_LOADS: usize = 256;

/// Where a package comes from.
#[derive(Clone, Debug)]
pub struct Source {
    pub repo: GitHubRepo,
    pub folder: Option<String>,
}

impl Source {
    pub(crate) fn same(&self, other: &Self) -> bool {
        self.repo.same(&other.repo) && self.folder == other.folder
    }
}

#[derive(Clone, Debug)]
pub enum Want {
    AtLeast(Version),
    /// Exactly this commit (`rev`): only the project's own list may say so.
    Commit(String),
}

#[derive(Clone, Debug)]
pub struct Requirement {
    pub id: String,
    pub source: Source,
    pub want: Want,
}

/// One version of one package, as read from its files.
#[derive(Clone, Debug)]
pub struct Loaded {
    pub version: Version,
    pub commit: String,
    pub dependencies: Vec<Requirement>,
}

pub trait Catalog {
    fn load(&mut self, id: &str, source: &Source, want: &Want) -> Result<Loaded>;
}

#[derive(Clone, Debug)]
pub struct Chosen {
    pub source: Source,
    pub version: Version,
    pub commit: String,
    pub requires: Vec<String>,
}

/// Whether two versions can stand for each other.
pub(crate) fn compatible(a: &Version, b: &Version) -> bool {
    a.major == b.major && (a.major != 0 || a.minor == b.minor)
}

/// A package the project holds the files of: its version is what it is, and
/// its dependencies count like a listed package's.
#[derive(Clone, Debug)]
pub struct Local {
    pub id: String,
    pub version: Version,
    pub dependencies: Vec<Requirement>,
}

/// The set the project's list `roots` brings in.
pub fn resolve(
    roots: &[Requirement],
    catalog: &mut dyn Catalog,
) -> Result<BTreeMap<String, Chosen>> {
    resolve_with(roots, &[], catalog)
}

/// [`resolve`] in a project that also has the packages `locals`, which are not
/// part of the answer.
pub(crate) fn resolve_with(
    roots: &[Requirement],
    locals: &[Local],
    catalog: &mut dyn Catalog,
) -> Result<BTreeMap<String, Chosen>> {
    let local = |id: &str| locals.iter().find(|l| l.id == id);
    let listed: BTreeMap<&str, &Requirement> = roots.iter().map(|r| (r.id.as_str(), r)).collect();
    let mut queue: Vec<(Requirement, String)> = roots
        .iter()
        .map(|r| (r.clone(), "Pulsar.toml".to_owned()))
        .chain(locals.iter().flat_map(|l| {
            let asker = format!("`{}` {}", l.id, l.version);
            l.dependencies
                .iter()
                .map(move |d| (d.clone(), asker.clone()))
        }))
        .collect();
    let mut sources: BTreeMap<String, Source> = roots
        .iter()
        .map(|r| (r.id.clone(), r.source.clone()))
        .collect();
    let mut asked: BTreeMap<String, Vec<(Version, String)>> = BTreeMap::new();
    let mut loaded: BTreeMap<(String, String), Loaded> = BTreeMap::new();

    while let Some((requirement, asker)) = queue.pop() {
        let id = requirement.id;
        if let Some(local) = local(&id) {
            if let Want::AtLeast(version) = &requirement.want {
                if *version > local.version || !compatible(version, &local.version) {
                    return refused(format!(
                        "{asker} needs `{id}` {version}, and the project's own is {}",
                        local.version
                    ));
                }
            }
            continue;
        }
        let source = sources
            .entry(id.clone())
            .or_insert_with(|| requirement.source.clone())
            .clone();
        // The project's own entry decides where a package comes from. Without
        // one, those who ask for it must agree.
        if !listed.contains_key(id.as_str()) && !source.same(&requirement.source) {
            return refused(format!(
                "`{id}` is asked for from both {} and {}. Add it to the project to choose",
                source.repo, requirement.source.repo
            ));
        }
        let key = match &requirement.want {
            Want::Commit(commit) => commit.clone(),
            Want::AtLeast(version) => {
                asked
                    .entry(id.clone())
                    .or_default()
                    .push((version.clone(), asker));
                // A package pinned to a commit is read at that commit only.
                if matches!(
                    listed.get(id.as_str()).map(|r| &r.want),
                    Some(Want::Commit(_))
                ) {
                    continue;
                }
                version.to_string()
            }
        };
        if loaded.contains_key(&(id.clone(), key.clone())) {
            continue;
        }
        if loaded.len() >= MAX_LOADS {
            return refused("the packages depend on too many versions of each other");
        }
        let package = catalog.load(&id, &source, &requirement.want)?;
        let asker = format!("`{id}` {}", package.version);
        queue.extend(
            package
                .dependencies
                .iter()
                .map(|d| (d.clone(), asker.clone())),
        );
        loaded.insert((id, key), package);
    }

    for (id, asks) in &asked {
        let (first, by) = &asks[0];
        if let Some((other, other_by)) = asks.iter().find(|(v, _)| !compatible(first, v)) {
            return refused(format!(
                "{by} needs `{id}` {first} and {other_by} needs {other}: a project has one version of a package"
            ));
        }
    }

    let mut chosen = BTreeMap::new();
    let mut next: Vec<String> = listed.keys().map(|id| (*id).to_owned()).collect();
    next.extend(
        locals
            .iter()
            .flat_map(|l| l.dependencies.iter().map(|d| d.id.clone())),
    );
    while let Some(id) = next.pop() {
        if chosen.contains_key(&id) || local(&id).is_some() {
            continue;
        }
        let package = choose(&id, &listed, &asked, &loaded)?;
        let requires: BTreeSet<String> =
            package.dependencies.iter().map(|d| d.id.clone()).collect();
        next.extend(requires.iter().cloned());
        chosen.insert(
            id.clone(),
            Chosen {
                source: sources[&id].clone(),
                version: package.version.clone(),
                commit: package.commit.clone(),
                requires: requires.into_iter().collect(),
            },
        );
    }
    Ok(chosen)
}

/// The version of `id` the project uses.
fn choose<'a>(
    id: &str,
    listed: &BTreeMap<&str, &Requirement>,
    asked: &BTreeMap<String, Vec<(Version, String)>>,
    loaded: &'a BTreeMap<(String, String), Loaded>,
) -> Result<&'a Loaded> {
    let pinned = match listed.get(id).map(|r| &r.want) {
        Some(Want::Commit(commit)) => Some(commit),
        _ => None,
    };
    let highest = asked
        .get(id)
        .and_then(|asks| asks.iter().map(|(v, _)| v).max());
    let key = match (pinned, highest) {
        (Some(commit), _) => commit.clone(),
        (None, Some(version)) => version.to_string(),
        (None, None) => return refused(format!("nothing asks for `{id}`")),
    };
    let Some(package) = loaded.get(&(id.to_owned(), key)) else {
        return refused(format!("`{id}` was not read"));
    };
    if let (Some(_), Some(asks)) = (pinned, asked.get(id)) {
        for (version, by) in asks {
            if *version > package.version || !compatible(version, &package.version) {
                return refused(format!(
                    "{by} needs `{id}` {version}, and the commit Pulsar.toml pins is {}",
                    package.version
                ));
            }
        }
    }
    Ok(package)
}
