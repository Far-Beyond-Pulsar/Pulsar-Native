use std::sync::Arc;

use async_trait::async_trait;
use serde_json::json;
use tokio::sync::mpsc;

use pulsar_multiplayer_core::protocol::*;
use pulsar_multiplayer_core::replication::Replicator;
use pulsar_multiplayer_core::session::*;
use pulsar_multiplayer_core::transport::{SessionChannel, SessionError};

struct TestChannel {
    tx: mpsc::UnboundedSender<SessionMessage>,
    rx: tokio::sync::Mutex<mpsc::UnboundedReceiver<SessionMessage>>,
}

impl TestChannel {
    fn new() -> Arc<Self> {
        let (tx, rx) = mpsc::unbounded_channel();
        Arc::new(Self {
            tx,
            rx: tokio::sync::Mutex::new(rx),
        })
    }
}

#[async_trait]
impl SessionChannel for TestChannel {
    async fn send(&self, msg: SessionMessage) -> Result<(), SessionError> {
        self.tx
            .send(msg)
            .map_err(|_| SessionError::ConnectionClosed)
    }

    async fn recv(&self) -> Result<SessionMessage, SessionError> {
        self.rx
            .lock()
            .await
            .recv()
            .await
            .ok_or(SessionError::ConnectionClosed)
    }

    fn is_connected(&self) -> bool {
        true
    }

    async fn close(&self) -> Result<(), SessionError> {
        Ok(())
    }
}

/// The groups `message` says it is in.
fn groups(message: &SessionMessage) -> Vec<&'static str> {
    [
        ("lifecycle", message.is_lifecycle()),
        ("presence", message.is_presence()),
        ("file_sync", message.is_file_sync()),
        ("replication", message.is_replication()),
        ("error", message.is_error()),
    ]
    .into_iter()
    .filter_map(|(name, is_in)| is_in.then_some(name))
    .collect()
}

#[test]
fn every_message_keeps_its_kind_and_group_over_the_wire() {
    let element_id = || "elem-1".to_owned();
    let peer_id = || "peer-1".to_owned();
    let path = || "src/main.rs".to_owned();
    let permission = || "write".to_owned();
    let session = SessionInfo {
        id: "sess-1".into(),
        host_id: peer_id(),
        participants: vec![],
        created_at: 1000,
        mode: SessionMode::P2P { relay_url: None },
        metadata: Default::default(),
    };
    let peer = ParticipantInfo {
        peer_id: peer_id(),
        role: Role::Editor,
        display_name: None,
        avatar_url: None,
        joined_at: 1001,
        last_seen: 1001,
    };

    let lifecycle: &[&str] = &["lifecycle"];
    let presence: &[&str] = &["presence"];
    let file_sync: &[&str] = &["file_sync"];
    let replication: &[&str] = &["replication"];
    let cases = [
        (
            SessionMessage::Join(JoinRequest {
                session_id: "sess-1".into(),
                display_name: None,
                token: None,
            }),
            "join",
            lifecycle,
        ),
        (
            SessionMessage::Joined(JoinedResponse {
                session,
                your_peer_id: peer_id(),
            }),
            "joined",
            lifecycle,
        ),
        (
            SessionMessage::Leave(LeaveRequest { reason: None }),
            "leave",
            lifecycle,
        ),
        (
            SessionMessage::PeerJoined(PeerJoined { peer }),
            "peer_joined",
            lifecycle,
        ),
        (
            SessionMessage::PeerLeft(PeerLeft {
                peer_id: peer_id(),
                reason: None,
            }),
            "peer_left",
            lifecycle,
        ),
        (
            SessionMessage::Kicked(Kicked {
                reason: "banned".into(),
            }),
            "kicked",
            lifecycle,
        ),
        (SessionMessage::Ping, "ping", &[]),
        (SessionMessage::Pong, "pong", &[]),
        (
            SessionMessage::Chat(ChatMessage {
                sender_id: peer_id(),
                sender_name: None,
                text: "Hello!".into(),
                timestamp: 2000,
            }),
            "chat",
            presence,
        ),
        (
            SessionMessage::CursorUpdate(CursorUpdate {
                peer_id: peer_id(),
                path: Some(path()),
                line: 42,
                column: 7,
            }),
            "cursor_update",
            presence,
        ),
        (
            SessionMessage::FileChanged(FileChanged {
                path: path(),
                kind: FileChangeKind::Modified,
            }),
            "file_changed",
            file_sync,
        ),
        (
            SessionMessage::RequestFileManifest,
            "request_file_manifest",
            file_sync,
        ),
        (
            SessionMessage::FileManifest(FileManifest { entries: vec![] }),
            "file_manifest",
            file_sync,
        ),
        (
            SessionMessage::RequestFile(RequestFile {
                path: path(),
                offset: Some(0),
            }),
            "request_file",
            file_sync,
        ),
        (
            SessionMessage::FileChunk(FileChunk {
                path: path(),
                offset: 0,
                data: vec![0, 1, 2, 3],
                is_last: true,
            }),
            "file_chunk",
            file_sync,
        ),
        (
            SessionMessage::StateUpdate(StateUpdate {
                element_id: element_id(),
                state: json!({"x": 10}),
                timestamp: 3000,
            }),
            "state_update",
            replication,
        ),
        (
            SessionMessage::RequestLock(RequestLock {
                element_id: element_id(),
                peer_id: None,
            }),
            "request_lock",
            replication,
        ),
        (
            SessionMessage::ReleaseLock(ReleaseLock {
                element_id: element_id(),
            }),
            "release_lock",
            replication,
        ),
        (
            SessionMessage::LockGranted(LockGranted {
                element_id: element_id(),
                peer_id: peer_id(),
            }),
            "lock_granted",
            replication,
        ),
        (
            SessionMessage::LockDenied(LockDenied {
                element_id: element_id(),
                peer_id: peer_id(),
                reason: "already locked".into(),
            }),
            "lock_denied",
            replication,
        ),
        (
            SessionMessage::RequestPermission(RequestPermission {
                element_id: element_id(),
                permission: permission(),
            }),
            "request_permission",
            replication,
        ),
        (
            SessionMessage::PermissionGranted(PermissionGranted {
                element_id: element_id(),
                permission: permission(),
            }),
            "permission_granted",
            replication,
        ),
        (
            SessionMessage::PermissionDenied(PermissionDenied {
                element_id: element_id(),
                permission: permission(),
                reason: "not authorized".into(),
            }),
            "permission_denied",
            replication,
        ),
        (
            SessionMessage::P2pConnectionRequest(P2pConnectionRequest {
                session_id: "sess-1".into(),
                sdp: "v=0...".into(),
                candidate: None,
            }),
            "p2p_connection_request",
            &[],
        ),
        (
            SessionMessage::P2pConnectionResponse(P2pConnectionResponse {
                session_id: "sess-1".into(),
                sdp: None,
                candidate: None,
            }),
            "p2p_connection_response",
            &[],
        ),
        (
            SessionMessage::Error(ProtocolError {
                code: "AUTH_FAILED".into(),
                message: "Invalid token".into(),
            }),
            "error",
            &["error"],
        ),
    ];

    for (message, kind, group) in cases {
        let wire = serde_json::to_value(&message).unwrap();
        let back: SessionMessage = serde_json::from_value(wire.clone()).unwrap();
        assert_eq!(back.kind(), kind);
        assert_eq!(groups(&back), group, "{kind}");
        assert_eq!(serde_json::to_value(&back).unwrap(), wire, "{kind}");
    }
}

