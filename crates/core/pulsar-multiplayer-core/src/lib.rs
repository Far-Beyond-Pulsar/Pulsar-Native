//! Multiplayer session core: authentication, wire protocol messages, replication, session
//! types and the transport channel. `prelude` re-exports the commonly used items.

/// The clock: `std::time`, except in a browser, where reading it panics.
pub(crate) mod clock {
    #[cfg(not(target_arch = "wasm32"))]
    pub use std::time::{SystemTime, UNIX_EPOCH};
    #[cfg(target_arch = "wasm32")]
    pub use web_time::{SystemTime, UNIX_EPOCH};
}

pub mod auth;
pub mod protocol;
pub mod replication;
pub mod session;
pub mod transport;

pub mod prelude {
    pub use crate::auth::{AuthError, SessionAuth};
    pub use crate::protocol::{
        ChatMessage, CursorUpdate, FileChanged, FileChunk, FileManifest, JoinRequest,
        JoinedResponse, Kicked, LeaveRequest, LockDenied, LockGranted, P2pConnectionRequest,
        P2pConnectionResponse, PeerJoined, PeerLeft, PermissionDenied, PermissionGranted,
        ProtocolError, ReleaseLock, RequestFile, RequestLock, RequestPermission, SessionMessage,
        StateUpdate,
    };
    pub use crate::replication::Replicator;
    pub use crate::session::{
        FileChangeKind, ManifestEntry, ParticipantInfo, PeerProfile, Role, SessionInfo, SessionMode,
    };
    pub use crate::transport::{SessionChannel, SessionError};
}
