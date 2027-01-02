//! What a release says about itself, read before any of its files are
//! downloaded: its `pulsar-package.toml` and `README.md`, from
//! raw.githubusercontent.com at the release's commit. A private repository is
//! fetched instead, since its sign-in is for github.com only.
//!
//! Only for showing. What is installed is decided from the fetched files
//! ([`crate::plan_add`]), which check everything again.

use crate::fetch::{releases, Release};
use crate::id::{check_folder, check_package_id, is_commit, GitHubRepo};
use crate::manifest::{Declared, MANIFEST_FILE, MAX_MANIFEST};
use crate::plan::{release_candidates, AddRequest, MAX_OLDER_TRIED};
use crate::registry;
use crate::resolve::Source;
use crate::{refused, Context, Error, Result};

/// The most of a README that is read.
const MAX_README: usize = 64 * 1024;

/// A package as one of its releases describes it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Peek {
    pub id: String,
    pub name: String,
    pub version: String,
    /// `owner/repository`, and the folder in it.
    pub source: String,
    /// `owner/repository`.
    pub repository: String,
    pub folder: Option<String>,
    /// The `pulsar-plugin.toml` of its first plugin, and that plugin's
    /// `Cargo.toml`: what its links are read from.
    pub plugin_files: Option<(String, Option<String>)>,
    pub commit: String,
    pub description: String,
    pub license: String,
    /// The engine it needs, when that is newer than the running one.
    pub newer_engine: Option<String>,
    /// Engine plugins its content needs.
    pub requires: Vec<String>,
    /// The packages it needs.
    pub dependencies: Vec<String>,
    /// It has plugins, so it cannot be added.
    pub has_code: bool,
    pub readme: Option<String>,
    pub readme_cut: bool,
    pub notes: Vec<String>,
}

