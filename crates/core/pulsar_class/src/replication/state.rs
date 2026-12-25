//! What a plugin simulates for the whole level, like a fluid: no component
//! has it, and most of it changes again before every player heard of it. It is
//! told by key, and only the newest of a key counts, so a player whose
//! connection is slow is told less often and not later, and who joins late is
//! told what is there now.
//!
//! A log ([`super::log`]) is for what must be heard in full and in order.

use pulsar_scenedb::World;

/// The state one plugin tells of.
pub struct ReplicatedStateRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// What it is of, under the plugin's name: `fluids.world`.
    pub name: &'static str,
    /// Hand `say` what changed since the last call, each with its key, in at
    /// most [`super::log::MAX_PIECE`] bytes. No bytes: there is nothing with
    /// that key any more. `anew`: nobody was told anything, so all of it is
    /// new. Players have the level, so what it came with need not be said.
    ///
    /// Asked at every send while there are players. It says what players can
    /// be sent and no more, the most pressing first.
    pub news: fn(&World, anew: bool, say: &mut dyn FnMut(u64, Vec<u8>)),
    /// Take in the newest of a key on a player's machine. `false`: what takes
    /// it is not here yet, so it is asked again.
    pub hear: fn(&mut World, key: u64, piece: &[u8]) -> Result<bool, String>,
}

impl pulsar_plugins::Contribution for ReplicatedStateRegistration {
    const CATEGORY: &'static str = "class.replicated_states";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(ReplicatedStateRegistration);

/// Every state there is.
pub fn states() -> impl Iterator<Item = &'static ReplicatedStateRegistration> {
    pulsar_plugins::registered::<ReplicatedStateRegistration>()
}
