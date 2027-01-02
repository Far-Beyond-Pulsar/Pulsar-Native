//! Import jobs. Every conversion is a task in the editor task queue, so it
//! shows up (with progress, errors and cancellation) in the Tasks window.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use editor_task_queue::{TaskContext, TaskDescription, TaskDuration, TaskId};
use engine_fs::virtual_fs;
use parking_lot::Mutex;
use plugin_editor_api::SourceSurface;

use crate::db::{ImportDb, ImportOutput, ImportRecord, hash_file, relative_key};
use crate::importer::{
    Imported, ImportedPart, Importer, OptionValues, Previous, importer_by_id, importer_for,
};
use crate::model_class::Made;

const TASK_CATEGORY: &str = "Import";

/// The task series of every conversion: one runs at a time, so a bulk import
/// takes one long worker and leaves the rest to other work.
const IMPORT_SERIES: &str = "asset-import";

/// Serializes read-modify-write of the database across concurrent tasks.
static DB_LOCK: Mutex<()> = Mutex::new(());

fn with_db(project_root: &Path, edit: impl FnOnce(&mut ImportDb)) -> Result<(), String> {
    let _guard = DB_LOCK.lock();
    let (mut db, migration) = ImportDb::load_with_migration(project_root);
    edit(&mut db);
    let saved = db.save(project_root).map_err(|error| format!("{error:#}"));
    if saved.is_ok() {
        // The save carried the legacy options folded into the records; only
        // now may the legacy store drop them. This is the one place the
        // migration writes, and it holds `DB_LOCK` like every other write.
        if let Some(migration) = migration {
            migration.commit(project_root);
        }
    }
    crate::state::bump_db_revision();
    saved
}

/// Keep the records of `project_root` true after files or folders of it were
/// renamed or moved, as (where it was, where it is now), so that the next
/// import of a source writes its assets where they are by then. Reads and
/// writes the database: call it off the UI thread.
pub fn follow_moves(project_root: &Path, moves: &[(PathBuf, PathBuf)]) -> Result<(), String> {
    let moves: Vec<(String, String)> = moves
        .iter()
        .map(|(from, to)| {
            (
                relative_key(project_root, from),
                relative_key(project_root, to),
            )
        })
        .collect();
    // Most moves are of files no record names: those write nothing.
    if !ImportDb::load(project_root).follow_moves(&moves) {
        return Ok(());
    }
    with_db(project_root, |db| {
        db.follow_moves(&moves);
    })
}

/// Where importing again writes the asset of `record`, when that is not
/// `usual`: the file it recorded, which may have been renamed or moved since.
/// `None` for a source that became several files of that kind, which the
/// importer pairs up itself, for another kind of asset, and for a file that
/// another source's record names too.
fn recorded_asset(
    project_root: &Path,
    db: &ImportDb,
    record: &ImportRecord,
    importer: &dyn Importer,
    usual: &Path,
) -> Option<PathBuf> {
    let kind = usual.extension();
    let asset = project_root.join(&record.asset);
    let alone = record
        .outputs
        .iter()
        .all(|output| Path::new(&output.path).extension() != kind);
    let others = db.records.iter().filter(|r| r.source != record.source);
    let mut others = others
        .flat_map(|r| std::iter::once(&r.asset).chain(r.outputs.iter().map(|output| &output.path)));
    (record.importer == importer.id()
        && asset.extension() == kind
        && alone
        && others.all(|path| *path != record.asset)
        && virtual_fs::exists(&asset).unwrap_or(false))
    .then_some(asset)
}

/// What happens to the source file once its native asset is built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImportMode {
    /// The native asset replaces the source file, which moves to the
    /// project's trash folder ([`TRASH_DIR`]). No record is kept, so the
    /// conversion is one-way.
    ConvertInPlace,
    /// The source stays. A record ties it to the native asset, and later
    /// changes to the source are detected.
    Link,
}

/// Where convert-in-place moves replaced sources, relative to the project
/// root. Each conversion gets its own timestamped folder, with the source at
/// its project-relative path inside it, so nothing is overwritten.
pub const TRASH_DIR: &str = ".pulsar/trash";

