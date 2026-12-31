//! What a declared folder is, and the tables a program registers. The folders
//! themselves are listed by the `disk_locations` crate, so that declaring one
//! does not rebuild everything that depends on this crate.

use std::sync::OnceLock;

use super::Budget;

/// What bounds a folder.
#[derive(Clone, Copy, Debug)]
pub enum Policy {
    /// Regenerable or disposable: the sweep deletes the oldest past the budget.
    Capped(Budget),
    /// The code that writes it enforces the limit named here.
    LimitedByOwner(&'static str),
    /// Its owner removes what is superseded, as `by` says. What is left is in
    /// use or may be wanted back, so the sweep only warns above `warn_bytes`.
    PrunedByOwner { by: &'static str, warn_bytes: u64 },
    /// Something the user made or may want back. Never deleted by the engine;
    /// it warns above `warn_bytes`.
    UserData { warn_bytes: u64 },
    /// Cannot grow with use, for the reason given: settings and records
    /// rewritten in place.
    DoesNotAccumulate(&'static str),
}

#[derive(Clone, Copy, Debug)]
pub struct Location {
    /// The first path component below the root.
    pub path: &'static str,
    pub policy: Policy,
}

/// The declared folders of one [`Root`](super::Root).
#[derive(Clone, Copy, Debug)]
pub struct Table {
    pub locations: &'static [Location],
    /// The locations the engine makes again when they are gone, with what each
    /// holds. Only these can be cleared by hand ([`super::clear`]), and the
    /// capped ones among them take a limit of the user's choosing
    /// ([`super::set_limit`]). Never add a folder that holds something the user
    /// made, a save, a backup or a record of what happened.
    pub rebuildable: &'static [(&'static str, &'static str)],
}

pub(super) static PROJECT: OnceLock<Table> = OnceLock::new();
pub(super) static USER: OnceLock<Table> = OnceLock::new();

/// Take up the declared folders below `<project>/.pulsar/` and the per-user
/// app data folder. A program calls `disk_locations::register` once, before
/// the first sweep; later calls change nothing. Without it nothing is declared,
/// so nothing is swept, listed or cleared.
pub fn register(project: Table, user: Table) {
    let _ = PROJECT.set(project);
    let _ = USER.set(user);
}
