//! The packages listed in the registry, so that one can be found without
//! knowing its repository.
//!
//! The registry is a public repository, [`REGISTRY`]. A person adds a file
//! `packages/<name>.json` that says where a package is, and a workflow of that
//! repository reads the rest from the newest release of each and writes one
//! file, `index.json`. That file is read over git into the download cache.
//! Without it, the files of `packages/` are read. A listing only says where a
//! package is: what is added comes
//! from the package's own repository, checked like any other
//! ([`crate::plan_add`]). Being listed does not mean that anyone reviewed the
//! package.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use engine_fs::virtual_fs;
use git2::{Oid, Repository};
use pulsar_plugins::IconFormat;
use semver::Version;
use serde::Deserialize;

use crate::id::{check_folder, check_package_id, GitHubRepo};
use crate::plan::AddRequest;
use crate::project::disk_error;
use crate::resolve::Source;
use crate::{refused, Context, Error, Result};

/// The repository with the list. The Hub reads its plugins from there too.
pub const REGISTRY: &str = "Far-Beyond-Pulsar/Plugins";
/// The folder of it that lists packages.
const FOLDER: &str = "packages";
/// The file of it that the workflow writes, with everything about each package.
const INDEX: &str = "index.json";
/// The largest index that is read, in bytes.
const MAX_INDEX: usize = 16 * 1024 * 1024;
/// How long what was read is used before GitHub is asked again.
const KEEP: Duration = Duration::from_secs(60 * 60);
/// Beside the cached repository's own files: the commit that was last read. When
/// the file was written is when GitHub was last asked.
const LAST_READ: &str = "pulsar-last-read";
/// The most listings that are read.
const MAX_LISTINGS: usize = 10_000;
/// The largest file that is a listing, in bytes.
const MAX_LISTING: usize = 16 * 1024;
/// The largest icon of a listing, in bytes.
const MAX_ICON: usize = 32 * 1024;
/// The most extensions or withdrawn versions of one listing.
const MAX_VALUES: usize = 64;
/// The most characters of a listing's name or author, and of its description.
const MAX_NAME: usize = 100;
const MAX_DESCRIPTION: usize = 500;

/// What a package is for, from a short fixed list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Category {
    Languages,
    Rendering,
    Gameplay,
    Assets,
    EditorTools,
}

impl Category {
    pub const ALL: [Category; 5] = [
        Category::Languages,
        Category::Rendering,
        Category::Gameplay,
        Category::Assets,
        Category::EditorTools,
    ];

    /// How `categories` in `pulsar-package.toml` names it.
    pub fn key(self) -> &'static str {
        match self {
            Category::Languages => "languages",
            Category::Rendering => "rendering",
            Category::Gameplay => "gameplay",
            Category::Assets => "assets",
            Category::EditorTools => "editor-tools",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|category| category.key() == key)
    }
}

/// Web pages about a package, each an `https://` address.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Links {
    pub documentation: Option<String>,
    pub homepage: Option<String>,
    pub repository: Option<String>,
    pub issues: Option<String>,
}

/// A package as the registry lists it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Listing {
    pub id: String,
    pub name: String,
    pub description: String,
    /// Who publishes it: the owner of the repository.
    pub author: String,
    /// `owner/repository`.
    pub repository: String,
    /// The folder of the repository that holds it.
    pub folder: Option<String>,
    pub tags: Vec<String>,
    /// The newest release that is not withdrawn. This and everything below is
    /// unknown for a listing that the workflow has not filled in.
    pub version: Option<Version>,
    /// The date of that release, `2027-01-31`.
    pub released: Option<String>,
    /// The oldest engine that release works with.
    pub engine: Option<Version>,
    pub license: String,
    /// Whether it has plugins, which are native code, or content only.
    pub has_code: Option<bool>,
    pub categories: Vec<Category>,
    /// The file extensions its plugins handle, in lower case, without a dot.
    pub extensions: Vec<String>,
    pub links: Links,
    /// Its icon: PNG, JPEG or WebP.
    pub icon: Option<(IconFormat, Vec<u8>)>,
    /// The id of the package to use instead: this one is deprecated.
    pub replaced_by: Option<String>,
    /// Releases that are not offered to projects that do not have them.
    pub withdrawn: Vec<Version>,
}

