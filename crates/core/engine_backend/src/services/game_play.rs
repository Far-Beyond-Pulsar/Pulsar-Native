//! Pause, step and the events panel of a game in a process of its own.
//!
//! It goes over the [game line](crate::services::game_line) as the question
//! [`QUESTION`], which the game's tick loop answers itself: a paused game
//! answers too.

use pulsar_events::EventsSnapshot;
use serde::{Deserialize, Serialize};

/// The name the question is asked under.
pub const QUESTION: &str = "host.play";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Request {
    /// Nothing but the reply.
    Status,
    Pause,
    Resume,
    /// Run this many ticks of a paused game.
    Step {
        frames: u32,
    },
    /// The reply carries [`Reply::events`].
    Events,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Reply {
    pub paused: bool,
    #[serde(default)]
    pub events: Option<EventsSnapshot>,
}