/// The release [`crate::plan_add`] of `request` would start from, as it
/// describes itself. Downloads two small text files and writes nothing into
/// any project.
pub fn peek_add(ctx: &Context<'_>, request: &AddRequest) -> Result<Peek> {
    let source = Source {
        repo: GitHubRepo::parse(&request.github)?,
        folder: request.folder.clone(),
    };
    if let Some(folder) = &source.folder {
        check_folder(folder)?;
    }
    if let Some(id) = &request.id {
        check_package_id(id)?;
    }
    ctx.checkpoint()?;
    (ctx.progress)(&format!("reading the versions of {}", source.repo));
    let mut notes = Vec::new();
    let (commit, declared) = if let Some(rev) = &request.rev {
        if request.version.is_some() {
            return refused("give a version or a commit, not both");
        }
        let commit = commit_of(ctx, &source.repo, &rev.to_ascii_lowercase())?;
        let declared = manifest_at(ctx, &source, &commit)?;
        (commit, declared)
    } else {
        let releases: Vec<Release> = releases(ctx.remotes.tags(ctx.cancel, &source.repo)?);
        // The newest this engine is new enough for, else the newest.
        let mut newest = None;
        let mut fitting = None;
        let withdrawn = registry::listed(ctx).withdrawn(&source);
        for release in release_candidates(&releases, &source, request, &withdrawn)?
            .into_iter()
            .take(MAX_OLDER_TRIED)
        {
            let commit = release.commit.to_string();
            let declared = manifest_at(ctx, &source, &commit)?;
            if declared
                .manifest
                .engine
                .as_ref()
                .is_some_and(|engine| *engine > ctx.engine)
            {
                newest.get_or_insert((commit, declared));
                continue;
            }
            fitting = Some((commit, declared));
            break;
        }
        if let (Some((_, newer)), Some((_, older))) = (&newest, &fitting) {
            notes.push(format!(
                "{} needs a newer engine; {} is the newest that works with {}",
                newer.manifest.version, older.manifest.version, ctx.engine
            ));
        }
        match fitting.or(newest) {
            Some(found) => found,
            None => return refused(format!("{} has no release", source.repo)),
        }
    };
    let has_code = !declared.plugins.is_empty();
    let plugin_files = match declared.plugins.first() {
        Some(plugin) => {
            let mut read = |name: &str| -> Result<Option<String>> {
                let found = ctx.remotes.raw_file(
                    ctx,
                    &source.repo,
                    &commit,
                    source.folder.as_deref(),
                    &format!("{plugin}/{name}"),
                    MAX_MANIFEST,
                );
                match found {
                    Ok(data) => Ok(data
                        .filter(|data| data.len() <= MAX_MANIFEST)
                        .and_then(|data| String::from_utf8(data).ok())),
                    Err(Error::Cancelled) => Err(Error::Cancelled),
                    Err(error) => {
                        notes.push(error.to_string());
                        Ok(None)
                    }
                }
            };
            match read("pulsar-plugin.toml")? {
                Some(descriptor) => Some((descriptor, read("Cargo.toml")?)),
                None => None,
            }
        }
        None => None,
    };
    let manifest = declared.manifest;
    if request.id.as_ref().is_some_and(|id| *id != manifest.id) {
        return refused(format!("{} holds `{}`", source.repo, manifest.id));
    }
    // A README that cannot be read does not hide what the manifest says.
    let readme = match ctx.remotes.raw_file(
        ctx,
        &source.repo,
        &commit,
        source.folder.as_deref(),
        "README.md",
        MAX_README,
    ) {
        Ok(readme) => readme,
        Err(Error::Cancelled) => return Err(Error::Cancelled),
        Err(error) => {
            notes.push(error.to_string());
            None
        }
    };
    let readme_cut = readme.as_ref().is_some_and(|data| data.len() > MAX_README);
    let readme = readme.map(|mut data| {
        data.truncate(MAX_README);
        String::from_utf8_lossy(&data).into_owned()
    });
    Ok(Peek {
        repository: source.repo.to_string(),
        folder: source.folder.clone(),
        plugin_files,
        source: match &source.folder {
            Some(folder) => format!("{}/{folder}", source.repo),
            None => source.repo.to_string(),
        },
        newer_engine: manifest
            .engine
            .as_ref()
            .filter(|engine| **engine > ctx.engine)
            .map(ToString::to_string),
        dependencies: manifest
            .dependencies
            .iter()
            .map(|dependency| dependency.id.clone())
            .collect(),
        id: manifest.id,
        name: manifest.name,
        version: manifest.version.to_string(),
        commit,
        description: manifest.description,
        license: manifest.license,
        requires: manifest.requires,
        has_code,
        readme,
        readme_cut,
        notes,
    })
}

/// The commit `rev` names: itself when written in full, else the tag that
/// starts with it.
fn commit_of(ctx: &Context<'_>, repo: &GitHubRepo, rev: &str) -> Result<String> {
    if is_commit(rev) {
        return Ok(rev.to_owned());
    }
    let mut found: Vec<String> = ctx
        .remotes
        .tags(ctx.cancel, repo)?
        .into_iter()
        .map(|(_, commit)| commit.to_string())
        .filter(|commit| !rev.is_empty() && commit.starts_with(rev))
        .collect();
    found.sort();
    found.dedup();
    match found.as_slice() {
        [commit] => Ok(commit.clone()),
        _ => refused(format!(
            "write all 40 characters of the commit `{rev}` of {repo}: a part of it cannot be looked up"
        )),
    }
}

fn manifest_at(ctx: &Context<'_>, source: &Source, commit: &str) -> Result<Declared> {
    ctx.checkpoint()?;
    let read = || {
        ctx.remotes.raw_file(
            ctx,
            &source.repo,
            commit,
            source.folder.as_deref(),
            MANIFEST_FILE,
            MAX_MANIFEST,
        )
    };
    let mut data = read()?;
    // GitHub says of a private repository, too, that there is no such file.
    if data.is_none() && ctx.remotes.is_private(ctx, &source.repo)? {
        data = read()?;
    }
    let Some(data) = data else {
        return refused(format!(
            "{} has no {MANIFEST_FILE} at {commit}: this is not a package",
            source.repo
        ));
    };
    let text = String::from_utf8(data)
        .map_err(|_| Error::Refused(format!("{MANIFEST_FILE} is not text")))?;
    Declared::parse(&text)
}
