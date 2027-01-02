//! Friend notification system for Pulsar Relay Server.
//!
//! Provides:
//! - GitHub token verification (POST /api/v1/auth/github)
//! - Notification storage and delivery (GET /api/v1/notifications)
//! - WebSocket push for online users
//!
//! A relay knows only the people who sign in to it, so somebody's
//! notifications go out through their own home server
//! (POST /api/v1/notifications/relay). It keeps the notification under an id
//! nobody can guess, and tells the other relay that id
//! (POST /api/v1/notifications). The other relay fetches the notification from
//! the home server by it (GET /api/v1/notifications/sent/{id}), and takes what
//! that answers, not what it was told. So `from_home_server` of a notification
//! is always a server that said the sender is signed in there. Whether it is
//! that person's home server only their friends list says: the editor compares
//! them (`friends_engine::notification_listener`).

use anyhow::{Context, Result};
use axum::extract::ws::{Message, WebSocket};
use dashmap::DashMap;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;

/// A home server another relay runs: a public `https://` origin. The relay
/// posts to this address on a caller's behalf, so a loopback, private or
/// link-local target would turn it into a probe of its own network (cloud
/// metadata services included). What a name resolves to is checked when it is
/// used ([`client_for`]).
fn validated_home_server(url: &str) -> Result<reqwest::Url> {
    let parsed = reqwest::Url::parse(url.trim()).context("invalid home server URL")?;
    if parsed.scheme() != "https" {
        anyhow::bail!("home server must be an https:// URL");
    }
    let host = parsed
        .host_str()
        .context("home server URL has no host")?
        .trim_start_matches('[')
        .trim_end_matches(']');
    if let Ok(ip) = host.parse::<IpAddr>() {
        if !is_public_ip(ip) {
            anyhow::bail!("home server must be a public address");
        }
    } else {
        let name = host.to_ascii_lowercase();
        if name == "localhost"
            || name.ends_with(".localhost")
            || name.ends_with(".local")
            || name.ends_with(".internal")
            || !name.contains('.')
        {
            anyhow::bail!("home server must be a public host name");
        }
    }
    Ok(parsed)
}

fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public_v4(v4);
            }
            let first = v6.segments()[0];
            let unique_local = (first & 0xfe00) == 0xfc00;
            let link_local = (first & 0xffc0) == 0xfe80;
            !(v6.is_loopback() || v6.is_unspecified() || unique_local || link_local)
        }
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    let carrier_nat = a == 100 && (b & 0xc0) == 64;
    let this_network = a == 0;
    let ietf_protocol_assignments = a == 192 && b == 0;
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_documentation()
        || carrier_nat
        || this_network
        || ietf_protocol_assignments)
}

/// A client for requests to `server`, which somebody else named. It goes only to
/// the public addresses the name has now, and follows no redirect.
async fn client_for(server: &reqwest::Url) -> Result<reqwest::Client> {
    let mut client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent("Pulsar-Relay/1.0");
    if let Some(name) = server.domain() {
        let port = server.port_or_known_default().unwrap_or(443);
        let addresses = tokio::net::lookup_host((name, port)).await;
        let addresses: Vec<SocketAddr> = addresses.context("unknown home server")?.collect();
        if addresses.is_empty() || !addresses.iter().all(|at| is_public_ip(at.ip())) {
            anyhow::bail!("home server must be a public address");
        }
        client = client.resolve_to_addrs(name, &addresses);
    }
    client.build().context("Failed to build HTTP client")
}

/// The address of `path` on `server`, whatever path that has itself.
fn address_on(server: &reqwest::Url, path: &str) -> String {
    format!("{}/{path}", server.as_str().trim_end_matches('/'))
}

/// The body of an answer that is no longer than any notification.
async fn short_body(mut answer: reqwest::Response) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = answer.chunk().await? {
        body.extend_from_slice(&chunk);
        if body.len() > MAX_BYTES {
            anyhow::bail!("the answer is too long");
        }
    }
    Ok(body)
}

