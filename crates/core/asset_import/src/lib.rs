//! Source-asset import pipeline.
//!
//! A project may hold raw source files (an FBX, an OBJ) next to the native
//! assets built from them. This crate decides what to do with them:
//!
//! - [`scan`] finds importable sources the project has no record of, and linked
//!   sources whose file changed since they were imported.
//! - [`db`] is the import database (`.pulsar/import_db.json`): for each *linked*
//!   source, its path, content hash and the native asset it produced.
//! - [`importer`] is the per-format conversion, selected by extension: each
//!   format's importer is a plugin's registration (the meshes' models).
//! - [`model_class`] is the class written for a model whose source has lamps.
//! - [`options`] are the import options an importer offers a configurator.
//! - [`presets`] are import settings kept for the next time.
//! - [`service`] runs conversions as tasks in the editor task queue, in one of
//!   two modes: [`service::ImportMode::ConvertInPlace`] (the source is replaced
//!   by the native asset and no record is kept) or [`service::ImportMode::Link`]
//!   (the source stays, a record is added, and later edits to it are detected).
//! - [`state`] is each file's relation to the database (linked, out of date,
//!   ignored, …), for UI that offers import actions per file.

#![cfg_attr(test, expect(clippy::disallowed_methods))]

pub mod companion;
pub mod db;
pub mod importer;
pub mod model_class;
pub mod options;
pub mod presets;
pub mod scan;
pub mod service;
pub mod state;

pub use companion::{nearby_images, offers_for, CompanionOffer, ImportCompanionRegistration};
pub use db::{ImportDb, ImportOutput, ImportRecord, LinkStatus};
pub use importer::{
    importer_by_id, importer_for, replaced_file, Imported, ImportedPart, Importer,
    ImporterRegistration, OptionValues, Previous,
};
pub use options::{Choice, FieldKind, ImportField, OptionsSchema};
pub use presets::{FormatPresets, ImportPresets, ImportSettings};
pub use scan::{affects_scan, scan_project, still_unlinked, OfferedOnce, ScanReport};
pub use service::{
    ignore_sources, submit, submit_import, submit_import_with_companions, submit_reimport,
    submit_scan, unignore_sources, unlink_source, ImportError, ImportMode, ImportOutcome,
    ImportRequest, Written, STAGE_WAITING, TRASH_DIR,
};
pub use state::{db_revision, import_states, is_importable, FileImportState};
