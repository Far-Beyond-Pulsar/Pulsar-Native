//! What the editor's status bar shows of a direct project session. A relay
//! session writes its own snapshot ([`crate::relay`]), which knows the
//! server.

use engine_state::{MultiuserContext, MultiuserParticipant, MultiuserStatus, RelayConnectionMode};
use project_session::{LinkState, Status};

/// The engine's multiuser snapshot for `status`. `login` and `avatar` are this
/// person's account, if they are signed in.
pub fn status_bar_context(
    status: &Status,
    login: Option<&str>,
    avatar: Option<&str>,
) -> MultiuserContext {
    let state = match status.link {
        LinkState::Listening if status.host => connected(),
        LinkState::Connected => connected(),
        LinkState::Listening | LinkState::Connecting | LinkState::Reconnecting => {
            MultiuserStatus::Connecting
        }
        LinkState::Failed => MultiuserStatus::Error(
            status
                .error
                .clone()
                .unwrap_or_else(|| "The session failed".to_string()),
        ),
    };
    let people: Vec<MultiuserParticipant> = status
        .people
        .iter()
        .filter(|person| person.connected)
        .map(|person| {
            let me = person.id == status.me;
            MultiuserParticipant {
                peer_id: person.id.to_string(),
                display_name: Some(person.name.clone()),
                avatar_url: avatar.filter(|_| me).map(str::to_string),
                github_login: login.filter(|_| me).map(str::to_string),
                ping_ms: person.lag_ms,
            }
        })
        .collect();
    let mut context = MultiuserContext::new_peer_to_peer(
        status.endpoint.clone(),
        String::new(),
        status.me.to_string(),
        "0",
    )
    .with_status(state)
    .with_participants(people.iter().map(|p| p.peer_id.clone()).collect());
    context.latency_ms = people
        .iter()
        .find(|p| p.peer_id == context.peer_id)
        .and_then(|p| p.ping_ms);
    context.with_participant_profiles(people)
}

fn connected() -> MultiuserStatus {
    MultiuserStatus::Connected {
        relay_mode: Some(RelayConnectionMode::DirectP2P),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use project_session::Person;

    fn person(id: u32, connected: bool, lag_ms: Option<u32>) -> Person {
        Person {
            id,
            name: format!("p{id}"),
            color: 0,
            connected,
            view_only: false,
            lag_ms,
            stalled: false,
        }
    }

    #[test]
    fn a_direct_session_is_shown_with_its_people() {
        let mut status = Status {
            host: true,
            people: vec![person(0, true, None), person(1, true, Some(12))],
            ..Status::default()
        };
        let shown = status_bar_context(&status, Some("ann"), None);
        assert!(shown.is_host);
        assert!(matches!(shown.status, MultiuserStatus::Connected { .. }));
        assert_eq!(shown.latency_ms, None);
        // Signed in, the host's own row carries the account, so it is not
        // listed a second time.
        assert_eq!(
            shown.participant_profiles[0].github_login.as_deref(),
            Some("ann")
        );
        assert_eq!(shown.participant_profiles.len(), 2);

        status.host = false;
        status.me = 1;
        status.link = LinkState::Connected;
        status.people.push(person(2, false, None));
        let shown = status_bar_context(&status, None, None);
        assert!(!shown.is_host);
        assert_eq!(shown.latency_ms, Some(12));
        assert_eq!(shown.participants, ["0", "1"]);
    }

    #[test]
    fn a_link_that_is_down_is_not_shown_as_connected() {
        let mut status = Status {
            link: LinkState::Reconnecting,
            ..Status::default()
        };
        let shown = status_bar_context(&status, None, None);
        assert_eq!(shown.status, MultiuserStatus::Connecting);
        status.link = LinkState::Failed;
        status.error = Some("wrong token".to_string());
        let shown = status_bar_context(&status, None, None);
        assert_eq!(
            shown.status,
            MultiuserStatus::Error("wrong token".to_string())
        );
    }
}
