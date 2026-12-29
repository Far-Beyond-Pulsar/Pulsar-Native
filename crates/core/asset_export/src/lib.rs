//! Writing native assets as standard files.
//!
//! - [`Exporter`]: a plugin's format for the assets it owns, registered with
//!   [`ExporterRegistration`]. It turns one asset into the bytes of one
//!   self-contained file and says what the format could not carry
//!   ([`Exported::lost`]); it writes nothing.
//! - [`SurfaceReader`]: a plugin that owns surface assets describes one as
//!   neutral data ([`SourceSurface`], as import hands surfaces the other way),
//!   so another plugin's exporter can carry it without linking the owner.
//! - [`export_to`] writes the file in one step, and [`submit_export`] runs
//!   that as an editor task.

#![cfg_attr(test, expect(clippy::disallowed_methods))]

use std::path::{Path, PathBuf};

use editor_task_queue::{TaskDescription, TaskDuration, TaskId};
use engine_fs::virtual_fs;
use plugin_editor_api::{SourceFactors, SourceSurface};

const TASK_CATEGORY: &str = "Export";

/// What an exporter works from.
pub struct ExportRequest<'a> {
    pub project_root: &'a Path,
    /// The asset to export.
    pub source: &'a Path,
}

/// One exported file.
#[derive(Debug, Default)]
pub struct Exported {
    pub bytes: Vec<u8>,
    /// What the file does not carry of what the asset holds, one sentence
    /// each, for the user.
    pub lost: Vec<String>,
}

pub trait Exporter: Send + Sync {
    /// Stable id.
    fn id(&self) -> &'static str;
    /// The format's name as a menu shows it.
    fn format_name(&self) -> &'static str;
    /// The written file's extension (no dot, lower case).
    fn extension(&self) -> &'static str;
    /// Whether it exports assets with extension `ext` (no dot, lower case).
    fn handles(&self, ext: &str) -> bool;
    /// Convert the asset. `progress` takes a fraction and a stage.
    fn export(
        &self,
        request: &ExportRequest<'_>,
        progress: &mut dyn FnMut(f32, &str),
    ) -> Result<Exported, String>;
}

/// A plugin's exporter.
pub struct ExporterRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    pub exporter: &'static dyn Exporter,
}

impl pulsar_plugins::Contribution for ExporterRegistration {
    const CATEGORY: &'static str = "asset.exporter";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.exporter.id().to_string()
    }
}

pulsar_plugins::registration!(ExporterRegistration);

fn exporters() -> impl Iterator<Item = &'static dyn Exporter> {
    pulsar_plugins::registered::<ExporterRegistration>().map(|registration| registration.exporter)
}

fn extension_of(path: &Path) -> String {
    path.extension()
        .and_then(|ext| ext.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

/// The formats the asset at `source` exports to.
pub fn exporters_for(source: &Path) -> Vec<&'static dyn Exporter> {
    let ext = extension_of(source);
    if ext.is_empty() {
        return Vec::new();
    }
    exporters().filter(|e| e.handles(&ext)).collect()
}

/// Look an exporter up by its [`Exporter::id`].
pub fn exporter_by_id(id: &str) -> Option<&'static dyn Exporter> {
    exporters().find(|e| e.id() == id)
}

/// A surface asset as another plugin's exporter carries it.
#[derive(Debug)]
pub struct ReadSurface {
    /// The images and constants. `factors` is always set.
    pub surface: SourceSurface,
    /// The channel a lone [`Roughness`](plugin_editor_api::SourceImageRole::Roughness)
    /// image is read from (0 red, 1 green, 2 blue).
    pub roughness_channel: usize,
    /// The same for a lone metalness image.
    pub metallic_channel: usize,
    /// What the description does not carry of the asset.
    pub lost: Vec<String>,
}

/// A plugin that owns surface assets.
pub trait SurfaceReader: Send + Sync {
    fn id(&self) -> &'static str;
    /// The surface asset `asset` (as a project authors it: project-relative
    /// or built in), with `fallback` for what the asset leaves to whoever
    /// draws with it. `None` when the asset is not this reader's.
    fn read(
        &self,
        project_root: &Path,
        asset: &str,
        fallback: &SourceFactors,
    ) -> Option<Result<ReadSurface, String>>;
}

