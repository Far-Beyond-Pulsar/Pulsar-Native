//! Findings: what the editor's Problems panel lists besides code
//! diagnostics. A finding is one actionable fact about the project, the
//! scene, the renderer or the editor (a budget that is full, a missing
//! import, a plugin whose contract is unmet, a stalled task), with where it
//! is and what the person can do about it.
//!
//! Sources publish their **complete** set under their own name
//! ([`publish`]); publishing an empty set removes the source. The panel
//! reads [`snapshot`] when [`generation`] moves. Anything can publish: the
//! editor's collectors (which wait for the engine's change announcements) and
//! plugins, through a [`FindingSource`] registration the collector runs,
//! while the plugin is enabled, when the source announces a change. The store names no plugin and no kind.
//!
//! A finding's texts are English. One that carries a [`Message`] for them is
//! shown in the editor's language where its publisher registered a
//! [`FindingTranslator`] ([`Finding::shown_title`]).

mod message;
mod model;
mod source;
mod store;

pub use message::{Message, Value};
pub use model::{
    Action, Callback, Category, Finding, FindingAction, Location, SettingsWindow, Severity,
};
pub use source::{
    FindingSource, FindingTranslator, collect_registered, registered_recheck, subscribe_registered,
};
pub use store::{Published, generation, publish, snapshot};
