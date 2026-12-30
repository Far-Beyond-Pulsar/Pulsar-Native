//! Join codes as a session service.

use std::net::{SocketAddr, UdpSocket};
use std::sync::mpsc::{Receiver, channel};

use editor_task_queue::{ThreadRole, ThreadSpec};
use join_codes::{Code, HOST, Line, LocateError, Look, State, Whereabouts, locate};
use pulsar_sessions::{End, HostError, Hosting, News, Readiness, Session, SessionService};

use crate::settings;

pub(crate) struct JoinCodes;

impl SessionService for JoinCodes {
    fn readiness(&self) -> Readiness {
        // A browser has no UDP sockets.
        match settings::relay() {
            Some(_) if cfg!(not(target_arch = "wasm32")) => Readiness::Ready,
            _ => Readiness::Off,
        }
    }

    // Who may join is up to whom the host gives the code.
    fn host(&self, socket: UdpSocket, _: &Hosting) -> Result<End, HostError> {
        let Some(relay) = settings::relay() else {
            let why = "no relay server is set".to_owned();
            return Err(HostError { why, socket });
        };
        // The line takes the socket for good, so what can fail comes first.
        let sought = match seek(relay, &socket) {
            Ok(sought) => sought,
            Err(why) => return Err(HostError { why, socket }),
        };
        match Line::host(socket, sought) {
            Ok((line, look)) => Ok(end(line, look)),
            Err((socket, error)) => Err(HostError {
                why: error.to_string(),
                socket,
            }),
        }
    }

    fn takes(&self, address: &str) -> bool {
        Code::parse(address).is_some()
    }

    fn join(&self, address: &str) -> Result<(End, SocketAddr), String> {
        let code = Code::parse(address).ok_or_else(|| format!("`{address}` is no code"))?;
        let relay = settings::relay().ok_or("set a relay server in the project's settings")?;
        // As hosts do: two ends reach each other only in the same kind of
        // address.
        let socket = pulsar_net::game::bind(([0, 0, 0, 0], 0).into())
            .map_err(|error| format!("cannot open a socket: {error}"))?;
        let sought = seek(relay, &socket)?;
        let (line, look) = Line::join(socket, sought, code).map_err(|error| error.to_string())?;
        Ok((end(line, look), HOST))
    }
}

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
    .map_err(|e| format!("cannot look for the relay: {e}"))?;
    Ok(told)
}

fn end(line: Line<UdpSocket>, look: Look) -> End {
    End {
        way: Box::new(line),
        session: Box::new(ByCode(look)),
    }
}

struct ByCode(Look);

impl Session for ByCode {
    fn news(&mut self) -> News {
        match self.0.state() {
            State::Asking => News::Asking,
            State::Ready(code) => News::Ready(code.to_string()),
            State::Failed(why) => News::Failed(why),
        }
    }

    fn invite(&mut self) -> Result<(), String> {
        Err("give your friends the code".to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_takes_codes_and_leaves_addresses_to_others() {
        assert!(JoinCodes.takes("7kq2-m9xd"));
        for other in ["127.0.0.1:7777", "example.com:7777", "steam:1234", ""] {
            assert!(!JoinCodes.takes(other), "{other}");
        }
    }
}