#[test]
fn test_role_can_write() {
    assert!(Role::Host.can_write());
    assert!(Role::Editor.can_write());
    assert!(!Role::Observer.can_write());
}

#[test]
fn test_role_capabilities() {
    let host = [
        "create_session",
        "close_session",
        "edit",
        "read",
        "invite",
        "kick",
    ];
    assert_eq!(Role::Host.capabilities(), host);
    assert_eq!(Role::Editor.capabilities(), ["edit", "read"]);
    assert_eq!(Role::Observer.capabilities(), ["read"]);
}

#[test]
fn test_file_change_kind() {
    let cases = [
        (FileChangeKind::Created, "created"),
        (FileChangeKind::Modified, "modified"),
        (FileChangeKind::Deleted, "deleted"),
    ];

    for (kind, wire_value) in cases {
        assert_eq!(serde_json::to_value(kind).unwrap(), json!(wire_value));
        assert_eq!(
            serde_json::from_value::<FileChangeKind>(json!(wire_value)).unwrap(),
            kind
        );
    }
}

struct TestReplicator {
    state: serde_json::Value,
    chan: Option<Arc<dyn SessionChannel>>,
}

#[async_trait]
impl Replicator for TestReplicator {
    fn replication_id(&self) -> &str {
        "elem-1"
    }

    fn serialize_state(&self) -> Result<serde_json::Value, String> {
        Ok(self.state.clone())
    }

    fn deserialize_state(&mut self, state: serde_json::Value) -> Result<(), String> {
        self.state = state;
        Ok(())
    }

    fn channel(&self) -> Option<Arc<dyn SessionChannel>> {
        self.chan.clone()
    }

    fn set_channel(&mut self, channel: Arc<dyn SessionChannel>) {
        self.chan = Some(channel);
    }

    fn on_session_end(&mut self) {
        self.chan = None;
    }
}

#[tokio::test]
async fn a_replicator_sends_its_state_once_the_session_started() {
    let mut replicator = TestReplicator {
        state: json!({"x": 1}),
        chan: None,
    };
    assert!(replicator.sync_state().await.is_err());

    let channel = TestChannel::new();
    replicator.on_session_start(channel.clone());
    replicator.sync_state().await.unwrap();

    // Closed, so that a message that was not sent fails instead of waiting.
    channel.rx.lock().await.close();
    let SessionMessage::StateUpdate(update) = channel.recv().await.unwrap() else {
        panic!("not a state update");
    };
    assert_eq!(update.element_id, "elem-1");
    assert_eq!(update.state, json!({"x": 1}));
}

#[tokio::test]
async fn test_replicator_apply_remote_update() {
    let mut replicator = TestReplicator {
        state: json!({"x": 1}),
        chan: None,
    };

    replicator
        .apply_remote_update(json!({"x": 42, "y": 99}))
        .await
        .unwrap();

    assert_eq!(replicator.state, json!({"x": 42, "y": 99}));
}