/// Move `source` (whose record key is `key`) into the project trash. Returns
/// where it went.
fn move_to_trash(project_root: &Path, source: &Path, key: &str) -> anyhow::Result<PathBuf> {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_millis());
    let destination = project_root
        .join(TRASH_DIR)
        .join(stamp.to_string())
        .join(key);
    if let Some(parent) = destination.parent() {
        virtual_fs::create_dir_all(parent)?;
    }
    virtual_fs::rename(source, &destination)?;
    Ok(destination)
}

fn file_title(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file")
        .to_owned()
}

fn importer_of(source: &Path) -> Result<&'static dyn Importer, String> {
    source
        .extension()
        .and_then(|ext| ext.to_str())
        .and_then(importer_for)
        .ok_or_else(|| format!("{} is not an importable format", source.display()))
}

/// What to import, and how. The files share one format's options.
#[derive(Clone, Debug)]
pub struct ImportRequest {
    pub project_root: PathBuf,
    /// Project files of importable formats.
    pub sources: Vec<PathBuf>,
    pub mode: ImportMode,
    /// Option values by key, as [`Importer::serialize_options`] writes them.
    pub options: serde_json::Value,
    /// The import companions to run once each asset is written (ids from
    /// [`crate::offers_for`]).
    pub companions: Vec<String>,
}

/// How the import of one source ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportOutcome {
    pub source: PathBuf,
    pub result: Result<Written, ImportError>,
}

/// What an import made.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Written {
    /// The files written, project-relative, the main asset first.
    pub files: Vec<String>,
    /// What it did without ([`Imported::missing`]).
    pub missing: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ImportError {
    /// Stopped before it wrote anything.
    Cancelled,
    /// The importer's own message.
    Failed(String),
}

impl From<String> for ImportError {
    fn from(message: String) -> Self {
        Self::Failed(message)
    }
}

/// Says once how the import of a source ended: also when its task is dropped,
/// which is what happens to one cancelled while it is queued.
struct Report {
    source: PathBuf,
    done: Option<Arc<dyn Fn(ImportOutcome) + Send + Sync>>,
}

impl Report {
    fn send(&mut self, result: Result<Written, ImportError>) {
        if let Some(done) = self.done.take() {
            done(ImportOutcome {
                source: self.source.clone(),
                result,
            });
        }
    }
}

impl Drop for Report {
    fn drop(&mut self) {
        let error = if std::thread::panicking() {
            ImportError::Failed("the import stopped unexpectedly; its task's log says why".into())
        } else {
            ImportError::Cancelled
        };
        self.send(Err(error));
    }
}

/// Import `request`, one task per source, in the order of its sources.
/// Imports convert one at a time: a task whose turn has not come is queued,
/// and cancelling it says so at once. `done` hears how each ended, on the
/// task's thread, or on the cancelling one for a task that never ran.
pub fn submit(
    request: ImportRequest,
    done: Arc<dyn Fn(ImportOutcome) + Send + Sync>,
) -> Vec<TaskId> {
    let request = Arc::new(request);
    let verb = match request.mode {
        ImportMode::ConvertInPlace => "Convert",
        ImportMode::Link => "Import",
    };
    request
        .sources
        .iter()
        .map(|source| {
            let description = TaskDescription::new(
                format!("{verb} {}", file_title(source)),
                TASK_CATEGORY,
                TaskDuration::Long,
            );
            let request = Arc::clone(&request);
            let mut report = Report {
                source: source.clone(),
                done: Some(Arc::clone(&done)),
            };
            editor_task_queue::global().submit_in_series(IMPORT_SERIES, description, move |task| {
                let result = convert(&request, &report.source, &task);
                let status = match &result {
                    Ok(_) => Ok(()),
                    Err(ImportError::Cancelled) => Err("cancelled".into()),
                    Err(ImportError::Failed(error)) => Err(error.clone()),
                };
                report.send(result);
                status
            })
        })
        .collect()
}