impl Listing {
    /// Whether the newest release does not work with the engine `running`.
    pub fn needs_newer_engine(&self, running: &Version) -> bool {
        self.engine.as_ref().is_some_and(|engine| engine > running)
    }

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
        // With the dot, so that both `json` and `.json` find it.
        .chain(
            self.extensions
                .iter()
                .map(|extension| format!(".{extension}")),
        )
        .chain(
            self.categories
                .iter()
                .map(|category| category.key().to_owned()),
        )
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
    /// The releases that are withdrawn of the package at `source`. Only a
    /// listing of that very folder can take them back.
    pub(crate) fn withdrawn(&self, source: &Source) -> Vec<Version> {
        let repository = source.repo.to_string();
        self.packages
            .iter()
            .filter(|listing| {
                listing.repository.eq_ignore_ascii_case(&repository)
                    && listing.folder == source.folder
            })
            .flat_map(|listing| listing.withdrawn.clone())
            .collect()
    }

    /// The packages with every word of `text` in what is listed of them.
    pub fn search(&self, text: &str) -> Vec<&Listing> {
        let words: Vec<String> = text.split_whitespace().map(str::to_lowercase).collect();
        self.packages
            .iter()
            .filter(|listing| listing.matches(&words))
            .collect()
    }
}

/// The registry as far as it can be read, for choosing versions: nothing is
/// refused over a list that cannot be reached.
pub(crate) fn listed(ctx: &Context<'_>) -> Registry {
    registry(ctx, false).unwrap_or_default()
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
    let odb = repository.odb().map_err(git)?;
    // A file of at most `most` bytes.
    let blob = |id: Oid, most: usize| {
        odb.read_header(id)
            .ok()
            .filter(|(size, _)| *size <= most)
            .and_then(|_| repository.find_blob(id).ok())
            .ok_or_else(|| Error::Refused("it is no file, or too large".to_owned()))
    };
    let mut read = Registry::default();
    if let Some(index) = root.get_name(INDEX) {
        let index = blob(index.id(), MAX_INDEX)
            .and_then(|blob| index_entries(blob.content()))
            .or_else(|why| refused(format!("the registry's {INDEX}: {why}")))?;
        for (n, entry) in index.into_iter().enumerate() {
            ctx.checkpoint()?;
            let of = entry.get("id").and_then(|id| id.as_str());
            let of = of.map_or_else(|| format!("entry {n}"), |id| line(id, MAX_NAME));
            add(&mut read, &of, listing_of(entry));
        }
    } else if let Some(folder) = root
        .get_name(FOLDER)
        .and_then(|entry| repository.find_tree(entry.id()).ok())
    {
        if folder.len() > MAX_LISTINGS {
            return refused("the registry lists more packages than this engine reads");
        }
        for entry in folder.iter() {
            ctx.checkpoint()?;
            let Some(file) = entry.name().ok().filter(|name| name.ends_with(".json")) else {
                continue;
            };
            let listing = blob(entry.id(), MAX_LISTING).and_then(|blob| parse(blob.content()));
            add(&mut read, file, listing);
        }
    }
    read.packages
        .sort_by_cached_key(|listing| (listing.name.to_lowercase(), listing.id.clone()));
    Ok(read)
}

fn add(read: &mut Registry, of: &str, listing: Result<Listing>) {
    match listing {
        Ok(listing) if read.packages.iter().any(|other| other.id == listing.id) => {
            read.problems
                .push(format!("{of}: `{}` is listed already", listing.id));
        }
        Ok(listing) => read.packages.push(listing),
        Err(why) => read.problems.push(format!("{of}: {why}")),
    }
}

