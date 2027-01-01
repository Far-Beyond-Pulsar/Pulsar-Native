//! What the game and the side that talks to its players tell each other: the
//! network thread of a server ([`super::delivery`]), or the gateways of a
//! world in zones ([`super::feed`]).

use bincode::{Decode, Encode};
use engine_backend::scene::level_streaming::layers::LayerSetting;
use pulsar_scene_model::piloted::Ask;
use pulsar_scenedb::cells::{Audience, Frame, Value};

use super::across::Near;
use super::id_of;
use super::protocol::{Answered, Call, ServerMessage, Steered, Stood, Voice};
use super::states;
use crate::logs::Piece;
use crate::zones::Zone;

/// What a server says of the objects of a layer that was unloaded.
#[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
pub(super) struct Unloaded {
    /// None of these is destroyed any more.
    pub back: Vec<String>,
    /// These do not come back: another server has them, or destroyed them.
    pub elsewhere: Vec<String>,
}

/// What the game tells, in order.
pub(super) enum Order {
    /// For the server of a zone next to this one.
    Near(Zone, Near),
    /// Where the servers of the other zones are now.
    Servers(Vec<(Zone, String)>),
    /// The world as of a tick.
    Publish(Box<Publication>),
    /// The game is on another level, or on none.
    Level {
        tick: u32,
        level: Option<String>,
        /// [`TickLoop::level_hash`](crate::tick::TickLoop::level_hash) of it.
        hash: Option<u64>,
        /// Of a server of one zone: who is new in the world begins in it.
        start: bool,
    },
    /// An object of the level was destroyed.
    Destroyed { stable_id: String },
    /// Play set a layer of the level.
    Layer {
        layer: String,
        to: LayerSetting,
        /// It was unloaded: what play changed in it is forgotten.
        is_unloaded: bool,
        /// What is so of its objects since it was.
        objects: Unloaded,
    },
    /// This player must leave. `for_good`: they are not let in again.
    Remove {
        player: u32,
        reason: String,
        for_good: bool,
    },
    /// Packets of what the player on this machine says.
    Say(Vec<Vec<u8>>),
    /// What players at the other gateways of the world say.
    Speech(Vec<Speech>),
    /// Players in a browser may join, and are shown this.
    #[cfg(not(target_arch = "wasm32"))]
    Browsers(Box<(super::browsers::Shown, pulsar_net::game::Identity)>),
}

#[derive(Default)]
pub(super) struct Publication {
    pub tick: u32,
    /// When it was, as every server of a world in zones counts it.
    pub slot: u64,
    /// What became of the segments, if the objects are in some.
    pub frame: Option<Frame>,
    /// What is new of what its objects are relative to.
    pub frames: super::frames::Changed,
    pub news: News,
}

/// What is new since the last publication.
#[derive(Clone, Debug, Default, PartialEq, Encode, Decode)]
pub(super) struct News {
    /// New objects.
    pub made: Vec<Made>,
    /// Where objects are now, if they are in no segments.
    pub placed: Vec<Placed>,
    /// What objects say of themselves that they did not say before.
    pub values: Vec<Said>,
    pub gone: Vec<u32>,
    /// The same, but they go on in another zone.
    pub went: Vec<u32>,
    /// For one player each, after what is new for them.
    pub mail: Vec<(u32, ServerMessage)>,
    pub calls: Vec<Passed>,
    /// How players' characters stand, each for its player.
    pub stood: Vec<(u32, Stood)>,
    /// How what players steer goes, each for its player.
    pub answers: Vec<(u32, Answered)>,
    /// Where players are who have a character. The others say themselves
    /// where they look from.
    pub views: Vec<(u32, Spot)>,
    /// What is new in the logs of components.
    pub logs: Vec<Piece>,
    /// What is new in what plugins simulate.
    pub states: states::News,
    /// Who may hear the players that are named; `None`: nobody.
    pub speaks: Vec<(u32, Option<Speaks>)>,
}

/// A place on what the key `on` ([`On`](super::on::On)) says.
#[derive(Clone, Copy, Debug, Default, PartialEq, Encode, Decode)]
pub(super) struct Spot {
    pub on: u64,
    pub at: [f64; 3],
}

/// Who may hear a player: their character's
/// [`Speaker`](pulsar_scene_model::talk::Speaker).
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub(super) struct Speaks {
    /// The number of that character.
    pub net: u32,
    pub reach: f32,
    pub channel: String,
}

/// What a player said, for those who hear it at another gateway of a world in
/// zones.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub(super) struct Speech {
    /// Their number in the world.
    pub player: u32,
    /// Who may hear it.
    pub speaks: Speaks,
    /// Where they are; `None`: nowhere, and their channel alone hears them.
    pub at: Option<[f64; 3]>,
    pub packet: Vec<u8>,
}

impl News {
    pub fn tell(&mut self, player: u32, message: ServerMessage) {
        self.mail.push((player, message));
    }
}

#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub(super) struct Made {
    pub net: u32,
    /// Its [`ServerMessage::Spawn`].
    pub spawn: ServerMessage,
    /// Every player has it, wherever they are.
    pub everywhere: bool,
}

/// Where an object is now, rounded as it is sent; `None`: where no player can
/// be told of.
#[derive(Clone, Copy, Debug, PartialEq, Encode, Decode)]
pub(super) struct Placed {
    pub net: u32,
    /// The key of what that is relative to.
    pub on: u64,
    pub lanes: Option<Steps>,
}

/// [`Lanes`](super::Lanes) in whole steps.
#[derive(Clone, Copy, Debug, Default, PartialEq, Encode, Decode)]
pub(super) struct Steps {
    pub position: [i64; 3],
    /// Rotation and scale.
    pub rest: [i32; 6],
}

/// [`Value`], as it goes from one process to another.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub(super) struct Said {
    pub net: u32,
    pub field: u16,
    pub to: To,
    pub bytes: Vec<u8>,
}

/// [`Audience`], the same.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Encode, Decode)]
pub(super) enum To {
    Near,
    Everyone,
    Player(u32),
}

impl From<Said> for Value {
    fn from(said: Said) -> Self {
        Self {
            object: id_of(said.net),
            field: said.field,
            to: match said.to {
                To::Near => Audience::Near,
                To::Everyone => Audience::Everyone,
                To::Player(player) => Audience::Player(player),
            },
            bytes: said.bytes.into(),
        }
    }
}

/// A call that runs on players' machines.
#[derive(Clone, Debug, PartialEq, Encode, Decode)]
pub(super) struct Passed {
    pub net: u32,
    /// `None`: everyone who has the object.
    pub to: Option<u32>,
    pub reliable: bool,
    pub call: Call,
}

/// What the game hears.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Heard {
    /// The player has loaded the level that began at tick `since`; `None`: the
    /// one that is played.
    Ready {
        player: u32,
        since: Option<u32>,
        /// Who it is, from one session to the next.
        identity: String,
    },
    Left {
        player: u32,
    },
    /// The server of another zone is there; what was said to it before was to
    /// another.
    Met(Zone),
    Lost(Zone),
    Near(Zone, Near),
    Call {
        player: u32,
        call: Call,
    },
    /// What the player asks of the character they got in turn `turn`.
    Asks {
        player: u32,
        turn: u32,
        first: u32,
        asks: Vec<Ask>,
    },
    /// What the player asks of other objects, which may not be theirs.
    Steers {
        player: u32,
        number: u32,
        steered: Vec<Steered>,
    },
    /// Another player says something to the one on this machine.
    Voice(Voice),
    /// A player of this gateway says something, which some at others may hear.
    Speech(Speech),
}