/// A plugin's surface reader.
pub struct SurfaceReaderRegistration {
    pub origin: &'static str,
    pub reader: &'static dyn SurfaceReader,
}

impl pulsar_plugins::Contribution for SurfaceReaderRegistration {
    const CATEGORY: &'static str = "asset.surface_reader";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.reader.id().to_string()
    }
}

pulsar_plugins::registration!(SurfaceReaderRegistration);

/// The first registered reader's description of `asset`; `None` when no
/// reader takes it.
pub fn read_surface(
    project_root: &Path,
    asset: &str,
    fallback: &SourceFactors,
) -> Option<Result<ReadSurface, String>> {
    pulsar_plugins::registered::<SurfaceReaderRegistration>()
        .find_map(|registration| registration.reader.read(project_root, asset, fallback))
}

/// What to do when the destination exists.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overwrite {
    Refuse,
    /// The caller has the user's say-so (a save dialog that asked).
    Replace,
}

/// Where the file goes when the user named `picked`: `picked`, with the
/// format's extension added when it lacks it. The second value says whether
/// the name changed, so a dialog's overwrite question did not cover it.
pub fn destination_for(picked: &Path, extension: &str) -> (PathBuf, bool) {
    if extension_of(picked) == extension {
        return (picked.to_path_buf(), false);
    }
    let mut name = picked.as_os_str().to_owned();
    name.push(".");
    name.push(extension);
    (PathBuf::from(name), true)
}

/// Export `source` to `destination`. The file appears complete or not at all.
/// Returns what was lost.
pub fn export_to(
    exporter: &dyn Exporter,
    project_root: &Path,
    source: &Path,
    destination: &Path,
    overwrite: Overwrite,
    progress: &mut dyn FnMut(f32, &str),
) -> Result<Vec<String>, String> {
    if destination == source {
        return Err("an export cannot replace the asset it is made from".to_string());
    }
    let refuse_existing = || {
        if overwrite == Overwrite::Refuse && !existing([destination]).is_empty() {
            return Err(format!("{} already exists", destination.display()));
        }
        Ok(())
    };
    refuse_existing()?;
    let exported = exporter.export(
        &ExportRequest {
            project_root,
            source,
        },
        progress,
    )?;
    progress(0.9, "Writing");
    write_files(&[(destination.to_path_buf(), exported.bytes)], overwrite)
        .map_err(|error| error.to_string())?;
    Ok(exported.lost)
}

/// Why [`write_files`] wrote nothing, or stopped.
#[derive(Debug, PartialEq, Eq)]
pub enum WriteError {
    /// These destinations exist and the caller has no say-so to replace them.
    /// Nothing was written.
    Exists(Vec<PathBuf>),
    Failed(String),
}

impl std::fmt::Display for WriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Exists(paths) => {
                let names: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
                write!(f, "{} already exists", names.join(", "))
            }
            Self::Failed(error) => f.write_str(error),
        }
    }
}

/// Which of `paths` are taken (or cannot be told).
fn existing<'a>(paths: impl IntoIterator<Item = &'a Path>) -> Vec<PathBuf> {
    paths
        .into_iter()
        .filter(|path| virtual_fs::exists(path).unwrap_or(true))
        .map(Path::to_path_buf)
        .collect()
}

/// Write each file so that it appears complete or not at all. With
/// [`Overwrite::Refuse`], one taken destination means none is written.
pub fn write_files(files: &[(PathBuf, Vec<u8>)], overwrite: Overwrite) -> Result<(), WriteError> {
    if overwrite == Overwrite::Refuse {
        let taken = existing(files.iter().map(|(path, _)| path.as_path()));
        if !taken.is_empty() {
            return Err(WriteError::Exists(taken));
        }
    }
    for (path, bytes) in files {
        virtual_fs::write_file_atomically(path, bytes).map_err(|error| {
            WriteError::Failed(format!("could not write {}: {error:#}", path.display()))
        })?;
    }
    Ok(())
}