fn index_entries(data: &[u8]) -> Result<Vec<serde_json::Value>> {
    #[derive(Deserialize)]
    struct Index {
        packages: Vec<serde_json::Value>,
    }
    let index: Index =
        serde_json::from_slice(data).map_err(|error| Error::Refused(error.to_string()))?;
    if index.packages.len() > MAX_LISTINGS {
        return refused("it lists more packages than this engine reads");
    }
    Ok(index.packages)
}

/// A listing, as its file or the index writes it. Fields that this engine does
/// not know are left alone, so that a later one can add some.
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
    tags: Vec<String>,
    #[serde(default)]
    version: Option<String>,
    #[serde(default)]
    released: Option<String>,
    #[serde(default)]
    engine: Option<String>,
    #[serde(default)]
    license: Option<String>,
    #[serde(default)]
    has_code: Option<bool>,
    #[serde(default)]
    categories: Vec<String>,
    #[serde(default)]
    contributes: Contributes,
    #[serde(default)]
    links: FileLinks,
    #[serde(default)]
    icon: Option<FileIcon>,
    #[serde(default)]
    replaced_by: Option<String>,
    #[serde(default)]
    withdrawn: Vec<String>,
}

#[derive(Default, Deserialize)]
struct Contributes {
    #[serde(default)]
    extensions: Vec<String>,
}

#[derive(Default, Deserialize)]
struct FileLinks {
    #[serde(default)]
    documentation: Option<String>,
    #[serde(default)]
    homepage: Option<String>,
    #[serde(default)]
    repository: Option<String>,
    #[serde(default)]
    issues: Option<String>,
}

#[derive(Deserialize)]
struct FileIcon {
    format: String,
    /// Base64.
    data: String,
}

fn parse(data: &[u8]) -> Result<Listing> {
    let value = serde_json::from_slice(data).map_err(|error| Error::Refused(error.to_string()))?;
    listing_of(value)
}

/// The listing `value` writes. What is wrong with an optional field leaves out
/// only that.
fn listing_of(value: serde_json::Value) -> Result<Listing> {
    let file: File =
        serde_json::from_value(value).map_err(|error| Error::Refused(error.to_string()))?;
    check_package_id(&file.id)?;
    let repository = GitHubRepo::parse(&file.repo_url)?.to_string();
    if let Some(folder) = &file.folder {
        check_folder(folder)?;
    }
    let name = line(&file.name, MAX_NAME);
    if name.is_empty() {
        return refused("it has no name");
    }
    let version = |text: &String| Version::parse(text).ok();
    let https = |link: Option<String>| link.filter(|link| is_https(link));
    let mut categories: Vec<Category> = file
        .categories
        .iter()
        .filter_map(|key| Category::from_key(key))
        .collect();
    categories.sort();
    categories.dedup();
    Ok(Listing {
        name,
        description: line(&file.description, MAX_DESCRIPTION),
        author: repository.split('/').next().unwrap_or_default().to_owned(),
        repository,
        folder: file.folder,
        tags: file.tags.iter().map(|tag| line(tag, MAX_NAME)).collect(),
        version: file.version.as_ref().and_then(version),
        released: file.released.filter(|date| is_date(date)),
        engine: file.engine.as_ref().and_then(version),
        license: line(file.license.as_deref().unwrap_or_default(), MAX_NAME),
        has_code: file.has_code,
        categories,
        extensions: file
            .contributes
            .extensions
            .iter()
            .filter_map(|text| extension(text))
            .take(MAX_VALUES)
            .collect(),
        links: Links {
            documentation: https(file.links.documentation),
            homepage: https(file.links.homepage),
            repository: https(file.links.repository),
            issues: https(file.links.issues),
        },
        icon: file.icon.and_then(icon),
        replaced_by: file
            .replaced_by
            .filter(|other| *other != file.id && check_package_id(other).is_ok()),
        withdrawn: file
            .withdrawn
            .iter()
            .filter_map(version)
            .take(MAX_VALUES)
            .collect(),
        id: file.id,
    })
}