/// Import one source.
fn convert(
    request: &ImportRequest,
    source: &Path,
    task: &TaskContext,
) -> Result<Written, ImportError> {
    let ImportRequest {
        project_root,
        mode,
        companions,
        ..
    } = request;
    if task.is_cancelled() {
        return Err(ImportError::Cancelled);
    }
    let key = relative_key(project_root, source);
    // Every error says which file, what went wrong and what to do about it.
    let failed =
        |problem: String, remedy: &str| ImportError::Failed(format!("{key}: {problem}. {remedy}"));
    let importer = importer_of(source).map_err(|problem| {
        failed(
            problem,
            "Convert it to a format an enabled importer reads, or enable the plugin that imports it",
        )
    })?;
    let dir = source.parent().unwrap_or(project_root);
    let usual = importer.asset_path(dir, source);

    task.report_progress(0.1, "Reading source");
    let (source_hash, source_size) = hash_file(source).map_err(|error| {
        failed(
            format!("{error:#}"),
            "Check that the file is still there and can be read, then import it again",
        )
    })?;
    // The last chance to stop: from here on, assets are written.
    if task.is_cancelled() {
        return Err(ImportError::Cancelled);
    }

    task.report_progress(0.3, "Converting");
    // What an earlier import of this source wrote, so it keeps its ids.
    let db = ImportDb::load(project_root);
    let earlier_record = db.find_source(&key).cloned();
    let earlier = earlier_record
        .as_ref()
        .map(|record| record.outputs.clone())
        .unwrap_or_default();
    let asset = earlier_record
        .as_ref()
        .and_then(|record| recorded_asset(project_root, &db, record, importer, &usual))
        .unwrap_or(usual);
    let ext = source.extension().and_then(|e| e.to_str()).unwrap_or("");
    let mut options = importer.stored_options(&asset, ext, Some(&request.options));
    importer.settle_options(&mut options, &asset, earlier_record.as_ref());
    let previous = Previous {
        project_root,
        outputs: &earlier,
    };
    let mut imported = importer
        .import(source, &asset, &options, &previous)
        .map_err(|problem| {
            let remedy = importer.remedy(&problem).unwrap_or_else(|| {
                "Export it again from the program that made it, then import the new file".into()
            });
            failed(problem, &remedy)
        })?;
    let stored_options = importer.serialize_options(&options);
    run_companions(
        project_root,
        importer,
        source,
        companions,
        &mut imported,
        task,
    );
    write_model_class(project_root, source, companions, &earlier, &mut imported);

    task.report_progress(0.9, "Recording");
    let files = files_written(project_root, &imported);
    let missing = std::mem::take(&mut imported.missing);
    match mode {
        ImportMode::Link => with_db(project_root, |db| {
            db.upsert(ImportRecord {
                source: key.clone(),
                source_hash,
                source_size,
                asset: relative_key(project_root, &imported.asset),
                importer: importer.id().to_owned(),
                options: Some(stored_options),
                outputs: imported.outputs,
                companions: companions.to_vec(),
            })
        })
        .map_err(|problem| {
            failed(
                problem,
                "The asset is written but not recorded: check that .pulsar/ can be written, \
                 then import it again",
            )
        })?,
        ImportMode::ConvertInPlace => {
            // The asset is written; only now is the source expendable. It goes
            // to the trash rather than away. The conversion has succeeded
            // either way, so a failed move is a warning, not a failed task.
            match move_to_trash(project_root, source, &key) {
                Ok(trashed) => {
                    tracing::info!(
                        "converted {}; source moved to {}",
                        source.display(),
                        trashed.display()
                    );
                }
                Err(error) => {
                    tracing::warn!(
                        "converted {}, but could not move it to the trash: {error:#}",
                        source.display()
                    );
                    task.report_progress(0.95, "Converted; source left in place");
                }
            }
            with_db(project_root, |db| db.remove_source(&key)).map_err(|problem| {
                failed(
                    problem,
                    "The asset is written, but the link to the source is not removed: check \
                     that .pulsar/ can be written",
                )
            })?
        }
    }
    say_missing(source, &missing, task);
    Ok(Written { files, missing })
}

