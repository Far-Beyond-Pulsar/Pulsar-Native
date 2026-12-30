//! Playing between homes: a session with a relay (`pulsar_net::relay`). The
//! host gets a join code, and who has it joins with the code in place of an
//! address.
//!
//! Which relay is the project's setting `project.multiplayer` / `relay`, or
//! `--relay`. Without one there are no codes, and nothing is sent to anybody.

use std::net::UdpSocket;
use std::sync::mpsc::{channel, Receiver};

use editor_task_queue::{ThreadRole, ThreadSpec};
use pulsar_net::link_sim::{LinkQuality, LinkSim};
use pulsar_net::relay::{locate, Code, Line, LocateError, Look, State, Whereabouts};
use pulsar_net::udp::Datagrams;
use pulsar_settings::project::multiplayer as keys;

use crate::tick::TickLoop;

/// Look the relay up on a thread of its own: without an internet connection
/// that takes seconds, and players in the same home can join meanwhile.
fn seek(
    relay: String,
    socket: &UdpSocket,
) -> Result<Receiver<Result<Whereabouts, LocateError>>, String> {
    let bound = socket.local_addr().map_err(|e| e.to_string())?;
    let (tell, told) = channel();
    let spec = ThreadSpec::new("find relay", ThreadRole::Io);
    editor_task_queue::spawn_thread(spec, move || {
        // Nobody waits for it when the session is over already.
        let _ = tell.send(locate(&relay, bound));
    })
    .map_err(|e| format!("Cannot look for the relay: {e}"))?;
    Ok(told)
}

/// The host's end of a session that `relay` helps players into, at `socket`.
pub(super) fn host(socket: UdpSocket, relay: String) -> Result<(Line<UdpSocket>, Online), String> {
    let sought = seek(relay, &socket)?;
    let (line, look) = Line::host(socket, sought).map_err(|e| e.to_string())?;
    Ok((line, Online::new(look)))
}

/// The end of a player who joins the game with `code`.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn join(code: Code, relay: String) -> Result<(Line<UdpSocket>, Online), String> {
    // As hosts do: two ends reach each other only in the same kind of address.
    let socket = pulsar_net::game::bind(([0, 0, 0, 0], 0).into());
    let socket = socket.map_err(|e| format!("Cannot open a socket: {e}"))?;
    let sought = seek(relay, &socket)?;
    let (line, look) = Line::join(socket, sought, code).map_err(|e| e.to_string())?;
    Ok((line, Online::new(look)))
}

/// `socket`, over a worse network if there is to be one.
pub(super) fn over(
    socket: impl Datagrams + 'static,
    link: Option<LinkQuality>,
) -> Box<dyn Datagrams> {
    match link {
        None => Box::new(socket),
        Some(link) => {
            let seed = uuid::Uuid::new_v4().as_u64_pair().0;
            Box::new(LinkSim::new(socket, link, seed))
        }
    }
}

/// How a session stands with its relay, and what was said of that.
pub(super) struct Online {
    look: Look,
    told: State,
}

impl Online {
    fn new(look: Look) -> Self {
        Self {
            look,
            told: State::default(),
        }
    }

    /// How it stands, when that is not what this said last.
    pub fn news(&mut self) -> Option<&State> {
        let state = self.look.state();
        if state == self.told {
            return None;
        }
        self.told = state;
        Some(&self.told)
    }

    /// The code that players join with.
    pub fn code(&self) -> Option<Code> {
        match self.told {
            State::Ready(code) => Some(code),
            State::Asking | State::Failed(_) => None,
        }
    }
}

impl TickLoop {
    /// Use the relay at `address` (`host` or `host:port`) for the sessions of
    /// this game instead of the project's; empty for none.
    pub fn set_relay(&mut self, address: String) {
        self.relay = Some(address);
    }

    /// The relay that helps players in different homes find each other.
    pub(super) fn relay(&self) -> Option<String> {
        let relay = self.relay.clone().unwrap_or_else(|| {
            let (key, ..) = keys::RELAY;
            let setting = engine_state::settings::global_config().get(keys::NS, keys::OWNER, key);
            let setting = setting
                .ok()
                .and_then(|value| Some(value.as_str().ok()?.to_owned()));
            setting.unwrap_or_default()
        });
        let relay = relay.trim();
        (!relay.is_empty()).then(|| relay.to_owned())
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn way_by_code(&self, code: Code) -> Result<(Line<UdpSocket>, Online), String> {
        let relay = self.relay().ok_or_else(|| {
            "Join codes need a relay: set one in the project's Multiplayer settings".to_owned()
        })?;
        join(code, relay)
    }

    #[cfg(target_arch = "wasm32")]
    pub(super) fn way_by_code(&self, _: Code) -> Result<(Line<UdpSocket>, Online), String> {
        Err("A game in a browser cannot join by a code: it needs an address".to_owned())
    }

    /// The code that players in other homes join this game with. `None` when
    /// this game does not host, has no relay, or the relay has not answered.
    pub fn join_code(&self) -> Option<Code> {
        self.net.as_ref()?.hosting_code()
    }
}
