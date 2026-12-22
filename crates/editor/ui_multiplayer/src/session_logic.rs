//! Pure, GPUI-free helpers: form validation, the relay participant list and
//! what it mirrors into the engine's multiuser context.

use engine_state::MultiuserParticipant;
use pulsar_studio_client::PeerProfile;

/// The port a direct host listens on when the field is empty.
pub(crate) const DEFAULT_PORT: u16 = 7777;

/// The port to host on.
pub(crate) fn parse_port(text: &str) -> Result<u16, String> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(DEFAULT_PORT);
    }
    match text.parse::<u16>() {
        Ok(port) if port > 0 => Ok(port),
        _ => Err("The port must be a number from 1 to 65535".to_string()),
    }
}

/// The address and password of a direct join, trimmed.
pub(crate) fn validate_direct_join(
    address: &str,
    password: &str,
) -> Result<(String, String), String> {
    let (address, password) = (address.trim(), password.trim());
    let has_port = address
        .rsplit_once(':')
        .is_some_and(|(host, port)| !host.is_empty() && port.parse::<u16>().is_ok());
    if !has_port {
        return Err("Enter the host's address as address:port".to_string());
    }
    if password.is_empty() {
        return Err("Enter the session password".to_string());
    }
    Ok((address.to_string(), password.to_string()))
}

/// Checks that a relay server address was entered.
pub(crate) fn validate_server(server: &str) -> Result<(), String> {
    if server.is_empty() {
        return Err("Enter the relay server address".to_string());
    }
    Ok(())
}

/// Checks the three fields of a relay join.
pub(crate) fn validate_relay_join(
    server: &str,
    session_id: &str,
    password: &str,
) -> Result<(), String> {
    validate_server(server)?;
    if session_id.is_empty() || password.is_empty() {
        return Err("Session ID and password are required".to_string());
    }
    Ok(())
}

/// The name shown for a relay participant: its profile's, else its id cut short.
pub(crate) fn peer_label(peer_id: &str, profiles: &[PeerProfile]) -> String {
    profiles
        .iter()
        .find(|p| p.peer_id == peer_id)
        .and_then(|p| p.display_name.clone().or_else(|| p.github_login.clone()))
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| peer_id.chars().take(8).collect())
}

/// Adds `peer_id` to `users` unless already present.
pub(crate) fn add_peer(users: &mut Vec<String>, peer_id: &str) {
    if !users.iter().any(|p| p == peer_id) {
        users.push(peer_id.to_string());
    }
}

/// Inserts or replaces the profile of `profile.peer_id`.
pub(crate) fn upsert_profile(profiles: &mut Vec<PeerProfile>, profile: PeerProfile) {
    match profiles.iter_mut().find(|p| p.peer_id == profile.peer_id) {
        Some(existing) => *existing = profile,
        None => profiles.push(profile),
    }
}

/// The engine's view of a relay participant.
pub(crate) fn participant(profile: &PeerProfile) -> MultiuserParticipant {
    MultiuserParticipant {
        peer_id: profile.peer_id.clone(),
        display_name: profile.display_name.clone(),
        avatar_url: profile.avatar_url.clone(),
        github_login: profile.github_login.clone(),
        ping_ms: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(id: &str, name: &str) -> PeerProfile {
        PeerProfile {
            peer_id: id.to_string(),
            display_name: Some(name.to_string()),
            avatar_url: None,
            github_login: None,
        }
    }

    #[test]
    fn port_defaults_and_is_checked() {
        assert_eq!(parse_port("  "), Ok(DEFAULT_PORT));
        assert_eq!(parse_port("9000"), Ok(9000));
        assert!(parse_port("0").is_err());
        assert!(parse_port("70000").is_err());
        assert!(parse_port("abc").is_err());
    }

    #[test]
    fn direct_join_needs_an_address_with_a_port_and_a_password() {
        assert!(validate_direct_join("host", "pw").is_err());
        assert!(validate_direct_join(":7777", "pw").is_err());
        assert!(validate_direct_join("host:7777", " ").is_err());
        assert_eq!(
            validate_direct_join(" host:7777 ", " pw "),
            Ok(("host:7777".to_string(), "pw".to_string()))
        );
    }

    #[test]
    fn relay_join_needs_every_field() {
        assert!(validate_relay_join("", "id", "pw").is_err());
        assert!(validate_relay_join("ws://x", "", "pw").is_err());
        assert!(validate_relay_join("ws://x", "id", "").is_err());
        assert!(validate_relay_join("ws://x", "id", "pw").is_ok());
    }

    #[test]
    fn peers_are_listed_once_and_named_from_their_profile() {
        let mut users = Vec::new();
        add_peer(&mut users, "a");
        add_peer(&mut users, "a");
        assert_eq!(users, vec!["a"]);

        let mut profiles = vec![profile("a", "Old")];
        upsert_profile(&mut profiles, profile("a", "New"));
        assert_eq!(profiles.len(), 1);
        assert_eq!(peer_label("a", &profiles), "New");
        assert_eq!(peer_label("0123456789", &profiles), "01234567");
        assert_eq!(participant(&profiles[0]).peer_id, "a");
    }
}
