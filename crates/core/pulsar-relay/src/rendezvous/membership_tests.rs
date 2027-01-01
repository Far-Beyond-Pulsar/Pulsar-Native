//! Who is in a session, and who hears what is said in it.

use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::mpsc;

use super::{ClientMessage, Creation, RendezvousCoordinator, ServerMessage};
use crate::auth::AuthService;
use crate::config::Config;
use crate::limits::Limits;

/// One connection, with what the relay remembers of it.
struct Connection {
    tx: mpsc::Sender<ServerMessage>,
    rx: mpsc::Receiver<ServerMessage>,
    peer: Option<String>,
    session: Option<String>,
}

impl Connection {
    fn new() -> Self {
        let (tx, rx) = mpsc::channel(16);
        Self {
            tx,
            rx,
            peer: None,
            session: None,
        }
    }

    async fn says(&mut self, relay: &RendezvousCoordinator, message: Value) -> anyhow::Result<()> {
        let creation = Creation {
            limits: Arc::new(Limits::for_sessions()),
            client: None,
        };
        let message: ClientMessage = serde_json::from_value(message).unwrap();
        relay
            .handle_client_message(
                message,
                self.tx.clone(),
                &creation,
                &mut self.peer,
                &mut self.session,
            )
            .await
    }

    async fn join(&mut self, relay: &RendezvousCoordinator, peer: &str, token: &str) -> bool {
        let join = json!({
            "type": "join", "session_id": "s", "peer_id": peer, "join_token": token,
        });
        self.says(relay, join).await.is_ok()
    }

    async fn drops(&self, relay: &RendezvousCoordinator) {
        let (session, peer) = (self.session.as_ref().unwrap(), self.peer.as_ref().unwrap());
        relay.handle_peer_disconnect(session, peer, &self.tx).await;
    }

    /// Everything it was sent since the last time.
    fn hears(&mut self) -> Vec<Value> {
        std::iter::from_fn(|| self.rx.try_recv().ok())
            .map(|message| serde_json::to_value(message).unwrap())
            .collect()
    }
}

struct Room {
    relay: RendezvousCoordinator,
    token: String,
    host: Connection,
    ann: Connection,
    bob: Connection,
}