/// Leave in the log and in the Tasks window what the import of `source` did
/// without.
fn say_missing(source: &Path, missing: &[String], task: &TaskContext) {
    if missing.is_empty() {
        return;
    }
    let list = missing.join("; ");
    tracing::warn!("{} is imported without: {list}", source.display());
    task.report_progress(1.0, format!("Imported without: {list}"));
}

/// The files of an import, project-relative, the main asset first.
fn files_written(project_root: &Path, imported: &Imported) -> Vec<String> {
    let mut files = vec![relative_key(project_root, &imported.asset)];
    let parts = imported.parts.iter();
    let others = parts
        .map(|part| relative_key(project_root, &part.asset))
        .chain(imported.outputs.iter().map(|output| output.path.clone()));
    for file in others {
        if !files.contains(&file) {
            files.push(file);
        }
    }
    files
}

/// Run the import companions the user accepted, now that the native asset
/// exists. Their outputs join the import's, and the surfaces they made
/// something for get it as the native asset's default where it has none. A
/// companion failing never fails the import.
fn run_companions(
    project_root: &Path,
    importer: &dyn Importer,
    source: &Path,
    companions: &[String],
    imported: &mut Imported,
    task: &TaskContext,
) {
    if companions.is_empty() {
        return;
    }
    task.report_progress(0.7, "Running import companions");
    // Companions run once, over the source's surfaces: a surface several
    // meshes use gets one output, which each of them is assigned.
    let (outputs, assignments) = crate::companion::run_companions(
        companions,
        project_root,
        source,
        &imported.asset,
        &used_surfaces(imported),
        &mut imported.missing,
    );
    let assigned: Vec<(&Path, Vec<(u32, String)>)> = if imported.parts.is_empty() {
        vec![(&imported.asset, assignments)]
    } else {
        imported
            .parts
            .iter()
            .map(|part| (part.asset.as_path(), part_assignments(part, &assignments)))
            .collect()
    };
    if outputs.is_empty() {
        // Not an error, but the user asked for something and should see it
        // did not happen.
        let found: usize = imported.surfaces.iter().map(|s| s.images.len()).sum();
        task.report_progress(
            0.8,
            format!(
                "Import companions made nothing ({} surface(s), {found} matching image(s))",
                imported.surfaces.len()
            ),
        );
    }
    for output in outputs {
        if !imported.outputs.iter().any(|o| o.path == output.path) {
            imported.outputs.push(output);
        }
    }
    for (asset, assignments) in assigned {
        if let Err(error) = importer.assign_default_materials(asset, &assignments) {
            tracing::warn!(
                "could not assign companion outputs to {}: {error}",
                asset.display()
            );
        }
    }
}

/// Write the class that places the model with what the companions made of its
/// lamps ([`crate::model_class`]). Failing never fails the import.
fn write_model_class(
    project_root: &Path,
    source: &Path,
    companions: &[String],
    previous: &[ImportOutput],
    imported: &mut Imported,
) {
    let mut made = vec![Made {
        maker: String::new(),
        components: std::mem::take(&mut imported.model),
    }];
    made.extend(crate::companion::components_of(companions, &imported.lamps));
    match crate::model_class::write(project_root, source, &imported.asset, previous, made) {
        Ok(class) => imported.outputs.extend(class),
        Err(error) => {
            tracing::warn!("the class of {} is not written: {error}", source.display());
            // Still this source's: the next import looks for it.
            imported.outputs.extend(
                previous
                    .iter()
                    .filter(|output| output.kind == crate::model_class::OUTPUT_KIND)
                    .cloned(),
            );
        }
    }
}

/// The surfaces something draws: all of them for a single mesh, those some
/// part's slot names otherwise.
fn used_surfaces(imported: &Imported) -> Vec<SourceSurface> {
    imported
        .surfaces
        .iter()
        .filter(|surface| {
            imported.parts.is_empty()
                || imported
                    .parts
                    .iter()
                    .any(|part| part.slots.contains(&Some(surface.slot)))
        })
        .cloned()
        .collect()
}

