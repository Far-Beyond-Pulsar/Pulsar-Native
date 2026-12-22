//! What a game running on a device says in the device's log, for whoever
//! watches it there: the game writes these (`pulsar_game::android`), the
//! platform that started it reads them.

/// The tag the game's lines carry.
pub const TAG: &str = "PulsarGame";
/// The line a game that ended well writes last.
pub const ENDED: &str = "PULSAR_GAME_ENDED";
/// What starts the last line of a game that failed; why follows.
pub const FAILED: &str = "PULSAR_GAME_FAILED:";