/// The most bytes a notification of another relay may have.
const MAX_BYTES: usize = 8 * 1024;
/// Notifications kept for somebody who is not connected; the oldest go first.
const MAX_PENDING: usize = 100;
/// People for whom notifications are kept.
const MAX_RECIPIENTS: usize = 50_000;

#[derive(derive_more::Debug, Clone, Serialize, Deserialize)]
pub struct GitHubAuthRequest {
    #[debug(skip)]
    pub token: String,
}

#[derive(derive_more::Debug, Clone, Serialize, Deserialize)]
pub struct GitHubAuthResponse {
    pub github_login: String,
    pub github_id: u64,
    #[debug(skip)]
    pub server_token: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Notification {
    pub id: String,
    pub notification_type: NotificationType,
    pub from_username: String,
    pub to_username: String,
    pub from_home_server: Option<String>,
    pub message: String,
    pub created_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum NotificationType {
    FriendRequest,
    FriendRequestAccepted,
    FriendRequestDeclined,
    SessionInvite,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PushNotificationRequest {
    pub notification_type: NotificationType,
    pub from_username: String,
    pub from_home_server: Option<String>,
    pub target_username: String,
    pub target_home_server: String,
}

impl PushNotificationRequest {
    fn message(&self) -> String {
        let from = &self.from_username;
        match self.notification_type {
            NotificationType::FriendRequest => format!("{from} sent you a friend request"),
            NotificationType::FriendRequestAccepted => {
                format!("{from} accepted your friend request")
            }
            NotificationType::FriendRequestDeclined => {
                format!("{from} declined your friend request")
            }
            NotificationType::SessionInvite => {
                format!("{from} wants to start a session with you")
            }
        }
    }
}

/// Says that a notification waits at a home server.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NotificationWaits {
    pub id: String,
    pub from_home_server: String,
}

/// In-memory notification store, keyed by recipient GitHub username.
pub struct NotificationStore {
    notifications: DashMap<String, Vec<Notification>>,
    verified_users: DashMap<String, VerifiedUser>,
    /// WebSocket connections per recipient username.
    connected_users: DashMap<String, Vec<mpsc::UnboundedSender<Notification>>>,
    /// Notifications on their way to another relay, by id, until it answers.
    sent: DashMap<String, Notification>,
    /// Which servers it talks to; also those of this machine in tests.
    pub(crate) home_server: fn(&str) -> Result<reqwest::Url>,
    /// Where GitHub answers; another place in tests.
    pub(crate) github: String,
}

#[derive(Debug, Clone)]
struct VerifiedUser {
    verified_at: u64,
}

impl NotificationStore {
    pub fn new() -> Self {
        Self {
            notifications: DashMap::new(),
            verified_users: DashMap::new(),
            connected_users: DashMap::new(),
            sent: DashMap::new(),
            home_server: validated_home_server,
            github: "https://api.github.com".to_owned(),
        }
    }

    pub async fn verify_github_token(&self, token: &str) -> Result<(String, u64)> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .user_agent("Pulsar-Relay/1.0")
            .build()
            .context("Failed to build HTTP client")?;

        let resp = client
            .get(format!("{}/user", self.github))
            .header("Accept", "application/json")
            .bearer_auth(token)
            .send()
            .await
            .context("Failed to reach GitHub API")?;

        if !resp.status().is_success() {
            anyhow::bail!("GitHub API returned HTTP {}", resp.status());
        }

        #[derive(Deserialize)]
        struct GitHubUser {
            login: String,
            id: u64,
        }

        let user: GitHubUser = resp
            .json()
            .await
            .context("Failed to parse GitHub response")?;

        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());

        self.verified_users
            .insert(user.login.clone(), VerifiedUser { verified_at: now });

        Ok((user.login, user.id))
    }

    pub fn is_user_verified(&self, username: &str) -> bool {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        self.verified_users
            .get(username)
            .map(|v| now.saturating_sub(v.verified_at) < 3600)
            .unwrap_or(false)
    }

    /// Check if a user has an active WebSocket connection.
    pub fn is_user_online(&self, username: &str) -> bool {
        let online = self
            .connected_users
            .get(username)
            .map(|s| !s.is_empty())
            .unwrap_or(false);
        tracing::info!(
            "[NotificationStore] is_user_online: {} -> {}",
            username,
            online
        );
        online
    }

