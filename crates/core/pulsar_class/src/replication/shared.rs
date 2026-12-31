//! What is one and the same in a world that several servers share, like the
//! time of day. No server decides it alone: each goes on with it by itself,
//! tells the others what it has, and takes from them what is newer. So it is
//! known wherever something asks for it, whichever server is away.
//!
//! What is newer is for the state itself to say, by an order that is the same
//! on every server. Then all come to the same, whatever was heard first.
//!
//! Players are told of it when it is a
//! [`ReplicatedStateRegistration`](super::ReplicatedStateRegistration) too, by
//! the same name.

use pulsar_scenedb::World;

/// A state that all servers of a world share.
pub struct SharedStateRegistration {
    /// The package that submitted it (`pulsar_plugins::origin!()`): skipped
    /// while that package's plugin is disabled.
    pub origin: &'static str,
    /// What it is of, under the plugin's name: `npcs.day`.
    pub name: &'static str,
    /// The class of the component that holds it, if one does. An object made
    /// while playing for the sake of such a component stays with its server:
    /// each has its own.
    pub class: Option<&'static str>,
    /// All of the state. Asked every tick, and told when it is not what was
    /// told before: a state that always changes says something new now and
    /// then. `None`: there is nothing to tell.
    pub now: fn(&World) -> Option<Vec<u8>>,
    /// Take from what another server has what is newer than here.
    pub hear: fn(&World, &[u8]) -> Result<(), String>,
}

impl pulsar_plugins::Contribution for SharedStateRegistration {
    const CATEGORY: &'static str = "class.shared_states";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.name.to_string()
    }
}

pulsar_plugins::registration!(SharedStateRegistration);

/// Every state that the servers of a world share.
pub fn shared_states() -> impl Iterator<Item = &'static SharedStateRegistration> {
    pulsar_plugins::registered::<SharedStateRegistration>()
}