/// Run [`export_to`] with the exporter `exporter_id` as an editor task, and
/// hand the outcome to `done` on the task's thread.
pub fn submit_export(
    project_root: PathBuf,
    exporter_id: &str,
    source: PathBuf,
    destination: PathBuf,
    overwrite: Overwrite,
    done: impl FnOnce(Result<Vec<String>, String>) + Send + 'static,
) -> TaskId {
    let exporter = exporter_by_id(exporter_id);
    let id = exporter_id.to_string();
    let name = source
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("asset")
        .to_string();
    let description =
        TaskDescription::new(format!("Export {name}"), TASK_CATEGORY, TaskDuration::Long);
    editor_task_queue::global().submit(description, move |task| {
        let outcome = match exporter {
            None => Err(format!("unknown exporter '{id}'")),
            Some(exporter) => export_to(
                exporter,
                &project_root,
                &source,
                &destination,
                overwrite,
                &mut |fraction, stage| task.report_progress(fraction, stage),
            ),
        };
        if let Ok(lost) = &outcome {
            for line in lost {
                tracing::warn!("not exported: {line}");
            }
        }
        let status = outcome.as_ref().map(|_| ()).map_err(Clone::clone);
        done(outcome);
        status
    })
}

#[cfg(test)]
// The fixtures are set up with `std::fs`, outside the filesystem under test.
#[allow(clippy::disallowed_methods)]
mod tests {
    use super::*;

    struct CopyExporter;

    impl Exporter for CopyExporter {
        fn id(&self) -> &'static str {
            "test.copy"
        }
        fn format_name(&self) -> &'static str {
            "Copy"
        }
        fn extension(&self) -> &'static str {
            "out"
        }
        fn handles(&self, ext: &str) -> bool {
            ext == "in"
        }
        fn export(
            &self,
            request: &ExportRequest<'_>,
            _progress: &mut dyn FnMut(f32, &str),
        ) -> Result<Exported, String> {
            let bytes = virtual_fs::read_file(request.source).map_err(|e| e.to_string())?;
            if bytes.is_empty() {
                return Err("empty".to_string());
            }
            Ok(Exported {
                bytes,
                lost: Vec::new(),
            })
        }
    }

    #[test]
    fn an_export_never_replaces_unasked_and_leaves_nothing_on_failure() {
        let dir = tempfile::tempdir().unwrap();
        let (source, out) = (dir.path().join("a.in"), dir.path().join("a.out"));
        std::fs::write(&source, b"new").unwrap();
        std::fs::write(&out, b"old").unwrap();
        let run = |overwrite| {
            export_to(
                &CopyExporter,
                dir.path(),
                &source,
                &out,
                overwrite,
                &mut |_, _| {},
            )
        };
        assert!(run(Overwrite::Refuse).is_err());
        assert_eq!(std::fs::read(&out).unwrap(), b"old");
        run(Overwrite::Replace).unwrap();
        assert_eq!(std::fs::read(&out).unwrap(), b"new");

        // A failed export touches nothing.
        std::fs::write(&source, b"").unwrap();
        assert!(run(Overwrite::Replace).is_err());
        assert_eq!(std::fs::read(&out).unwrap(), b"new");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[test]
    fn a_set_of_files_is_not_started_when_one_is_taken() {
        let dir = tempfile::tempdir().unwrap();
        let (free, taken) = (dir.path().join("a_r.png"), dir.path().join("a_g.png"));
        std::fs::write(&taken, b"old").unwrap();
        let files = [
            (free.clone(), b"r".to_vec()),
            (taken.clone(), b"g".to_vec()),
        ];
        assert_eq!(
            write_files(&files, Overwrite::Refuse),
            Err(WriteError::Exists(vec![taken.clone()]))
        );
        assert!(!free.exists());
        assert_eq!(std::fs::read(&taken).unwrap(), b"old");
        write_files(&files, Overwrite::Replace).unwrap();
        assert_eq!(std::fs::read(&taken).unwrap(), b"g");
    }

    #[test]
    fn a_missing_extension_is_added_and_reported() {
        assert_eq!(
            destination_for(Path::new("a/box.glb"), "glb"),
            (PathBuf::from("a/box.glb"), false)
        );
        assert_eq!(
            destination_for(Path::new("a/box.v2"), "glb"),
            (PathBuf::from("a/box.v2.glb"), true)
        );
    }
}
