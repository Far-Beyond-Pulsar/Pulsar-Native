//! The releases of a package, for a person to choose from: their versions,
//! from the repository's tags, and where GitHub says them, their days and
//! notes. Downloads no file of the package.

use crate::fetch::releases;
use crate::id::{check_folder, GitHubRepo};
use crate::plan::{release_candidates, AddRequest};
use crate::resolve::Source;
use crate::{registry, Context, Error, Result};

/// The most releases listed.
const LISTED: usize = 30;
/// The most of one release's notes that is kept.
const MAX_NOTES: usize = 4000;

/// One release of a package.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: String,
    /// The day it was published, as `2027-01-31`.
    pub date: Option<String>,
    /// What is new, as its author wrote it (Markdown).
    pub notes: Option<String>,
}

/// The releases of the package `request` names, newest first. Its version and
/// commit are not used.
pub fn versions(ctx: &Context<'_>, request: &AddRequest) -> Result<Vec<ReleaseInfo>> {
    let source = Source {
        repo: GitHubRepo::parse(&request.github)?,
        folder: request.folder.clone(),
    };
    if let Some(folder) = &source.folder {
        check_folder(folder)?;
    }
    ctx.checkpoint()?;
    (ctx.progress)(&format!("reading the versions of {}", source.repo));
    let all = releases(ctx.remotes.tags(ctx.cancel, &source.repo)?);
    let any = AddRequest {
        version: None,
        rev: None,
        ..request.clone()
    };
    // A withdrawn release is not offered, as when a version is chosen.
    let withdrawn = registry::listed(ctx).withdrawn(&source);
    let found = release_candidates(&all, &source, &any, &withdrawn)?;
    // Without its notes a release can still be chosen.
    let notes = match ctx.remotes.release_notes(ctx, &source.repo) {
        Ok(notes) => notes,
        Err(Error::Cancelled) => return Err(Error::Cancelled),
        Err(error) => {
            tracing::warn!("{error}");
            Vec::new()
        }
    };
    Ok(found
        .into_iter()
        .filter(|release| !withdrawn.contains(&release.version))
        .take(LISTED)
        .map(|release| {
            let version = release.version.to_string();
            let tag = match &release.id {
                Some(id) => format!("{id}-v{version}"),
                None => format!("v{version}"),
            };
            let note = notes.iter().find(|note| note.tag_name == tag);
            ReleaseInfo {
                date: note
                    .and_then(|note| note.published_at.as_deref()?.get(..10))
                    .map(str::to_owned),
                notes: note
                    .and_then(|note| note.body.as_deref())
                    .map(|body| body.chars().take(MAX_NOTES).collect::<String>())
                    .filter(|body| !body.trim().is_empty()),
                version,
            }
        })
        .collect())
}