    /// Register a WebSocket connection for a user.
    pub fn register_connection(&self, username: &str, tx: mpsc::UnboundedSender<Notification>) {
        let count = {
            let mut entries = self
                .connected_users
                .entry(username.to_string())
                .or_default();
            entries.push(tx);
            entries.len()
        };
        tracing::info!(
            "[NotificationStore] register_connection: {} ({} active sockets)",
            username,
            count
        );
    }

    /// Unregister a WebSocket connection for a user.
    pub fn unregister_connection(&self, username: &str, tx: &mpsc::UnboundedSender<Notification>) {
        let (removed, remaining) = {
            if let Some(mut senders) = self.connected_users.get_mut(username) {
                let before = senders.len();
                senders.retain(|t| !t.same_channel(tx));
                (before - senders.len(), senders.len())
            } else {
                (0, 0)
            }
        };
        // Clean up empty entries
        if remaining == 0 {
            self.connected_users.remove(username);
        }
        tracing::info!(
            "[NotificationStore] unregister_connection: {} (removed {} socket, {} remaining)",
            username,
            removed,
            remaining
        );
    }

    /// Store a notification and push to any open WebSocket for the recipient.
    pub fn push_notification(&self, notification: Notification) {
        tracing::info!(
            "[NotificationStore] push_notification: id={} type={:?} from={} to={} msg={}",
            notification.id,
            notification.notification_type,
            notification.from_username,
            notification.to_username,
            notification.message
        );

        // Store in-memory for HTTP poll fallback
        let is_new = !self.notifications.contains_key(&notification.to_username);
        let queue_len = if is_new && self.notifications.len() >= MAX_RECIPIENTS {
            tracing::warn!("Notifications wait for too many people: one is not kept");
            0
        } else {
            let mut entries = self
                .notifications
                .entry(notification.to_username.clone())
                .or_default();
            if entries.len() >= MAX_PENDING {
                entries.remove(0);
            }
            entries.push(notification.clone());
            entries.len()
        };
        tracing::info!(
            "[NotificationStore] push_notification: stored for {} ({} pending)",
            notification.to_username,
            queue_len
        );

        // Push to open WebSocket connections for recipient
        let ws_count = self
            .connected_users
            .get(&notification.to_username)
            .map(|entries| {
                let count = entries.value().len();
                for tx in entries.value().iter() {
                    match tx.send(notification.clone()) {
                        Ok(()) => tracing::info!(
                            "[NotificationStore] push_notification: sent to WS for {}",
                            notification.to_username
                        ),
                        Err(e) => tracing::warn!(
                            "[NotificationStore] push_notification: WS send failed for {}: {}",
                            notification.to_username,
                            e
                        ),
                    }
                }
                count
            })
            .unwrap_or(0);

        if ws_count == 0 {
            tracing::info!("[NotificationStore] push_notification: no active WS connection for {}, stored for HTTP poll", notification.to_username);
        }
    }

    pub fn take_notifications(&self, username: &str) -> Vec<Notification> {
        let notes = self
            .notifications
            .remove(username)
            .map(|(_, v)| v)
            .unwrap_or_default();
        tracing::info!(
            "[NotificationStore] take_notifications: {} -> {} notifications",
            username,
            notes.len()
        );
        notes
    }

