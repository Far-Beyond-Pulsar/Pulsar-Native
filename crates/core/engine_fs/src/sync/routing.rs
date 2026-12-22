//! Who a change travels to. The protocol and the version model know nothing of
//! the shape of the session; only this does.

/// A link to another participant, numbered by the caller.
pub type PeerId = u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Peer {
    pub id: PeerId,
    pub authority: bool,
}

pub trait Routing: Send {
    /// The peers to send a version to: one made here (`from` is `None`) or one
    /// received from `from`.
    fn recipients(&self, from: Option<PeerId>, peers: &[Peer]) -> Vec<PeerId>;
}

/// Everything goes through the authority, which forwards it.
pub struct ThroughAuthority {
    pub is_authority: bool,
}

impl Routing for ThroughAuthority {
    fn recipients(&self, from: Option<PeerId>, peers: &[Peer]) -> Vec<PeerId> {
        peers
            .iter()
            .filter(|p| Some(p.id) != from)
            .filter(|p| self.is_authority || (from.is_none() && p.authority))
            .map(|p| p.id)
            .collect()
    }
}
