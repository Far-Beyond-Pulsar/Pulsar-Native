//! Sync: bring a project's generated files up to date with its inputs and
//! the engine. The one entry point every caller uses (the editor when a
//! project opens or its inputs change, Build, Play, Package, the command
//! line). Cheap when nothing changed: the SDK mirror compares stamps, the
//! generated files are rendered in memory and only differing ones are
//! written.
//!
//! Order: everything that can refuse the sync (the descriptor, the scripts
//! crates, a file the generator did not write) is checked before anything
//! is written. Then the SDK mirror (what the Cargo files point at), the
//! generated files, the lockfile and `.gitignore`, and the generation record
//! last, so an interrupted sync is redone by the next.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Mutex;

use engine_fs::virtual_fs;

use crate::apply::{self, ApplyReport, GenerationRecord, RECORD_FORMAT};
use crate::descriptor::ProjectDescriptor;
use crate::error::SyncError;
use crate::local_plugins::TrustStore;
use crate::model::ProjectModel;
use crate::package_plugins::LeftOut;
use crate::paths;
use crate::render;
use crate::sdk::{mirror, EngineSdk, MirrorRecord, MirrorReport};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncOptions {
    /// Compare every SDK file's content instead of trusting the mirror's
    /// record (and remove anything else under `.pulsar/sdk/`), and seed the
    /// lockfile again.
    pub force: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SyncReport {
    /// The game crate's package name.
    pub package: String,
    /// The game executable's target name.
    pub bin: String,
    /// The Play-In-Editor library's target name.
    pub lib: String,
    /// The package that builds it.
    pub play_package: String,
    pub files: ApplyReport,
    pub sdk: MirrorReport,
    pub lock_seeded: bool,
    pub gitignore_updated: bool,
    /// What is wrong but does not stop the game building.
    pub problems: Vec<String>,
    /// The ones among `problems` that a game must not be built with
    /// ([`Self::ready_to_build`]).
    pub missing_plugins: Vec<String>,
    /// Packages whose plugins were left out because what they resolve to is
    /// not what was allowed.
    pub packages_not_allowed: Vec<String>,
    /// What was changed in a project of the previous build system.
    pub migrated: Vec<String>,
}

impl SyncReport {
    /// This report, or an error when the game needs a plugin that is absent or
    /// does not fit. Everything that builds a game asks this: without the
    /// plugin, its components would be missing from the levels that use them.
    /// Generating the files succeeds either way, so that the project can still
    /// be opened and repaired.
    pub fn ready_to_build(self) -> Result<Self, SyncError> {
        if self.missing_plugins.is_empty() {
            Ok(self)
        } else {
            Err(SyncError::MissingPlugins(self.missing_plugins))
        }
    }

    /// Whether the sync changed anything a build reads.
    pub fn changed(&self) -> bool {
        !self.files.written.is_empty()
            || !self.files.deleted.is_empty()
            || self.sdk.written > 0
            || self.sdk.deleted > 0
            || self.lock_seeded
    }
}

/// Sync the project at `project_root` against the running engine's SDK.
pub fn sync(project_root: &Path) -> Result<SyncReport, SyncError> {
    let sdk = EngineSdk::locate().map_err(SyncError::Sdk)?;
    sync_with(project_root, &sdk, SyncOptions::default())
}

/// Sync the project at `project_root` against `sdk`.
pub fn sync_with(
    project_root: &Path,
    sdk: &EngineSdk,
    options: SyncOptions,
) -> Result<SyncReport, SyncError> {
    sync_trusting(project_root, sdk, options, &TrustStore::user())
}

/// [`sync_with`], taking which projects' own plugins are allowed from `trust`
/// instead of the user's list.
pub fn sync_trusting(
    project_root: &Path,
    sdk: &EngineSdk,
    options: SyncOptions,
    trust: &TrustStore,
) -> Result<SyncReport, SyncError> {
    // Two syncs of one process never interleave (the watcher and Play can
    // ask at once); each is atomic per file for anything else reading.
    static SYNC: Mutex<()> = Mutex::new(());
    let _guard = SYNC.lock().unwrap_or_else(|poison| poison.into_inner());

    let migrated = crate::legacy::migrate(project_root)?;
    for note in &migrated {
        tracing::info!(project = %project_root.display(), "{note}");
    }
    let descriptor = ProjectDescriptor::read(project_root)?;

    let mirror_dir = paths::join(project_root, paths::SDK_DIR);
    let cached = MirrorRecord::read(&mirror_dir);
    let (index, index_key) = sdk.index(cached.as_ref()).map_err(SyncError::Sdk)?;

    // Everything that can refuse the sync is checked before anything is
    // written.
    let mut model = ProjectModel::resolve(project_root, &descriptor, &index, trust)?;
    let mut files = render::render(&model, &index)?;
    let mut previous = GenerationRecord::read(project_root)?;
    // A toolchain file the user put in place of the generated one is theirs:
    // forgotten here, so that it is neither replaced nor deleted.
    if crate::toolchain::is_users_file(project_root) {
        if let Some(previous) = &mut previous {
            previous.files.remove(paths::TOOLCHAIN);
        }
    }
    apply::plan(project_root, &files, previous.as_ref())?;

    let sdk_report = mirror::mirror(sdk.root(), &index, index_key, &mirror_dir, options.force)
        .map_err(SyncError::Sdk)?;

    let fingerprint = index.fingerprint();
    let lock_path = paths::join(project_root, paths::LOCKFILE);
    let mut lock_seeded = options.force
        || !virtual_fs::is_file(&lock_path)
        || previous.as_ref().is_none_or(|r| r.engine != fingerprint);
    let existing = virtual_fs::read_to_string(&lock_path).ok();
    let mut seeded = lock_seeded
        .then(|| render::lock::seed(&index.lock, existing.as_deref()))
        .transpose()
        .map_err(SyncError::Sdk)?;

    // A permission is for the crates it listed. A package that would now
    // bring in another is generated out before anything names it. Leaving one
    // out changes what the rest resolves to, so this repeats until all pass.
    let mut left_out = BTreeMap::new();
    while !model.packages_used.is_empty() {
        let current = seeded
            .as_deref()
            .or(existing.as_deref())
            .unwrap_or_default();
        let refused = match crate::package_plugins::resolve_generated(
            project_root,
            trust,
            &files,
            &model.packages_used,
            current,
            &index.lock,
        ) {
            Ok((metadata, lock)) => {
                let refused = crate::package_plugins::not_as_allowed(
                    trust,
                    &model.packages_used,
                    &metadata,
                    &lock,
                    &index.lock,
                );
                if refused.is_empty() {
                    // The build gets exactly the versions that were checked.
                    let differs = existing.as_deref() != Some(lock.as_str());
                    lock_seeded |= differs;
                    seeded = differs.then_some(lock);
                    break;
                }
                refused
            }
            Err(error) => model
                .packages_used
                .iter()
                .map(|(id, package)| {
                    let left = LeftOut {
                        sha256: package.sha256.clone(),
                        crates: None,
                        why: crate::package_plugins::not_checked(id, &error),
                    };
                    (id.clone(), left)
                })
                .collect(),
        };
        left_out.extend(refused);
        let without: BTreeSet<String> = left_out.keys().cloned().collect();
        model = ProjectModel::resolve_without(project_root, &descriptor, &index, trust, &without)?;
        files = render::render(&model, &index)?;
    }
    model
        .problems
        .extend(left_out.values().map(|left| left.why.clone()));
    let packages_not_allowed: Vec<String> = left_out.keys().cloned().collect();

    let (report, hashes) = apply::plan(project_root, &files, previous.as_ref())?.commit()?;
    if let Some(lock) = &seeded {
        apply::write(&lock_path, lock.as_bytes())?;
    }

    let gitignore_updated = ensure_ignored(project_root)?;

    GenerationRecord {
        format: RECORD_FORMAT,
        engine: fingerprint,
        files: hashes,
        left_out,
    }
    .write(project_root)?;

    for problem in &model.problems {
        tracing::warn!(project = %project_root.display(), "{problem}");
    }
    for drifted in &report.drifted {
        tracing::warn!(
            project = %project_root.display(),
            "{drifted} was edited by hand and has been regenerated: generated files are \
             rewritten on every sync (see Pulsar.toml and the scripts crates)"
        );
    }

    Ok(SyncReport {
        play_package: model.play_package(),
        package: model.package,
        bin: model.bin,
        lib: model.lib,
        files: report,
        sdk: sdk_report,
        lock_seeded,
        gitignore_updated,
        problems: model.problems,
        missing_plugins: model.missing_plugins,
        packages_not_allowed,
        migrated,
    })
}

/// Add the lines of [`paths::IGNORED`] the project's `.gitignore` lacks.
/// The file is otherwise the user's.
fn ensure_ignored(project_root: &Path) -> Result<bool, SyncError> {
    let path = paths::join(project_root, paths::GITIGNORE);
    let existing = if virtual_fs::is_file(&path) {
        virtual_fs::read_to_string(&path).map_err(|e| SyncError::io(&path, e))?
    } else {
        String::new()
    };
    let present: Vec<&str> = existing.lines().map(str::trim).collect();
    let missing: Vec<&str> = paths::IGNORED
        .iter()
        .copied()
        .filter(|line| {
            let bare = line.trim_end_matches('/');
            !present.iter().any(|p| *p == *line || *p == bare)
        })
        .collect();
    if missing.is_empty() {
        return Ok(false);
    }
    let mut text = existing;
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    if !text.is_empty() {
        text.push('\n');
    }
    text.push_str("# Pulsar: build output and files each machine regenerates\n");
    for line in missing {
        text.push_str(line);
        text.push('\n');
    }
    apply::write(&path, text.as_bytes())?;
    Ok(true)
}
