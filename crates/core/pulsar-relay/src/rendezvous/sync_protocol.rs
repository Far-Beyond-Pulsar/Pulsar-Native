//! Wire protocol types: ClientMessage, ServerMessage, CandidateDto

use pulsar_multiplayer_core::session::PeerProfile;
use serde::{Deserialize, Serialize};

#[derive(derive_more::Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    /// Join a session
    Join {
        session_id: String,
        peer_id: String,
        #[debug(skip)]
        join_token: String,
        #[serde(default)]
        display_name: Option<String>,
        #[serde(default)]
        avatar_url: Option<String>,
        #[serde(default)]
        github_login: Option<String>,
    },
    /// Leave a session
    Leave { session_id: String, peer_id: String },
    /// Kick a user (host only)
    KickUser {
        session_id: String,
        peer_id: String,
        target_peer_id: String,
    },
    /// Chat message
    ChatMessage {
        session_id: String,
        peer_id: String,
        message: String,
    },
    /// Request file manifest from host
    RequestFileManifest { session_id: String, peer_id: String },
    /// Send file manifest (host response)
    FileManifest {
        session_id: String,
        peer_id: String,
        manifest_json: String,
    },
    /// Request specific files
    RequestFiles {
        session_id: String,
        peer_id: String,
        file_paths: Vec<String>,
    },
    /// Send file data chunk
    FilesChunk {
        session_id: String,
        peer_id: String,
        files_json: String,
        chunk_index: usize,
        total_chunks: usize,
    },
    /// File change notification
    FileChanged {
        session_id: String,
        peer_id: String,
        path: String,
        kind: String,
    },
    /// One frame of a shared editing session (the `collab` crate's protocol),
    /// opaque to the relay. A guest's frame goes to the host; the host names
    /// the guest it answers in `to_peer_id`, or leaves it out to tell everyone.
    CollabFrame {
        session_id: String,
        peer_id: String,
        #[serde(default)]
        to_peer_id: Option<String>,
        lane: u8,
        /// The frame's bytes, base64.
        data: String,
    },
    /// P2P connection negotiation
    P2PConnectionRequest {
        session_id: String,
        peer_id: String,
        public_ip: String,
        public_port: u16,
    },
    P2PConnectionResponse {
        session_id: String,
        peer_id: String,
        public_ip: String,
        public_port: u16,
    },
    /// Binary proxy mode (raw bytes, no JSON)
    RequestBinaryProxy { session_id: String, peer_id: String },
    BinaryProxyData {
        session_id: String,
        peer_id: String,
        sequence: u64,
        is_git_protocol: bool,
    },
    /// Git sync messages
    RequestProjectTree { session_id: String, peer_id: String },
    ProjectTreeResponse {
        session_id: String,
        peer_id: String,
        tree_json: String,
    },
    /// Single-file transfer: ask the host for one file
    RequestFile {
        session_id: String,
        peer_id: String,
        file_path: String,
    },
    FileChunk {
        session_id: String,
        peer_id: String,
        file_path: String,
        offset: u64,
        data: Vec<u8>,
        is_last: bool,
    },
    /// Heartbeat / keepalive
    Ping,
}

impl ClientMessage {
    /// What the message asks for, as the latency metric names it.
    pub(crate) fn kind(&self) -> &'static str {
        match self {
            Self::Join { .. } => "join",
            Self::Leave { .. } => "leave",
            Self::KickUser { .. } => "kick_user",
            Self::ChatMessage { .. } => "chat_message",
            Self::RequestFileManifest { .. } => "request_file_manifest",
            Self::FileManifest { .. } => "file_manifest",
            Self::RequestFiles { .. } => "request_files",
            Self::FilesChunk { .. } => "files_chunk",
            Self::FileChanged { .. } => "file_changed",
            Self::CollabFrame { .. } => "collab_frame",
            Self::P2PConnectionRequest { .. } => "p2p_connection_request",
            Self::P2PConnectionResponse { .. } => "p2p_connection_response",
            Self::RequestBinaryProxy { .. } => "request_binary_proxy",
            Self::BinaryProxyData { .. } => "binary_proxy_data",
            Self::RequestProjectTree { .. } => "request_project_tree",
            Self::ProjectTreeResponse { .. } => "project_tree_response",
            Self::RequestFile { .. } => "request_file",
            Self::FileChunk { .. } => "file_chunk",
            Self::Ping { .. } => "ping",
        }
    }
}

/// Messages sent FROM server TO client
#[derive(derive_more::Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    /// Confirmation that client joined
    Joined {
        session_id: String,
        peer_id: String,
        participants: Vec<String>,
        #[serde(default)]
        #[debug(skip)]
        join_token: Option<String>,
        #[serde(default)]
        participant_profiles: Option<Vec<PeerProfile>>,
    },
    /// Another peer joined
    PeerJoined {
        session_id: String,
        peer_id: String,
        #[serde(default)]
        profile: Option<PeerProfile>,
    },
    /// A peer left
    PeerLeft { session_id: String, peer_id: String },
    /// You were kicked from the session
    Kicked { session_id: String, reason: String },
    /// Chat message (relayed)
    ChatMessage {
        session_id: String,
        peer_id: String,
        message: String,
        timestamp: u64,
    },
    /// File manifest request (relayed from guest to host)
    RequestFileManifest {
        session_id: String,
        from_peer_id: String,
    },
    /// File manifest response (relayed from host to guest)
    FileManifest {
        session_id: String,
        from_peer_id: String,
        manifest_json: String,
    },
    /// File request (relayed from guest to host)
    RequestFiles {
        session_id: String,
        from_peer_id: String,
        file_paths: Vec<String>,
    },
    /// Files chunk (relayed from host to guest)
    FilesChunk {
        session_id: String,
        from_peer_id: String,
        files_json: String,
        chunk_index: usize,
        total_chunks: usize,
    },
    /// File change notification
    FileChanged {
        session_id: String,
        from_peer_id: String,
        path: String,
        kind: String,
    },
    /// A shared editing frame, relayed (see `ClientMessage::CollabFrame`).
    CollabFrame {
        session_id: String,
        from_peer_id: String,
        lane: u8,
        data: String,
    },
    /// P2P connection negotiation (relayed)
    P2PConnectionRequest {
        session_id: String,
        from_peer_id: String,
        public_ip: String,
        public_port: u16,
    },
    P2PConnectionResponse {
        session_id: String,
        from_peer_id: String,
        public_ip: String,
        public_port: u16,
    },
    /// Binary proxy (relayed)
    RequestBinaryProxy {
        session_id: String,
        from_peer_id: String,
    },
    BinaryProxyData {
        session_id: String,
        from_peer_id: String,
        sequence: u64,
        is_git_protocol: bool,
    },
    /// Git sync messages (relayed)
    RequestProjectTree {
        session_id: String,
        from_peer_id: String,
    },
    ProjectTreeResponse {
        session_id: String,
        from_peer_id: String,
        tree_json: String,
    },
    /// Single-file transfer: one file, in chunks
    RequestFile {
        session_id: String,
        from_peer_id: String,
        file_path: String,
    },
    FileChunk {
        session_id: String,
        from_peer_id: String,
        file_path: String,
        offset: u64,
        data: Vec<u8>,
        is_last: bool,
    },
    /// Heartbeat response
    Pong,
    /// Error message
    Error { message: String },
}

/// Candidate DTO for serialization
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CandidateDto {
    pub ip: String,
    pub port: u16,
    pub proto: String,
    pub priority: u32,
    pub candidate_type: String,
}