/// A session with a host and two guests, who have read all they were sent.
async fn room() -> Room {
    let config = Config::default();
    let auth = Arc::new(AuthService::new(&config).unwrap());
    let relay = RendezvousCoordinator::new(auth, config);
    let mut host = Connection::new();
    assert!(host.join(&relay, "host", "").await);
    let joined = host.hears().remove(0);
    let token = joined["join_token"].as_str().unwrap().to_owned();
    let (mut ann, mut bob) = (Connection::new(), Connection::new());
    assert!(ann.join(&relay, "ann", &token).await);
    assert!(bob.join(&relay, "bob", &token).await);
    for one in [&mut host, &mut ann, &mut bob] {
        one.hears();
    }
    Room {
        relay,
        token,
        host,
        ann,
        bob,
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum HeardBy {
    Host,
    Others,
    All,
}

/// Every message that is passed on, but for shared editing frames, as `peer`.
fn passed_on(peer: &str) -> Vec<(HeardBy, Value)> {
    use HeardBy::*;
    let messages = [
        (Host, json!({ "type": "request_file_manifest" })),
        (
            Host,
            json!({ "type": "request_files", "file_paths": ["a", "b"] }),
        ),
        (Host, json!({ "type": "request_project_tree" })),
        (Host, json!({ "type": "request_file", "file_path": "a" })),
        (
            Others,
            json!({ "type": "file_manifest", "manifest_json": "{}" }),
        ),
        (
            Others,
            json!({ "type": "files_chunk", "files_json": "[]", "chunk_index": 1, "total_chunks": 3 }),
        ),
        (
            Others,
            json!({ "type": "p2_p_connection_request", "public_ip": "198.51.100.7", "public_port": 7 }),
        ),
        (
            Others,
            json!({ "type": "p2_p_connection_response", "public_ip": "198.51.100.8", "public_port": 8 }),
        ),
        (Others, json!({ "type": "request_binary_proxy" })),
        (
            Others,
            json!({ "type": "binary_proxy_data", "sequence": 9, "is_git_protocol": true }),
        ),
        (
            Others,
            json!({ "type": "project_tree_response", "tree_json": "{}" }),
        ),
        (
            Others,
            json!({ "type": "file_chunk", "file_path": "a", "offset": 4, "data": [1, 2], "is_last": true }),
        ),
        (
            All,
            json!({ "type": "file_changed", "path": "a", "kind": "modified" }),
        ),
        (All, json!({ "type": "chat_message", "message": "hello" })),
    ];
    messages
        .into_iter()
        .map(|(heard, mut message)| {
            message["session_id"] = json!("s");
            message["peer_id"] = json!(peer);
            (heard, message)
        })
        .collect()
}

#[tokio::test]
async fn each_message_reaches_whom_it_is_for() {
    let mut r = room().await;
    for (heard, message) in passed_on("ann") {
        r.ann.says(&r.relay, message.clone()).await.unwrap();
        let (host, ann, bob) = (r.host.hears(), r.ann.hears(), r.bob.hears());
        let counts = (host.len(), ann.len(), bob.len());
        let expected = match heard {
            HeardBy::Host => (1, 0, 0),
            HeardBy::Others => (1, 0, 1),
            HeardBy::All => (1, 1, 1),
        };
        assert_eq!(counts, expected, "{message}");

        // The same message, from whom it came.
        let mut got = host[0].clone();
        let got = got.as_object_mut().unwrap();
        got.remove("timestamp");
        let from = got.remove("from_peer_id").or_else(|| got.remove("peer_id"));
        assert_eq!(from, Some(json!("ann")), "{message}");
        let mut sent = message.clone();
        sent.as_object_mut().unwrap().remove("peer_id");
        assert_eq!(Value::Object(got.clone()), sent);
    }
}

#[tokio::test]
async fn nobody_speaks_for_somebody_else() {
    let mut r = room().await;
    let mut stranger = Connection::new();
    let mut messages: Vec<Value> = passed_on("host").into_iter().map(|(_, m)| m).collect();
    messages.extend([
        json!({ "type": "leave", "session_id": "s", "peer_id": "host" }),
        json!({ "type": "kick_user", "session_id": "s", "peer_id": "host", "target_peer_id": "bob" }),
        json!({ "type": "collab_frame", "session_id": "s", "peer_id": "host", "lane": 0, "data": "" }),
    ]);
    for mut message in messages {
        assert!(r.ann.says(&r.relay, message.clone()).await.is_err());
        assert!(stranger.says(&r.relay, message.clone()).await.is_err());
        // Nor for themselves in a session they did not join.
        message["peer_id"] = json!("ann");
        message["session_id"] = json!("other");
        assert!(r.ann.says(&r.relay, message).await.is_err());
        for one in [&mut r.host, &mut r.ann, &mut r.bob] {
            assert_eq!(one.hears(), Vec::<Value>::new());
        }
    }
    assert_eq!(r.relay.session("s").unwrap().peer_count(), 3);
}

fn kick(by: &str, whom: &str) -> Value {
    json!({ "type": "kick_user", "session_id": "s", "peer_id": by, "target_peer_id": whom })
}

#[tokio::test]
async fn only_the_host_kicks() {
    let mut r = room().await;
    r.ann.says(&r.relay, kick("ann", "bob")).await.unwrap();
    r.ann.says(&r.relay, kick("ann", "host")).await.unwrap();
    assert_eq!(r.relay.session("s").unwrap().peer_count(), 3);
    assert!(r.host.hears().is_empty() && r.bob.hears().is_empty());

    r.host.says(&r.relay, kick("host", "nobody")).await.unwrap();
    assert!(r.bob.hears().is_empty());

    r.host.says(&r.relay, kick("host", "bob")).await.unwrap();
    let left = json!({ "type": "peer_left", "session_id": "s", "peer_id": "bob" });
    assert_eq!(r.host.hears(), [left.clone()]);
    assert_eq!(r.ann.hears(), [left]);
    assert_eq!(
        r.bob.hears(),
        [json!({ "type": "kicked", "session_id": "s", "reason": "Kicked by host" })]
    );
    assert!(r.relay.session("s").unwrap().get_peer("bob").is_none());
}

/// Their connection is still open: only they can close it.
#[tokio::test]
async fn whoever_was_kicked_is_not_heard_any_more() {
    let mut r = room().await;
    r.host.says(&r.relay, kick("host", "bob")).await.unwrap();
    r.host.hears();
    for (_, message) in passed_on("bob") {
        let refused = r.bob.says(&r.relay, message.clone()).await;
        assert!(refused.is_err(), "{message}");
    }
    let frame = json!({ "type": "collab_frame", "session_id": "s", "peer_id": "bob", "lane": 0, "data": "" });
    assert!(r.bob.says(&r.relay, frame).await.is_err());
    assert_eq!(r.host.hears(), Vec::<Value>::new());

    // Their connection is still answered.
    r.bob.hears();
    r.bob
        .says(&r.relay, json!({ "type": "ping" }))
        .await
        .unwrap();
    assert_eq!(r.bob.hears(), [json!({ "type": "pong" })]);

    // Leaving and closing change nothing now, and are no mistake.
    let leave = json!({ "type": "leave", "session_id": "s", "peer_id": "bob" });
    r.bob.says(&r.relay, leave).await.unwrap();
    r.bob.drops(&r.relay).await;
    assert_eq!(r.host.hears(), Vec::<Value>::new());
}

/// Somebody leaves and joins again before their first connection has closed.
#[tokio::test]
async fn an_old_connection_does_not_take_its_peer_out_when_it_closes() {
    let mut r = room().await;
    let leave = json!({ "type": "leave", "session_id": "s", "peer_id": "bob" });
    r.bob.says(&r.relay, leave.clone()).await.unwrap();
    let mut again = Connection::new();
    assert!(again.join(&r.relay, "bob", &r.token).await);
    r.host.hears();

    r.bob.says(&r.relay, leave).await.unwrap();
    r.bob.drops(&r.relay).await;
    assert_eq!(r.host.hears(), Vec::<Value>::new());
    assert!(r.relay.session("s").unwrap().get_peer("bob").is_some());

    again.drops(&r.relay).await;
    let left = json!({ "type": "peer_left", "session_id": "s", "peer_id": "bob" });
    assert_eq!(r.host.hears(), [left]);
}

/// Who reads nothing can be kicked, and stops nobody else meanwhile.
#[tokio::test]
async fn whoever_reads_nothing_is_kicked_all_the_same() {
    let mut r = room().await;
    while r.bob.tx.try_send(ServerMessage::Pong).is_ok() {}
    let relay = r.relay.clone();
    let kicked = r.host.says(&r.relay, kick("host", "bob"));
    let others = async {
        tokio::task::yield_now().await;
        assert!(relay.session("s").unwrap().get_peer("bob").is_none());
        // Of every part of the map: none is locked.
        for number in 0..1000 {
            let locked = relay.sessions.try_entry(number.to_string()).is_none();
            assert!(!locked, "the relay waits on somebody who reads nothing");
        }
    };
    let both = async { tokio::join!(kicked, others) };
    let (kicked, ()) = tokio::time::timeout(Duration::from_secs(10), both)
        .await
        .expect("the kick ends");
    kicked.unwrap();
}

#[tokio::test]
async fn a_join_token_is_for_one_session_and_a_peer_for_one_connection() {
    let mut r = room().await;
    let mut other = Connection::new();
    for (session, peer, token) in [
        ("s", "carol", ""),
        ("s", "carol", "nonsense"),
        ("other", "carol", r.token.as_str()),
        ("s", "bob", r.token.as_str()),
        ("s", "host", r.token.as_str()),
    ] {
        let join = json!({
            "type": "join", "session_id": session, "peer_id": peer, "join_token": token,
        });
        let refused = other.says(&r.relay, join).await;
        assert!(refused.is_err(), "{session} {peer} {token}");
        assert_eq!(other.hears()[0]["type"], "error");
        assert!(other.peer.is_none() && other.session.is_none());
    }
    assert!(
        !r.bob.join(&r.relay, "carol", &r.token).await,
        "a second time"
    );
    assert_eq!(r.relay.session("s").unwrap().peer_count(), 3);

    assert!(other.join(&r.relay, "carol", &r.token).await);
    let joined = other.hears().remove(0);
    assert_eq!(
        joined["participants"],
        json!(["host", "ann", "bob", "carol"])
    );
    assert_eq!(
        joined["join_token"],
        Value::Null,
        "only who created it gets one"
    );
    assert_eq!(r.host.hears()[0]["type"], "peer_joined");
}
