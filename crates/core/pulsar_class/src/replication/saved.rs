//! A log ([`super::ReplicatedLogRegistration`]) as it is saved: apart from the
//! rest of its component, so writing down what is new costs what is new, and
//! not what the log has grown to.
//!
//! It is optional: the log of a class without a [`SavedLogRegistration`] is
//! saved with its component, as every field is.
//!
//! These functions work on a component's value, not on a world: a save is
//! written by a thread that has none. How the entries are laid out on disk is
//! `pulsar_game::save`'s.

use std::any::Any;
use std::sync::Arc;

use serde_json::Value;

use super::log::{Entries, Heads};

/// How to take the entries out of a component's value, and put them back.
///
/// Whatever a value holds is in exactly one of the two: an entry that
/// [`heads`](Self::heads) counts is handed out by [`since`](Self::since), and
/// everything else is in [`rest`](Self::rest).
pub struct SavedLogRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// The class of the component.
    pub class: &'static str,
    /// The field of its data that the log is in. A save always has it, without
    /// the entries, so they go to those they were written after, whatever a
    /// newer level has there.
    pub field: &'static str,
    /// How many entries of each author the value has. Entries are only added
    /// while a world is played: a log that has at least as many of each as
    /// before begins with those it had.
    pub heads: fn(&dyn Any) -> Arc<Heads>,
    /// What the whole log has come to, with what the level brought: values that
    /// have the same are the same log.
    pub digest: fn(&dyn Any) -> u64,
    /// The value without the entries that are counted, for as little as it takes
    /// to copy what stays. `None`: it is not of the class.
    pub rest: fn(&dyn Any) -> Option<Box<dyn Any + Send + Sync>>,
    /// Hand `say` what a copy with `from` lacks, each author's entries in order,
    /// in pieces of at most [`super::MAX_PIECE`] bytes. What is new is found
    /// without going through the rest.
    pub since: fn(&dyn Any, from: &Heads, say: &mut dyn FnMut(Entries)),
    /// What the log comes to ([`digest`](Self::digest)) that has all entries and,
    /// for the rest, what is saved in [`field`](Self::field): whether a save is
    /// whole is known before anything of it is loaded.
    pub check: fn(&Value, &[Entries]) -> Result<u64, String>,
    /// Put all entries into a value that [`rest`](Self::rest) made.
    pub join: fn(&mut dyn Any, &[Entries]) -> Result<(), String>,
}

impl pulsar_plugins::Contribution for SavedLogRegistration {
    const CATEGORY: &'static str = "class.saved_logs";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.class.to_string()
    }
}

pulsar_plugins::registration!(SavedLogRegistration);

/// How the log of `class` is saved apart from it, if it is.
pub fn saved_log(class: &str) -> Option<&'static SavedLogRegistration> {
    pulsar_plugins::registered::<SavedLogRegistration>().find(|log| log.class == class)
}
