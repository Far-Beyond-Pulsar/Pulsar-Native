//! The packages listed in the registry, so that one can be found without
//! knowing its repository.
//!
//! The registry is a folder of a public repository, [`REGISTRY`]: a file
//! `packages/<name>.json` for each package. It is read over git into the
//! download cache. A listing only says where a package is: what is added comes
//! from the package's own repository, checked like any other
//! ([`crate::plan_add`]). Being listed does not mean that anyone reviewed the
//! package.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use engine_fs::virtual_fs;
use git2::{Oid, Repository};
use serde::Deserialize;

use crate::id::{check_folder, check_package_id, GitHubRepo};
use crate::plan::AddRequest;
use crate::project::disk_error;
use crate::{refused, Context, Error, Result};

/// The repository with the list. The Hub reads its plugins from there too.
pub const REGISTRY: &str = "Far-Beyond-Pulsar/Plugins";
/// The folder of it that lists packages.
const FOLDER: &str = "packages";
/// How long what was read is used before GitHub is asked again.
const KEEP: Duration = Duration::from_secs(60 * 60);
/// Beside the cached repository's own files: the commit that was last read. When
/// the file was written is when GitHub was last asked.
const LAST_READ: &str = "pulsar-last-read";
/// The most listings that are read.
const MAX_LISTINGS: usize = 10_000;
/// The largest file that is a listing, in bytes.
const MAX_LISTING: usize = 16 * 1024;
/// The most characters of a listing's name or author, and of its description.
const MAX_NAME: usize = 100;
const MAX_DESCRIPTION: usize = 500;

/// A package as the registry lists it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listing {
    pub id: String,
    pub name: String,
    pub description: String,
    pub author: String,
    /// `owner/repository`.
    pub repository: String,
    /// The folder of the repository that holds it.
    pub folder: Option<String>,
    pub tags: Vec<String>,
}

impl Listing {
    /// The request that adds its newest release.
    pub fn request(&self) -> AddRequest {
        AddRequest {
            github: self.repository.clone(),
            folder: self.folder.clone(),
            id: Some(self.id.clone()),
            ..AddRequest::default()
        }
    }

    fn matches(&self, words: &[String]) -> bool {
        let text = [
            &self.id,
            &self.name,
            &self.description,
            &self.author,
            &self.repository,
        ]
        .into_iter()
        .chain(&self.tags)
        .map(|text| text.to_lowercase())
        .collect::<Vec<_>>()
        .join("\n");
        words.iter().all(|word| text.contains(word))
    }
}

/// What the registry lists.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Registry {
    /// By name.
    pub packages: Vec<Listing>,
    /// The listings that were left out, and why.
    pub problems: Vec<String>,
    /// GitHub could not be asked, for this reason, so this is what was read
    /// before.
    pub outdated: Option<String>,
}

impl Registry {
    /// The packages with every word of `text` in what is listed of them.
    pub fn search(&self, text: &str) -> Vec<&Listing> {
        let words: Vec<String> = text.split_whitespace().map(str::to_lowercase).collect();
        self.packages
            .iter()
            .filter(|listing| listing.matches(&words))
            .collect()
    }
}

/// Read the registry. GitHub is asked at most once an hour, unless `now`.
pub fn registry(ctx: &Context<'_>, now: bool) -> Result<Registry> {
    registry_of(ctx, REGISTRY, now)
}

/// [`registry`] of another repository: tests.
#[doc(hidden)]
pub fn registry_of(ctx: &Context<'_>, repository: &str, now: bool) -> Result<Registry> {
    let repo = GitHubRepo::parse(repository)?;
    let record = ctx.remotes.cache_path(&repo).join(LAST_READ);
    let last = virtual_fs::read_to_string(&record)
        .ok()
        .and_then(|text| Oid::from_str(text.trim()).ok());
    if let Some(last) = last.filter(|_| !now && is_recent(&record)) {
        // The cache may have lost it.
        if let Ok(read) = ctx
            .remotes
            .fetch(ctx, &repo, last)
            .and_then(|repository| listings(ctx, &repository, last))
        {
            return Ok(read);
        }
    }
    let ask = || {
        (ctx.progress)(&format!("reading {repo}"));
        let newest = ctx.remotes.head(ctx.cancel, &repo)?;
        let read = listings(ctx, &ctx.remotes.fetch(ctx, &repo, newest)?, newest)?;
        virtual_fs::write_file(&record, newest.to_string().as_bytes())
            .map_err(|e| disk_error(&record, e))?;
        Ok(read)
    };
    match (ask(), last) {
        (Err(why @ (Error::Fetch(_) | Error::Offline(_))), Some(last)) => {
            let Ok(repository) = ctx.remotes.fetch(ctx, &repo, last) else {
                return Err(why);
            };
            Ok(Registry {
                outdated: Some(why.to_string()),
                ..listings(ctx, &repository, last)?
            })
        }
        (asked, _) => asked,
    }
}

