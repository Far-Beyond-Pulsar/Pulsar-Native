//! The session as the rest of the editor shows it. The session's own
//! [`Status`] is the one source of who is here and how the link is; this writes
//! it into the engine's multiuser resource whenever it changes, so every status
//! bar and window observes one value and nothing polls.

use engine_state::{
    MultiuserContext, MultiuserParticipant, MultiuserStatus, RelayConnectionMode, ResourceHandle,
};
use parking_lot::Mutex;

use crate::{LinkState, Status};

/// Where a session is published: `EngineContext::multiuser` in the editor.
pub type SessionResource = ResourceHandle<Option<MultiuserContext>>;

/// What only the relay connection that carries a session knows.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RelayInfo {
    pub server_url: String,
    pub session_id: String,
    /// What another participant needs, besides the two above, to join.
    pub join_token: Option<String>,
}

#[derive(Default)]
struct State {
    target: Option<SessionResource>,
    relay: RelayInfo,
    latency_ms: Option<u32>,
    /// What the target holds now; an equal value is not written again.
    written: Option<(Status, RelayInfo, Option<u32>)>,
}

#[derive(Default)]
pub(crate) struct Publisher {
    state: Mutex<State>,
}

impl Publisher {
    /// Write to `target` from now on, starting now.
    pub fn attach(&self, target: SessionResource, status: &Mutex<Status>) {
        {
            let mut state = self.state.lock();
            state.target = Some(target);
            state.written = None;
        }
        self.publish(status);
    }

    /// Stop writing, and clear what was written.
    pub fn detach(&self) {
        let mut state = self.state.lock();
        state.written = None;
        if let Some(target) = state.target.take() {
            target.set(None);
        }
    }

    pub fn set_relay(&self, relay: RelayInfo, status: &Mutex<Status>) {
        self.state.lock().relay = relay;
        self.publish(status);
    }

    pub fn set_latency(&self, latency_ms: Option<u32>, status: &Mutex<Status>) {
        self.state.lock().latency_ms = latency_ms;
        self.publish(status);
    }

    /// Write the status if it differs from what was written. The lock is held
    /// over the write, so two threads cannot leave an older value behind.
    pub fn publish(&self, status: &Mutex<Status>) {
        let mut state = self.state.lock();
        let Some(target) = state.target.clone() else {
            return;
        };
        let next = (status.lock().clone(), state.relay.clone(), state.latency_ms);
        if state.written.as_ref() == Some(&next) {
            return;
        }
        target.set(Some(context(&next.0, &next.1, next.2)));
        state.written = Some(next);
    }
}

fn context(status: &Status, relay: &RelayInfo, latency_ms: Option<u32>) -> MultiuserContext {
    let participants: Vec<MultiuserParticipant> = status
        .people
        .iter()
        .filter(|p| p.connected)
        .map(|p| MultiuserParticipant {
            peer_id: p.id.to_string(),
            display_name: Some(p.name.clone()),
            avatar_url: p.avatar_url.clone(),
            github_login: p.login.clone(),
            ping_ms: None,
        })
        .collect();
    let connected = |relay_mode| MultiuserStatus::Connected { relay_mode };
    let direct = (!status.relay).then_some(RelayConnectionMode::DirectP2P);
    let link = match status.link {
        LinkState::Listening | LinkState::Connected => connected(direct),
        LinkState::Connecting | LinkState::Reconnecting => MultiuserStatus::Connecting,
        LinkState::Failed => MultiuserStatus::Error(
            status
                .error
                .clone()
                .unwrap_or_else(|| "The session failed".to_string()),
        ),
    };
    let server_url = if relay.server_url.is_empty() {
        status.endpoint.clone()
    } else {
        relay.server_url.clone()
    };
    let mut context = MultiuserContext::new_peer_to_peer(
        server_url,
        relay.session_id.clone(),
        status.me.to_string(),
        // The host is participant 0.
        "0",
    )
    .with_status(link)
    .with_participants(participants.iter().map(|p| p.peer_id.clone()).collect())
    .with_participant_profiles(participants);
    // A participant is 0 too until the host welcomed it.
    context.is_host = status.host;
    context.latency_ms = latency_ms;
    context.join_token = relay.join_token.clone();
    context
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Person;

    fn person(id: u32, name: &str) -> Person {
        Person {
            id,
            name: name.to_string(),
            color: 0,
            connected: true,
            login: None,
            avatar_url: None,
        }
    }

    #[test]
    fn the_target_is_written_only_when_what_it_shows_changes() {
        let status = Mutex::new(Status {
            host: true,
            people: vec![person(0, "Ann")],
            ..Status::default()
        });
        let target = SessionResource::new(None);
        let publisher = Publisher::default();
        publisher.attach(target.clone(), &status);
        let written = target.version();
        assert_eq!(target.get().unwrap().participant_count(), 1);

        // A change elsewhere in the session (a level opened) says nothing new.
        publisher.publish(&status);
        assert_eq!(target.version(), written);

        status.lock().people.push(person(1, "Bob"));
        publisher.publish(&status);
        assert_eq!(target.version(), written + 1);
        let shown = target.get().unwrap();
        assert_eq!(shown.participant_count(), 2);
        assert!(shown.is_host);

        publisher.detach();
        assert!(target.get().is_none());
        publisher.publish(&status);
        assert!(target.get().is_none(), "a detached session writes nothing");
    }

    #[test]
    fn an_unwelcomed_participant_is_not_shown_as_the_host() {
        let status = Status {
            link: LinkState::Connecting,
            ..Status::default()
        };
        let shown = context(&status, &RelayInfo::default(), None);
        assert!(!shown.is_host);
        assert_eq!(shown.status, MultiuserStatus::Connecting);
    }
}
