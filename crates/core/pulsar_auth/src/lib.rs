//! GitHub device-flow authentication and local credential/profile caching.
//!
//! Owns: the GitHub OAuth device flow (`start_device_flow`, `poll_device_flow`,
//! `wait_for_device_flow_token`), fetching the signed-in user's profile
//! (`fetch_profile`), and persisting the access token (OS keyring with a
//! plain-file fallback) and the cached `AuthProfile` in the Pulsar data dir.
//!
//! Entry points: `restore_session_from_storage` at startup, the device-flow
//! functions to sign in, `sign_out` to clear all stored state, and the
//! `github_client_*_from_env` helpers for configuration.
//!
//! Must not depend on: any UI crate, `engine_state`, or the friends/relay
//! crates. Higher layers (`friends_engine`, `ui_*`) depend on this crate, never
//! the reverse. Pure response parsing lives in private helpers so it can be
//! tested without network access.
//!
//! A web build has the types only: it has no credential store and signs
//! nobody in.

#![cfg_attr(test, expect(clippy::disallowed_methods))]

#[cfg(not(target_arch = "wasm32"))]
mod native;
#[cfg(not(target_arch = "wasm32"))]
pub use native::*;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AuthProfile {
    pub github_user_id: u64,
    pub login: String,
    pub display_name: Option<String>,
    pub avatar_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeviceCodeResponse {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    #[serde(default)]
    pub expires_in: u64,
    #[serde(default)]
    pub interval: u64,
}

#[derive(Debug, Clone)]
pub enum DevicePollState {
    Pending,
    SlowDown,
    Authorized(String),
}