fn is_recent(record: &std::path::Path) -> bool {
    let written = virtual_fs::metadata(record)
        .ok()
        .and_then(|metadata| metadata.modified_ns)
        .and_then(|ns| u64::try_from(ns).ok())
        .map(|ns| UNIX_EPOCH + Duration::from_nanos(ns));
    // One from the future (the clock was set back) is not recent.
    written.is_some_and(|written| {
        SystemTime::now()
            .duration_since(written)
            .is_ok_and(|age| age < KEEP)
    })
}

/// Every listing at `commit`. One that cannot be used leaves out only itself.
fn listings(ctx: &Context<'_>, repository: &Repository, commit: Oid) -> Result<Registry> {
    let git = |e: git2::Error| Error::Fetch(format!("the registry: {}", e.message()));
    let root = repository
        .find_commit(commit)
        .and_then(|commit| commit.tree())
        .map_err(git)?;
    let mut read = Registry::default();
    let folder = root
        .get_name(FOLDER)
        .and_then(|entry| repository.find_tree(entry.id()).ok());
    let Some(folder) = folder else {
        return Ok(read);
    };
    if folder.len() > MAX_LISTINGS {
        return refused("the registry lists more packages than this engine reads");
    }
    let odb = repository.odb().map_err(git)?;
    for entry in folder.iter() {
        ctx.checkpoint()?;
        let Some(file) = entry.name().ok().filter(|name| name.ends_with(".json")) else {
            continue;
        };
        let listing = odb
            .read_header(entry.id())
            .ok()
            .filter(|(size, _)| *size <= MAX_LISTING)
            .and_then(|_| repository.find_blob(entry.id()).ok())
            .ok_or_else(|| Error::Refused("it is no file, or too large".to_owned()))
            .and_then(|blob| parse(blob.content()));
        match listing {
            Ok(listing) if read.packages.iter().any(|other| other.id == listing.id) => {
                read.problems
                    .push(format!("{file}: `{}` is listed already", listing.id));
            }
            Ok(listing) => read.packages.push(listing),
            Err(why) => read.problems.push(format!("{file}: {why}")),
        }
    }
    read.packages
        .sort_by_cached_key(|listing| (listing.name.to_lowercase(), listing.id.clone()));
    Ok(read)
}

/// A listing's file. Fields that this engine does not know are left alone, so
/// that a later one can add some.
#[derive(Deserialize)]
struct File {
    id: String,
    name: String,
    repo_url: String,
    #[serde(default)]
    folder: Option<String>,
    #[serde(default)]
    description: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    tags: Vec<String>,
}

fn parse(data: &[u8]) -> Result<Listing> {
    let file: File =
        serde_json::from_slice(data).map_err(|error| Error::Refused(error.to_string()))?;
    check_package_id(&file.id)?;
    let repository = GitHubRepo::parse(&file.repo_url)?.to_string();
    if let Some(folder) = &file.folder {
        check_folder(folder)?;
    }
    let name = line(&file.name, MAX_NAME);
    if name.is_empty() {
        return refused("it has no name");
    }
    Ok(Listing {
        id: file.id,
        name,
        description: line(&file.description, MAX_DESCRIPTION),
        author: line(&file.author, MAX_NAME),
        repository,
        folder: file.folder,
        tags: file.tags.iter().map(|tag| line(tag, MAX_NAME)).collect(),
    })
}

/// `text` on one line of at most `most` characters.
fn line(text: &str, most: usize) -> String {
    let words = text.split(|c: char| c.is_whitespace() || c.is_control());
    let line = words
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    match line.char_indices().nth(most) {
        Some((end, _)) => format!("{}…", line[..end].trim_end()),
        None => line,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_listing_says_where_a_package_is_and_cannot_name_another_host() {
        let listing = |repo: &str, more: &str| {
            parse(
                format!(
                    r#"{{ "id": "acme.rocks", "name": "Rocks", "repo_url": "{repo}", "new": 1 {more} }}"#
                )
                .as_bytes(),
            )
        };
        let rocks = listing(
            "https://github.com/acme/packs",
            r#", "folder": "rocks", "description": "Grey\n\u001b[2Jrocks""#,
        )
        .unwrap();
        assert_eq!(rocks.repository, "acme/packs");
        assert_eq!(rocks.description, "Grey [2Jrocks", "on one line");
        let request = rocks.request();
        assert_eq!(
            (request.github.as_str(), request.folder.as_deref()),
            ("acme/packs", Some("rocks"))
        );
        assert_eq!(request.id.as_deref(), Some("acme.rocks"));

        assert!(listing("https://elsewhere.invalid/acme/packs", "").is_err());
        assert!(listing("acme/packs", r#", "folder": "../up""#).is_err());
        assert!(parse(br#"{ "id": "../x", "name": "X", "repo_url": "a/b" }"#).is_err());
        assert_eq!(line(&"é".repeat(9), 4), "éééé…");
    }
}