    /// Deliver a notification of somebody who is signed in here: at once when
    /// this is the target's home server too, else through that.
    pub async fn relay_notification(&self, req: &PushNotificationRequest) -> Result<()> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let from = req.from_home_server.as_deref();
        let from = from.context("the sender has no home server")?;
        let notification = Notification {
            id: uuid::Uuid::new_v4().to_string(),
            notification_type: req.notification_type.clone(),
            from_username: req.from_username.clone(),
            to_username: req.target_username.clone(),
            from_home_server: Some(from.to_owned()),
            message: req.message(),
            created_at: now,
        };
        let same = |a: &str, b: &str| a.trim_end_matches('/') == b.trim_end_matches('/');
        if same(from, &req.target_home_server) {
            self.push_notification(notification);
            return Ok(());
        }
        let target = (self.home_server)(&req.target_home_server)?;
        let waits = NotificationWaits {
            id: notification.id.clone(),
            from_home_server: from.to_owned(),
        };
        let client = client_for(&target).await?;
        // Taken back also when the request is dropped meanwhile.
        struct Sent<'a>(&'a NotificationStore, &'a str);
        impl Drop for Sent<'_> {
            fn drop(&mut self) {
                self.0.sent.remove(self.1);
            }
        }
        self.sent.insert(waits.id.clone(), notification);
        let _sent = Sent(self, &waits.id);
        let target_url = address_on(&target, "api/v1/notifications");
        let resp = client.post(&target_url).json(&waits).send().await;

        // What the other server answered stays in the log: echoing it would
        // let a caller use this endpoint to map which hosts answer.
        match resp {
            Ok(r) if r.status().is_success() => Ok(()),
            Ok(r) => {
                tracing::warn!(status = %r.status(), target = %target, "Target server rejected the relayed notification");
                anyhow::bail!("Target server did not accept the notification")
            }
            Err(e) => {
                tracing::warn!(error = %e, target = %target, "Failed to reach target server");
                anyhow::bail!("Failed to reach target server")
            }
        }
    }

    /// The notification `id` that is on its way to another relay.
    pub fn sent(&self, id: &str) -> Option<Notification> {
        self.sent.get(id).map(|sent| sent.clone())
    }

    /// Fetch a notification from the home server it is said to wait at, and
    /// deliver it. What that server says is true of its own users only, so the
    /// notification is given its name.
    pub async fn fetch_notification(&self, waits: &NotificationWaits) -> Result<()> {
        let id = uuid::Uuid::parse_str(&waits.id).context("not the id of a notification")?;
        let from = (self.home_server)(&waits.from_home_server)?;
        let url = address_on(&from, &format!("api/v1/notifications/sent/{id}"));
        let answer = client_for(&from).await?.get(url).send().await?;
        let answer = short_body(answer.error_for_status()?).await?;
        let mut notification: Notification = serde_json::from_slice(&answer)?;
        notification.id = id.to_string();
        notification.from_home_server = Some(waits.from_home_server.clone());
        self.push_notification(notification);
        Ok(())
    }

    /// Handle an incoming WebSocket connection for notifications.
    /// Expects a GitHub token as the first text message for authentication.
    pub async fn handle_websocket(self: Arc<Self>, mut ws: WebSocket) {
        // First message must be the GitHub token
        let token = match ws.recv().await {
            Some(Ok(Message::Text(t))) => {
                tracing::info!("[NotificationWS] received auth token ({} chars)", t.len());
                t
            }
            // Not what it holds: that may be the token in another frame type.
            Some(Ok(_)) => {
                tracing::warn!("[NotificationWS] expected a text token, got another frame");
                return;
            }
            Some(Err(e)) => {
                tracing::warn!("[NotificationWS] error reading auth token: {}", e);
                return;
            }
            None => {
                tracing::warn!("[NotificationWS] connection closed before auth");
                return;
            }
        };

        let username = match self.verify_github_token(&token).await {
            Ok((uname, _)) => {
                tracing::info!("[NotificationWS] auth success: {}", uname);
                uname
            }
            Err(e) => {
                tracing::warn!("[NotificationWS] auth failed: {}", e);
                let _ = ws
                    .send(Message::Text(
                        serde_json::json!({"error": "auth_failed"})
                            .to_string()
                            .into(),
                    ))
                    .await;
                return;
            }
        };

        let (tx, mut rx) = mpsc::unbounded_channel::<Notification>();
        self.register_connection(&username, tx.clone());

        // Send any pending in-memory notifications immediately
        let pending = self.take_notifications(&username);
        tracing::info!(
            "[NotificationWS] {}: {} pending notifications to replay",
            username,
            pending.len()
        );
        for note in &pending {
            tracing::info!(
                "[NotificationWS] {}: replaying notification id={}",
                username,
                note.id
            );
            if let Ok(json) = serde_json::to_string(note) {
                if let Err(e) = ws.send(Message::Text(json.into())).await {
                    tracing::warn!(
                        "[NotificationWS] {}: failed to replay notification: {}",
                        username,
                        e
                    );
                    return;
                }
            }
        }
        tracing::info!("[NotificationWS] {}: pending replay complete", username);

        // Forward new notifications from the channel to the WebSocket
        let (mut ws_sender, mut ws_receiver) = ws.split();

        let fwd_username = username.clone();
        let forward_task = tokio::spawn(async move {
            tracing::info!("[NotificationWS] {}: forward task started", fwd_username);
            while let Some(note) = rx.recv().await {
                tracing::info!(
                    "[NotificationWS] {}: forwarding notification id={} type={:?}",
                    fwd_username,
                    note.id,
                    note.notification_type
                );
                if let Ok(json) = serde_json::to_string(&note) {
                    if let Err(e) = ws_sender.send(Message::Text(json.into())).await {
                        tracing::warn!(
                            "[NotificationWS] {}: forward task send error: {}",
                            fwd_username,
                            e
                        );
                        break;
                    }
                    tracing::info!(
                        "[NotificationWS] {}: forwarded notification id={}",
                        fwd_username,
                        note.id
                    );
                }
            }
            tracing::info!("[NotificationWS] {}: forward task ended", fwd_username);
        });

        // Drain any inbound messages until connection closes
        tracing::info!(
            "[NotificationWS] {}: listening for inbound messages",
            username
        );
        while let Some(msg) = ws_receiver.next().await {
            match msg {
                Ok(Message::Close(_)) => {
                    tracing::info!("[NotificationWS] {}: received close frame", username);
                    break;
                }
                Err(e) => {
                    tracing::warn!("[NotificationWS] {}: websocket error: {}", username, e);
                    break;
                }
                Ok(Message::Ping(_)) => {
                    tracing::info!("[NotificationWS] {}: received ping", username);
                }
                Ok(Message::Pong(_)) => {
                    tracing::info!("[NotificationWS] {}: received pong", username);
                }
                Ok(Message::Text(t)) => {
                    tracing::info!(
                        "[NotificationWS] {}: received unexpected text ({} bytes)",
                        username,
                        t.len()
                    );
                }
                Ok(Message::Binary(d)) => {
                    tracing::info!(
                        "[NotificationWS] {}: received unexpected binary ({} bytes)",
                        username,
                        d.len()
                    );
                }
            }
        }

        forward_task.abort();
        self.unregister_connection(&username, &tx);
        tracing::info!("[NotificationWS] {}: disconnected", username);
    }
}