/// The `(source surface, output)` assignments as `part`'s own slots take them.
fn part_assignments(part: &ImportedPart, assignments: &[(u32, String)]) -> Vec<(u32, String)> {
    part.slots
        .iter()
        .enumerate()
        .filter_map(|(slot, surface)| {
            let (_, output) = assignments.iter().find(|(s, _)| Some(*s) == *surface)?;
            Some((slot as u32, output.clone()))
        })
        .collect()
}

/// [`submit`] for a caller that has decoded options and does not need to hear
/// how it ended.
pub fn submit_import(
    project_root: PathBuf,
    sources: Vec<PathBuf>,
    mode: ImportMode,
    options: Arc<Mutex<OptionValues>>,
) -> Vec<TaskId> {
    submit_import_with_companions(project_root, sources, mode, options, Vec::new())
}

/// [`submit_import`], also running `companions`.
pub fn submit_import_with_companions(
    project_root: PathBuf,
    sources: Vec<PathBuf>,
    mode: ImportMode,
    options: Arc<Mutex<OptionValues>>,
    companions: Vec<String>,
) -> Vec<TaskId> {
    let importer = sources.first().and_then(|source| importer_of(source).ok());
    let options = importer.map_or(serde_json::Value::Null, |importer| {
        importer.serialize_options(&options.lock())
    });
    submit(
        ImportRequest {
            project_root,
            sources,
            mode,
            options,
            companions,
        },
        Arc::new(|_| {}),
    )
}

/// Scan `project_root` for importable sources as a task, so it shows in the
/// Tasks window, and hand the report to `done` on the task's thread.
pub fn submit_scan(
    project_root: PathBuf,
    done: impl FnOnce(crate::ScanReport) + Send + 'static,
) -> TaskId {
    let description = TaskDescription::new("Scan for imports", TASK_CATEGORY, TaskDuration::Short);
    editor_task_queue::global().submit(description, move |task| {
        task.report_progress(0.0, "Scanning project");
        done(crate::scan_project(&project_root));
        Ok(())
    })
}

/// Reimport the linked source `source` (a record key) with the options its
/// last import used. `None` if the source has no record.
pub fn submit_reimport(project_root: PathBuf, source: &str) -> Option<TaskId> {
    let record = ImportDb::load(&project_root).find_source(source).cloned()?;
    let description = TaskDescription::new(
        format!("Reimport {}", file_title(Path::new(&record.source))),
        TASK_CATEGORY,
        TaskDuration::Long,
    );
    Some(
        editor_task_queue::global().submit_in_series(IMPORT_SERIES, description, move |task| {
            let importer = importer_by_id(&record.importer)
                .ok_or_else(|| format!("unknown importer '{}'", record.importer))?;
            let source = project_root.join(&record.source);
            let asset = project_root.join(&record.asset);
            let ext = source.extension().and_then(|e| e.to_str()).unwrap_or("");

            task.report_progress(0.1, "Reading source");
            let (source_hash, source_size) =
                hash_file(&source).map_err(|error| format!("{error:#}"))?;
            if task.is_cancelled() {
                return Err("cancelled".into());
            }
            task.report_progress(0.3, "Converting");
            let mut options = importer.stored_options(&asset, ext, record.options.as_ref());
            importer.settle_options(&mut options, &asset, Some(&record));
            let mut imported = importer.import(
                &source,
                &asset,
                &options,
                &Previous {
                    project_root: &project_root,
                    outputs: &record.outputs,
                },
            )?;
            run_companions(
                &project_root,
                importer,
                &source,
                &record.companions,
                &mut imported,
                &task,
            );
            write_model_class(
                &project_root,
                &source,
                &record.companions,
                &record.outputs,
                &mut imported,
            );
            task.report_progress(0.9, "Recording");
            with_db(&project_root, |db| {
                db.upsert(ImportRecord {
                    source_hash,
                    source_size,
                    asset: relative_key(&project_root, &imported.asset),
                    options: Some(importer.serialize_options(&options)),
                    outputs: imported.outputs,
                    ..record
                })
            })?;
            say_missing(&source, &imported.missing, &task);
            Ok(())
        }),
    )
}