/// An address a button may open: nothing but a web page over HTTPS.
fn is_https(link: &str) -> bool {
    let rest = link.strip_prefix("https://").unwrap_or_default();
    !rest.is_empty()
        && !rest.starts_with('/')
        && link.len() <= MAX_DESCRIPTION
        && !link.contains(|c: char| c.is_whitespace() || c.is_control())
}

fn is_date(date: &str) -> bool {
    date.len() == 10
        && date.bytes().enumerate().all(|(n, byte)| match n {
            4 | 7 => byte == b'-',
            _ => byte.is_ascii_digit(),
        })
}

fn extension(text: &str) -> Option<String> {
    let text = text.trim_start_matches('.').to_ascii_lowercase();
    let fits = !text.is_empty()
        && text.len() <= 32
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-+".contains(&b));
    fits.then_some(text)
}

/// Raster images only: an SVG from a stranger can name other files.
fn icon(icon: FileIcon) -> Option<(IconFormat, Vec<u8>)> {
    let format = match icon.format.as_str() {
        "png" => IconFormat::Png,
        "jpeg" => IconFormat::Jpeg,
        "webp" => IconFormat::Webp,
        _ => return None,
    };
    if icon.data.len() > MAX_ICON.div_ceil(3) * 4 {
        return None;
    }
    let data = base64::engine::general_purpose::STANDARD
        .decode(icon.data)
        .ok()?;
    Some((format, data))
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

    #[test]
    fn a_filled_listing_says_its_release_and_is_found_by_a_file_type() {
        let read = parse(
            br#"{
                "id": "acme.rocks", "name": "Rocks", "repo_url": "acme/packs",
                "author": "someone else", "version": "1.4.0", "released": "2027-01-31",
                "engine": "9.0.0", "has_code": false, "categories": ["assets", "cooking"],
                "contributes": { "extensions": [".ROCK", "a b"] },
                "links": { "documentation": "https://acme.invalid/d", "issues": "file:///x" },
                "icon": { "format": "svg", "data": "PHN2Zy8+" },
                "replaced_by": "acme.stones", "withdrawn": ["1.3.0", "soon"]
            }"#,
        )
        .unwrap();
        assert_eq!(read.author, "acme", "the owner, not a name in a file");
        assert_eq!(read.version, Some(Version::new(1, 4, 0)));
        assert_eq!(read.released.as_deref(), Some("2027-01-31"));
        assert!(read.needs_newer_engine(&Version::new(1, 0, 0)));
        assert!(!read.needs_newer_engine(&Version::new(9, 0, 0)));
        assert_eq!(read.categories, [Category::Assets]);
        assert_eq!(read.extensions, ["rock"]);
        assert_eq!(
            read.links.documentation.as_deref(),
            Some("https://acme.invalid/d")
        );
        assert_eq!(read.links.issues, None);
        assert_eq!(read.icon, None);
        assert_eq!(read.replaced_by.as_deref(), Some("acme.stones"));
        assert_eq!(read.withdrawn, [Version::new(1, 3, 0)]);

        let registry = Registry {
            packages: vec![read],
            ..Registry::default()
        };
        for text in ["rock", ".rock", "assets"] {
            assert_eq!(registry.search(text).len(), 1, "{text}");
        }
        assert!(registry.search(".json").is_empty());

        let source = |folder: Option<&str>| Source {
            repo: GitHubRepo::parse("Acme/Packs").unwrap(),
            folder: folder.map(str::to_owned),
        };
        assert_eq!(registry.withdrawn(&source(None)), [Version::new(1, 3, 0)]);
        assert!(registry.withdrawn(&source(Some("other"))).is_empty());
    }
}
