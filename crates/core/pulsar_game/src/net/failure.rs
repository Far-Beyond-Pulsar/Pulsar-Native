//! What kind of thing went wrong with a session, beside the words for the
//! player. A game can react to the kind: ask for the password again, offer
//! another server or tell the player to update.
//!
//! No kind and no message holds a password.

/// See the module doc.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FailureKind {
    /// A session is running already.
    Busy,
    /// The address is none, or nothing is found for it.
    Address,
    /// This machine could not open what the session needs.
    Setup,
    /// The server did not answer: it is not there, not reachable, or the
    /// password is not its one. They look the same from here, so that a
    /// stranger learns nothing.
    NoAnswer,
    /// The server answered before and does not any more.
    Lost,
    /// The server ended the session.
    Closed,
    /// The server runs another version of the game.
    Version,
    /// The server is full.
    Full,
    /// The server does not let this player play: refused, removed, or one
    /// too many from their address.
    TurnedAway,
    /// Who plays could not be shown.
    Identity,
    /// The session service could not bring them to the server.
    Service,
}

impl FailureKind {
    /// The word scripts get.
    pub fn word(self) -> &'static str {
        match self {
            Self::Busy => "busy",
            Self::Address => "address",
            Self::Setup => "setup",
            Self::NoAnswer => "no_answer",
            Self::Lost => "lost",
            Self::Closed => "closed",
            Self::Version => "version",
            Self::Full => "full",
            Self::TurnedAway => "turned_away",
            Self::Identity => "identity",
            Self::Service => "service",
        }
    }

    /// The kind of what a server said when it turned this player away.
    pub(super) fn of_refusal(reason: &str) -> Self {
        match reason {
            FULL => Self::Full,
            OTHER_VERSION => Self::Version,
            NOT_INTRODUCED | NO_PROOF | UNKNOWN => Self::Identity,
            _ => Self::TurnedAway,
        }
    }
}

/// What a server says to whom it turns away.
pub(super) const FULL: &str = "The server is full";
pub(super) const OTHER_VERSION: &str = "The server runs another version of the game";
pub(super) const NOT_INTRODUCED: &str = "You did not say who you are in time";
pub(super) const NO_PROOF: &str = "The proof of who you are does not hold";
pub(super) const UNKNOWN: &str = "The server has to know who you are";