/// Remember that the user declined to import `sources`, so scans stop
/// offering them.
pub fn ignore_sources(project_root: &Path, sources: &[PathBuf]) -> Result<(), String> {
    with_db(project_root, |db| {
        for source in sources {
            db.ignore(&relative_key(project_root, source));
        }
    })
}

/// Drop the link between the source `source` (a record key) and its native
/// asset. Both files stay; the source is no longer checked for changes, and
/// scans offer it for import again.
pub fn unlink_source(project_root: &Path, source: &str) -> Result<(), String> {
    with_db(project_root, |db| db.remove_source(source))
}

/// Forget that the user declined to import `sources`, so scans and the
/// content drawer offer them again.
pub fn unignore_sources(project_root: &Path, sources: &[PathBuf]) -> Result<(), String> {
    with_db(project_root, |db| {
        for source in sources {
            db.unignore(&relative_key(project_root, source));
        }
    })
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    fn request(root: &Path, names: &[&str]) -> ImportRequest {
        ImportRequest {
            project_root: root.to_path_buf(),
            sources: names.iter().map(|name| root.join(name)).collect(),
            mode: ImportMode::Link,
            options: serde_json::Value::Null,
            companions: Vec::new(),
        }
    }

    #[test]
    fn every_source_says_how_it_ended_and_a_failure_stops_no_other() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("a.fbx"), b"a").unwrap();
        std::fs::write(root.join("c.fbx"), b"c").unwrap();
        let (tx, rx) = mpsc::channel();
        let tasks = submit(
            request(root, &["a.fbx", "missing.fbx", "c.fbx"]),
            Arc::new(move |outcome| tx.send(outcome).unwrap()),
        );
        assert_eq!(tasks.len(), 3);
        let mut outcomes: Vec<_> = (0..3)
            .map(|_| rx.recv_timeout(Duration::from_secs(30)).unwrap())
            .collect();
        outcomes.sort_by(|a, b| a.source.cmp(&b.source));
        let whole = |file: &str| {
            Ok(Written {
                files: vec![file.to_owned()],
                missing: Vec::new(),
            })
        };
        assert_eq!(outcomes[0].result, whole("a.mesh"));
        assert_eq!(outcomes[1].result, whole("c.mesh"));
        let Err(ImportError::Failed(error)) = &outcomes[2].result else {
            panic!("{:?}", outcomes[2].result);
        };
        assert!(error.starts_with("missing.fbx: "), "{error}");
        assert!(error.contains("still there"), "{error}");
        assert_eq!(ImportDb::load(root).records.len(), 2);
    }

    #[test]
    fn an_import_waiting_for_its_turn_is_queued_and_cancels_at_once() {
        let queue = editor_task_queue::global();
        let (release, held) = mpsc::channel::<()>();
        queue.submit_in_series(
            IMPORT_SERIES,
            TaskDescription::new("Hold the turn", TASK_CATEGORY, TaskDuration::Long),
            move |_| {
                let _ = held.recv_timeout(Duration::from_secs(30));
                Ok(())
            },
        );
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::channel();
        let tasks = submit(
            request(dir.path(), &["a.fbx"]),
            Arc::new(move |outcome| tx.send(outcome).unwrap()),
        );
        assert!(queue.cancel(tasks[0]));
        let outcome: ImportOutcome = rx.try_recv().expect("said before its turn");
        assert_eq!(outcome.result, Err(ImportError::Cancelled));
        release.send(()).unwrap();
    }

    #[test]
    fn a_file_nothing_imports_says_which_and_what_to_do() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("notes.xyz"), b"n").unwrap();
        let (tx, rx) = mpsc::channel();
        submit(
            request(dir.path(), &["notes.xyz"]),
            Arc::new(move |outcome| tx.send(outcome).unwrap()),
        );
        let outcome: ImportOutcome = rx.recv_timeout(Duration::from_secs(30)).unwrap();
        let Err(ImportError::Failed(error)) = outcome.result else {
            panic!("{:?}", outcome.result);
        };
        assert!(error.starts_with("notes.xyz: "), "{error}");
        assert!(error.contains("enable the plugin"), "{error}");
    }

    #[test]
    fn a_conversion_that_cannot_be_recorded_says_which_file_and_why() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("a.fbx"), b"a").unwrap();
        // A file where the database's folder goes.
        std::fs::write(root.join(".pulsar"), b"").unwrap();
        let (tx, rx) = mpsc::channel();
        let mut request = request(root, &["a.fbx"]);
        request.mode = ImportMode::ConvertInPlace;
        submit(request, Arc::new(move |outcome| tx.send(outcome).unwrap()));
        let outcome: ImportOutcome = rx.recv_timeout(Duration::from_secs(30)).unwrap();
        let Err(ImportError::Failed(error)) = outcome.result else {
            panic!("{:?}", outcome.result);
        };
        assert!(error.starts_with("a.fbx: "), "{error}");
        assert!(error.contains(".pulsar"), "{error}");
        assert!(error.contains("os error"), "{error}");
    }

    /// Import `name` of `root` and wait for it; the files it wrote.
    fn import(root: &Path, name: &str) -> Vec<String> {
        let (tx, rx) = mpsc::channel();
        submit(
            request(root, &[name]),
            Arc::new(move |outcome| tx.send(outcome).unwrap()),
        );
        let outcome: ImportOutcome = rx.recv_timeout(Duration::from_secs(30)).unwrap();
        outcome.result.unwrap().files
    }

    /// Move `from` to `to`, as the Files drawer does.
    fn rename(root: &Path, from: &str, to: &str) {
        let (from, to) = (root.join(from), root.join(to));
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::rename(&from, &to).unwrap();
        follow_moves(root, &[(from, to)]).unwrap();
    }

    #[test]
    fn importing_again_updates_a_renamed_or_moved_asset_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("a.fbx"), b"a").unwrap();
        assert_eq!(import(root, "a.fbx"), ["a.mesh"]);

        rename(root, "a.mesh", "props/Door.mesh");
        std::fs::write(root.join("props/Door.mesh"), b"old").unwrap();
        assert_eq!(import(root, "a.fbx"), ["props/Door.mesh"]);
        assert_ne!(std::fs::read(root.join("props/Door.mesh")).unwrap(), b"old");
        assert!(!root.join("a.mesh").exists());

        // The source itself, and then the folder both are in.
        rename(root, "a.fbx", "props/b.fbx");
        assert_eq!(import(root, "props/b.fbx"), ["props/Door.mesh"]);
        rename(root, "props", "kit");
        assert_eq!(import(root, "kit/b.fbx"), ["kit/Door.mesh"]);
        assert!(!root.join("kit/b.mesh").exists());
        let records = ImportDb::load(root).records;
        assert_eq!(records.len(), 1, "{records:?}");
    }

    #[test]
    fn a_deleted_asset_is_made_again_under_its_usual_name() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("a.fbx"), b"a").unwrap();
        import(root, "a.fbx");
        // Renamed outside the editor: the record is not told.
        std::fs::rename(root.join("a.mesh"), root.join("b.mesh")).unwrap();
        assert_eq!(import(root, "a.fbx"), ["a.mesh"]);
    }

    #[test]
    fn a_task_dropped_before_it_ran_reports_a_cancelled_import() {
        let (tx, rx) = mpsc::channel();
        drop(Report {
            source: "a.fbx".into(),
            done: Some(Arc::new(move |outcome| tx.send(outcome).unwrap())),
        });
        let outcome: ImportOutcome = rx.try_recv().unwrap();
        assert_eq!(outcome.result, Err(ImportError::Cancelled));
        assert!(rx.try_recv().is_err(), "it is said once");
    }
}