impl Default for NotificationStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod home_server_tests {
    use super::validated_home_server;

    #[test]
    fn public_https_hosts_are_accepted() {
        assert!(validated_home_server("https://relay.example.com").is_ok());
        assert!(validated_home_server("https://relay.example.com/").is_ok());
        assert!(validated_home_server("https://93.184.216.34:8443").is_ok());
        assert!(validated_home_server("https://100.128.0.1").is_ok());
        assert!(validated_home_server("https://192.1.0.1").is_ok());
        assert!(validated_home_server("https://[2606:4700::1111]").is_ok());
    }

    #[test]
    fn local_and_private_targets_are_rejected() {
        for url in [
            "http://relay.example.com",
            "https://localhost",
            "https://relay.localhost",
            "https://relay.internal",
            "https://127.0.0.1",
            "https://10.1.2.3",
            "https://192.168.1.1",
            "https://169.254.169.254/latest",
            "https://100.64.0.1",
            "https://[::1]",
            "https://[fd00::1]",
            "https://[::ffff:10.0.0.1]",
            "https://relay",
            "https://printer.local",
            "https://[fe80::1]",
            "https://[::]",
            "https://0.1.2.3",
            "https://192.0.0.8",
            "https://203.0.113.5",
            "ftp://relay.example.com",
            "not a url",
        ] {
            assert!(
                validated_home_server(url).is_err(),
                "{url} should be rejected"
            );
        }
    }
}

#[cfg(test)]
mod delivery_tests {
    use super::*;

