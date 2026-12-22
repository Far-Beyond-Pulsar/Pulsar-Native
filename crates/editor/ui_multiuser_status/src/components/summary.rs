//! What a session is shown as, from the engine's one record of it.

use engine_state::{MultiuserContext, MultiuserParticipant, MultiuserStatus, RelayConnectionMode};

/// Which colour and icon a summary is drawn with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Off,
    Connected,
    Degraded,
    Connecting,
    Error,
}

/// The status bar indicator's content. It comes from the session record alone
/// (nothing about this window or this account), so every view of a session
/// shows the same.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionSummary {
    pub tone: Tone,
    pub label: String,
    pub detail: String,
    pub members: Vec<MultiuserParticipant>,
}

pub fn session_summary(session: Option<&MultiuserContext>) -> SessionSummary {
    let Some(session) = session else {
        return SessionSummary {
            tone: Tone::Off,
            label: "Multiuser Off".to_string(),
            detail: "No session connected".to_string(),
            members: Vec::new(),
        };
    };
    let members: Vec<MultiuserParticipant> = if session.participant_profiles.is_empty() {
        session
            .participants
            .iter()
            .map(|peer_id| MultiuserParticipant {
                peer_id: peer_id.clone(),
                ..Default::default()
            })
            .collect()
    } else {
        session.participant_profiles.clone()
    };
    let mode = session.mode_label();
    let count = members.len();
    let ping = session
        .latency_ms
        .map(|ms| format!("{ms}ms"))
        .unwrap_or_else(|| "latency unknown".to_string());
    let (tone, state, detail) = match &session.status {
        MultiuserStatus::Connected { relay_mode } => {
            let relay = match relay_mode {
                Some(RelayConnectionMode::DirectP2P) => "Direct P2P",
                Some(RelayConnectionMode::BinaryProxy) => "Proxy relay",
                Some(RelayConnectionMode::JsonFallback) => "JSON fallback",
                None => "Connection negotiated",
            };
            let role = if session.is_host { "Host" } else { "Joined" };
            (
                Tone::Connected,
                "Connected",
                format!("{relay} · {role} · {count} members · {ping}"),
            )
        }
        MultiuserStatus::DegradedMode { relay_mode } => {
            let relay = match relay_mode {
                RelayConnectionMode::DirectP2P => "P2P fallback",
                RelayConnectionMode::BinaryProxy => "Proxy fallback",
                RelayConnectionMode::JsonFallback => "JSON fallback",
            };
            (
                Tone::Degraded,
                "Degraded",
                format!("{relay} · {count} members · {ping}"),
            )
        }
        MultiuserStatus::Connecting => {
            let target = if session.session_id.is_empty() {
                session.server_url.clone()
            } else {
                format!("{} / {}", session.server_url, session.session_id)
            };
            (
                Tone::Connecting,
                "Connecting",
                format!("Joining {target} · {ping}"),
            )
        }
        MultiuserStatus::Disconnected => (Tone::Off, "Offline", "Not connected".to_string()),
        MultiuserStatus::Error(message) => (Tone::Error, "Error", message.clone()),
    };
    SessionSummary {
        tone,
        label: format!("{mode} · {state}"),
        detail,
        members,
    }
}
