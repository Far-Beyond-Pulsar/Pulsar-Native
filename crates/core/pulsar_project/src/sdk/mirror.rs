//! The SDK mirror: the index's packages copied from the SDK into a
//! destination (a project's `.pulsar/sdk/`, or an install's exported `sdk/`)
//! under their SDK-relative directories, manifests normalized.
//!
//! Incremental. [`MirrorRecord`] (`sdk.json` at the destination's root,
//! written last) remembers, per file, the source's size and modification
//! time and the size of what was written. A file is rewritten when its
//! source changed, when its output is missing or a different size, or (for
//! manifests) when the index changed; files the SDK no longer has are
//! deleted. An interrupted run leaves the old record, so the next run
//! compares content and finishes the work.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::error::SdkError;
use super::fs;
use super::index::SdkIndex;
use super::normalize;
use crate::paths;

/// Bumped when the mirror's layout or normalization changes: a record of
/// another format is ignored (every file is compared again).
pub const MIRROR_FORMAT: u32 = 2;

/// The record's file name at the root of a mirror.
pub const RECORD_FILE: &str = "sdk.json";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MirrorRecord {
    pub format: u32,
    /// The index's fingerprint when the mirror was made.
    pub fingerprint: String,
    /// The key of the checkout state the index was built from
    /// (`EngineSdk::index`); `None` for an exported SDK.
    pub index_key: Option<String>,
    pub index: SdkIndex,
    /// Destination-relative path → stamps.
    pub files: BTreeMap<String, FileStamp>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStamp {
    pub source_size: u64,
    pub source_modified_ns: u128,
    pub output_size: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MirrorReport {
    pub written: usize,
    pub unchanged: usize,
    pub deleted: usize,
}

impl MirrorRecord {
    /// The record at `dest`, if it is readable and of this format.
    pub fn read(dest: &Path) -> Option<Self> {
        let bytes = fs::read_if_exists(&dest.join(RECORD_FILE)).ok()??;
        let record: Self = serde_json::from_slice(&bytes).ok()?;
        (record.format == MIRROR_FORMAT).then_some(record)
    }
}

/// Changes a file's bytes on the way into the mirror.
type Rewrite<'a> = &'a dyn Fn(Vec<u8>) -> Result<Vec<u8>, String>;

/// One mirroring run: what was written, and the record of it.
struct Copy<'a> {
    dest: &'a Path,
    previous: Option<&'a MirrorRecord>,
    report: MirrorReport,
    files: BTreeMap<String, FileStamp>,
}

impl Copy<'_> {
    /// Bring `rel` in the mirror up to date with `source`. `trust` is whether
    /// the record's stamp still says what the output would be.
    fn file(
        &mut self,
        source: &Path,
        rel: String,
        trust: bool,
        rewrite: Option<Rewrite<'_>>,
    ) -> Result<(), SdkError> {
        if rel == RECORD_FILE {
            return Err(SdkError::Message(format!(
                "the SDK has a file named {RECORD_FILE} at its root"
            )));
        }
        let (source_size, source_modified_ns) = fs::stamp(source)?;
        let out_path = paths::join(self.dest, &rel);
        let kept = self
            .previous
            .and_then(|record| record.files.get(&rel))
            .filter(|stamp| {
                trust
                    && stamp.source_size == source_size
                    && stamp.source_modified_ns == source_modified_ns
                    && fs::size(&out_path) == Some(stamp.output_size)
            });
        if let Some(stamp) = kept {
            self.files.insert(rel, *stamp);
            self.report.unchanged += 1;
            return Ok(());
        }
        let mut bytes = fs::read(source)?;
        if let Some(rewrite) = rewrite {
            bytes = rewrite(bytes).map_err(|e| format!("{}: {e}", source.display()))?;
        }
        if fs::read_if_exists(&out_path)?.as_deref() != Some(bytes.as_slice()) {
            fs::write(&out_path, &bytes)?;
            self.report.written += 1;
        } else {
            self.report.unchanged += 1;
        }
        self.files.insert(
            rel,
            FileStamp {
                source_size,
                source_modified_ns,
                output_size: bytes.len() as u64,
            },
        );
        Ok(())
    }
}

/// Mirror `index`'s packages from `source` (the SDK root) into `dest`.
/// `force` compares every file's content instead of trusting the record, and
/// removes every file the mirror does not have.
pub fn mirror(
    source: &Path,
    index: &SdkIndex,
    index_key: Option<String>,
    dest: &Path,
    force: bool,
) -> Result<MirrorReport, SdkError> {
    let previous = MirrorRecord::read(dest).filter(|_| !force);
    let fingerprint = index.fingerprint();
    let index_changed = previous
        .as_ref()
        .is_none_or(|record| record.fingerprint != fingerprint);

    let mut copy = Copy {
        dest,
        previous: previous.as_ref(),
        report: MirrorReport::default(),
        files: BTreeMap::new(),
    };
    for package in &index.packages {
        let package_dir = paths::join(source, &package.dir);
        let manifest_rel = format!("{}/Cargo.toml", package.dir);
        let normalized = |bytes: Vec<u8>| -> Result<Vec<u8>, String> {
            let text = String::from_utf8(bytes).map_err(|_| "not UTF-8".to_owned())?;
            normalize::normalize(
                &text,
                &package.dir,
                index.workspace_of(package),
                &|source| index.gives_games(source),
            )
            .map(String::into_bytes)
        };
        let left_out = index.left_out_of(&package.dir);
        for found in fs::walk_package(&package_dir, &left_out)? {
            let rel = format!("{}/{}", package.dir, found.rel);
            if rel == manifest_rel {
                // Normalization also depends on the index.
                copy.file(&found.path, rel, !index_changed, Some(&normalized))?;
            } else {
                copy.file(&found.path, rel, true, None)?;
            }
        }
        if !copy.files.contains_key(&manifest_rel) {
            return Err(SdkError::Message(format!(
                "{}: the SDK's package `{}` has no Cargo.toml",
                package_dir.display(),
                package.name
            )));
        }
    }
    for extra in &index.files {
        let path = paths::join(source, extra);
        if super::fs::is_dir(&path) {
            for rel in fs::all_files(&path)? {
                copy.file(
                    &paths::join(&path, &rel),
                    format!("{extra}/{rel}"),
                    true,
                    None,
                )?;
            }
        } else {
            copy.file(&path, extra.clone(), true, None)?;
        }
    }
    let Copy {
        mut report, files, ..
    } = copy;

    // What the mirror no longer has: the previous record's files, or (when
    // forced, or without a record) everything on disk.
    let stale: Vec<String> = match &previous {
        Some(record) => record
            .files
            .keys()
            .filter(|rel| !files.contains_key(*rel))
            .cloned()
            .collect(),
        None => fs::all_files(dest)?
            .into_iter()
            .filter(|rel| rel != RECORD_FILE && !files.contains_key(rel))
            .collect(),
    };
    for rel in stale {
        fs::remove_file_and_empty_parents(&paths::join(dest, &rel), dest)?;
        report.deleted += 1;
    }

    let record = MirrorRecord {
        format: MIRROR_FORMAT,
        fingerprint,
        index_key,
        index: index.clone(),
        files,
    };
    let json = serde_json::to_vec_pretty(&record).map_err(|e| e.to_string())?;
    fs::write(&dest.join(RECORD_FILE), &json)?;
    Ok(report)
}