    #[tokio::test]
    async fn a_name_of_a_private_address_is_not_asked() {
        let own = reqwest::Url::parse("https://localhost/").unwrap();
        assert!(client_for(&own).await.is_err());
    }

    #[test]
    fn a_sign_in_lasts_an_hour() {
        let store = NotificationStore::new();
        assert!(!store.is_user_verified("ann"));
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        for (ago, verified) in [(0, true), (3500, true), (3601, false)] {
            let verified_at = now.as_secs() - ago;
            store
                .verified_users
                .insert("ann".into(), VerifiedUser { verified_at });
            assert_eq!(store.is_user_verified("ann"), verified, "{ago} s ago");
            assert!(!store.is_user_verified("bob"));
        }
    }

    #[test]
    fn a_notification_goes_to_every_connection_that_is_open() {
        let store = NotificationStore::new();
        let (first, mut to_first) = mpsc::unbounded_channel();
        let (second, mut to_second) = mpsc::unbounded_channel();
        assert!(!store.is_user_online("bob"));
        store.register_connection("bob", first.clone());
        store.register_connection("bob", second.clone());
        store.push_notification(note("1"));
        assert_eq!(to_first.try_recv().unwrap().id, "1");
        assert_eq!(to_second.try_recv().unwrap().id, "1");

        store.unregister_connection("bob", &first);
        assert!(store.is_user_online("bob") && !store.is_user_online("ann"));
        store.push_notification(note("2"));
        assert!(to_first.try_recv().is_err());
        assert_eq!(to_second.try_recv().unwrap().id, "2");
        store.unregister_connection("bob", &second);
        assert!(!store.is_user_online("bob"));
    }

    #[test]
    fn only_so_much_is_kept_for_one_person() {
        let store = NotificationStore::new();
        for number in 0..MAX_PENDING + 3 {
            store.push_notification(note(&number.to_string()));
        }
        let kept = store.take_notifications("bob");
        assert_eq!(kept.len(), MAX_PENDING);
        assert_eq!(kept[0].id, "3", "the oldest went");
    }

    fn note(id: &str) -> Notification {
        Notification {
            id: id.into(),
            notification_type: NotificationType::FriendRequest,
            from_username: "ann".into(),
            to_username: "bob".into(),
            from_home_server: None,
            message: String::new(),
            created_at: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    /// A store whose GitHub is `server`.
    async fn store(server: &MockServer) -> NotificationStore {
        // reqwest is built without a TLS provider: the relay installs one.
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let mut store = NotificationStore::new();
        store.github = server.uri();
        store
    }

    #[tokio::test]
    async fn a_token_github_accepts_verifies_its_user() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/user"))
            .and(header("Authorization", "Bearer good"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({ "login": "octo", "id": 42 })),
            )
            .expect(1)
            .mount(&server)
            .await;
        let store = store(&server).await;
        assert!(!store.is_user_verified("octo"));

        let (login, id) = store.verify_github_token("good").await.unwrap();
        assert_eq!((login.as_str(), id), ("octo", 42));
        assert!(store.is_user_verified("octo"));
        assert!(!store.is_user_verified("someone-else"));
    }

    #[tokio::test]
    async fn a_token_github_refuses_verifies_nobody() {
        let server = MockServer::start().await;
        Mock::given(path("/user"))
            .respond_with(
                ResponseTemplate::new(401)
                    .set_body_json(serde_json::json!({ "login": "octo", "id": 42 })),
            )
            .expect(1)
            .mount(&server)
            .await;
        let store = store(&server).await;
        let why = store.verify_github_token("bad").await.unwrap_err();
        assert!(why.to_string().contains("401"), "{why}");
        assert!(!store.is_user_verified("octo"));
    }

    #[test]
    fn a_verification_lasts_an_hour() {
        let store = NotificationStore::new();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        for (name, age) in [("fresh", 3500), ("old", 3601)] {
            let verified_at = now - age;
            store
                .verified_users
                .insert(name.to_owned(), VerifiedUser { verified_at });
        }
        assert!(store.is_user_verified("fresh"));
        assert!(!store.is_user_verified("old"));
    }
}
