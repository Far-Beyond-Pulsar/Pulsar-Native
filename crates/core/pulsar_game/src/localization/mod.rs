//! The language of a running game: which one it starts in, the player's choice
//! kept for the next time, and the `language::` functions scripts call.
//!
//! What a language is and how a text is looked up is `pulsar_localization`'s;
//! the design is `docs/public/docs/engine-dev/gameplay/localization.md`.

pub(crate) mod natives;
#[cfg(test)]
mod tests;
pub(crate) mod tick;
