//! HTTP-backed filesystem provider for `pulsar-studio` servers.
//!
//! [`RemoteFsProvider`] talks to the file API that `pulsar-studio` exposes under
//! `/api/v1/workspaces/:id/files/…`.  All operations are synchronous (blocking)
//! so they can be used from any thread without an async runtime.

use anyhow::{bail, Context as _, Result};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;
use tracing::debug;

use super::provider_trait::{FsEntry, FsMetadata, FsProvider, ManifestEntry};
use crate::{events, FsChangeKind};

// ── Wire types ─────────────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct ApiDirEntry {
    name: String,
    is_dir: bool,
    size: u64,
    modified: Option<u64>,
}

#[derive(Debug, Deserialize)]
struct ApiReadResponse {
    /// Base64-encoded file contents.
    content: String,
}

#[derive(Debug, Serialize)]
struct ApiWriteRequest<'a> {
    /// Base64-encoded file contents.
    content: &'a str,
}

#[derive(Debug, Serialize)]
struct ApiRenameRequest {
    from: String,
    to: String,
}

#[derive(Debug, Deserialize)]
struct ApiExistsResponse {
    exists: bool,
}

#[derive(Debug, Deserialize)]
struct ApiStatResponse {
    is_dir: bool,
    size: u64,
    modified: Option<u64>,
}

// ── RemoteConfig ──────────────────────────────────────────────────────────────

/// Connection details required to reach a `pulsar-studio` server over HTTP.
#[derive(derive_more::Debug, Clone)]
pub struct RemoteConfig {
    /// Base HTTP URL, e.g. `http://studio.example.com:7700`.
    pub server_url: String,
    /// UUID of the workspace on the host server.
    pub workspace_id: String,
    /// UUID of the environment (room) on the host server.
    /// File operations always go through environment-scoped endpoints so that
    /// changes appear in the web dashboard's per-environment file view.
    pub environment_id: String,
    /// Optional Bearer token for password-protected servers.
    #[debug(skip)]
    pub auth_token: Option<String>,
}

impl RemoteConfig {
    /// Parse a `cloud+pulsar://HOST/PROJECT_ID[/optional/subpath]` path.
    ///
    /// Returns `None` when the scheme does not match.
    pub fn from_cloud_path(path: &Path) -> Option<Self> {
        let s = path.to_string_lossy().replace('\\', "/");
        let without_scheme = s.strip_prefix("cloud+pulsar://")?;
        let slash = without_scheme.find('/')?;
        let host = &without_scheme[..slash];
        let rest = &without_scheme[slash + 1..];
        let workspace_id_end = rest.find('/').unwrap_or(rest.len());
        let workspace_id = rest[..workspace_id_end].to_string();
        if workspace_id.is_empty() {
            return None;
        }
        // `workspace_id_end + 1` is past the end when the path stops at the
        // workspace id; slicing would panic, `get` yields `None`.
        let remaining = rest.get(workspace_id_end + 1..).unwrap_or("");
        let environment_id = if remaining.is_empty() {
            return None;
        } else {
            let eid_end = remaining.find('/').unwrap_or(remaining.len());
            remaining[..eid_end].to_string()
        };
        Some(RemoteConfig {
            server_url: format!("http://{}", host),
            workspace_id,
            environment_id,
            auth_token: None,
        })
    }

    /// Builder-style setter for the auth token.
    pub fn with_token(mut self, token: Option<String>) -> Self {
        self.auth_token = token;
        self
    }
}

// ── RemoteFsProvider ──────────────────────────────────────────────────────────

/// HTTP-backed [`FsProvider`] that reads and writes files on a `pulsar-studio`.
pub struct RemoteFsProvider {
    config: Arc<RemoteConfig>,
    agent: ureq::Agent,
}

impl RemoteFsProvider {
    pub fn new(config: RemoteConfig) -> Self {
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(std::time::Duration::from_secs(30)))
            .build()
            .new_agent();
        Self {
            config: Arc::new(config),
            agent,
        }
    }

    // ── Internal helpers ──────────────────────────────────────────────────────

    fn files_base(&self) -> String {
        format!(
            "{}/api/v1/workspaces/{}/environments/{}/files",
            self.config.server_url, self.config.workspace_id, self.config.environment_id
        )
    }

    /// Inject the `Authorization` header when the config carries a token.
    fn auth<B>(&self, req: ureq::RequestBuilder<B>) -> ureq::RequestBuilder<B> {
        if let Some(ref tok) = self.config.auth_token {
            req.header("Authorization", format!("Bearer {}", tok))
        } else {
            req
        }
    }

    /// Convert `path` to a forward-slash-separated string relative to the
    /// environment root, stripping `cloud+pulsar://HOST/WORKSPACE_ID/ENVIRONMENT_ID`.
    ///
    /// Also rejects path-traversal attempts (`..`).
    fn to_rel(&self, path: &Path) -> Result<String> {
        let s = path.to_string_lossy().replace('\\', "/");

        let rel = if let Some(tail) = s.strip_prefix("cloud+pulsar://") {
            // Strip HOST / WORKSPACE_ID / ENVIRONMENT_ID / to get the bare relative path.
            let after_host = tail.find('/').map(|i| &tail[i + 1..]).unwrap_or("");
            let after_proj = after_host
                .find('/')
                .map(|i| &after_host[i + 1..])
                .unwrap_or("");
            let after_env = after_proj
                .find('/')
                .map(|i| &after_proj[i + 1..])
                .unwrap_or("");
            after_env.to_string()
        } else {
            s
        };

        if rel.split('/').any(|seg| seg == "..") {
            bail!("Path traversal not allowed: {}", path.display());
        }

        Ok(rel)
    }

    fn encode(s: &str) -> String {
        urlencoding::encode(s).into_owned()
    }
}

impl FsProvider for RemoteFsProvider {
    fn read_file(&self, path: &Path) -> Result<Vec<u8>> {
        let rel = self.to_rel(path)?;
        debug!("RemoteFs: read_file {rel:?}");
        let url = format!("{}?path={}", self.files_base(), Self::encode(&rel));
        let mut resp = self
            .auth(self.agent.get(&url))
            .call()
            .context("RemoteFs read HTTP call failed")?;
        let body: ApiReadResponse = resp
            .body_mut()
            .read_json()
            .context("RemoteFs read: JSON parse error")?;
        decode_b64(&body.content)
    }

    fn write_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        let rel = self.to_rel(path)?;
        debug!("RemoteFs: write_file {rel:?} ({} bytes)", content.len());
        let url = format!("{}?path={}", self.files_base(), Self::encode(&rel));
        let b64 = encode_b64(content);
        let body = ApiWriteRequest { content: &b64 };
        self.auth(self.agent.put(&url))
            .send_json(body)
            .context("RemoteFs write HTTP call failed")?;
        events::emit(path.to_path_buf(), FsChangeKind::Modified);
        Ok(())
    }

    fn create_file(&self, path: &Path, content: &[u8]) -> Result<()> {
        let rel = self.to_rel(path)?;
        debug!("RemoteFs: create_file {rel:?}");
        let url = format!(
            "{}?path={}&create=true",
            self.files_base(),
            Self::encode(&rel)
        );
        let b64 = encode_b64(content);
        let body = ApiWriteRequest { content: &b64 };
        self.auth(self.agent.put(&url))
            .send_json(body)
            .context("RemoteFs create HTTP call failed")?;
        events::emit(path.to_path_buf(), FsChangeKind::Created);
        Ok(())
    }

    fn delete_path(&self, path: &Path) -> Result<()> {
        let rel = self.to_rel(path)?;
        debug!("RemoteFs: delete_path {rel:?}");
        let url = format!("{}?path={}", self.files_base(), Self::encode(&rel));
        self.auth(self.agent.delete(&url))
            .call()
            .context("RemoteFs delete HTTP call failed")?;
        events::emit(path.to_path_buf(), FsChangeKind::Deleted);
        Ok(())
    }

    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        let from_rel = self.to_rel(from)?;
        let to_rel = self.to_rel(to)?;
        debug!("RemoteFs: rename {from_rel:?} -> {to_rel:?}");
        let url = format!("{}/rename", self.files_base());
        let body = ApiRenameRequest {
            from: from_rel,
            to: to_rel,
        };
        self.auth(self.agent.post(&url))
            .send_json(&body)
            .context("RemoteFs rename HTTP call failed")?;
        events::emit_move(
            from.to_path_buf(),
            to.to_path_buf(),
            events::FsEventSource::Remote,
        );
        Ok(())
    }

    fn list_dir(&self, path: &Path) -> Result<Vec<FsEntry>> {
        let rel = self.to_rel(path)?;
        debug!("RemoteFs: list_dir {rel:?}");
        let url = if rel.is_empty() {
            format!("{}/list", self.files_base())
        } else {
            format!("{}/list?path={}", self.files_base(), Self::encode(&rel))
        };
        let mut resp = self
            .auth(self.agent.get(&url))
            .call()
            .context("RemoteFs list HTTP call failed")?;
        let entries: Vec<ApiDirEntry> = resp
            .body_mut()
            .read_json()
            .context("RemoteFs list: JSON parse error")?;
        Ok(entries
            .into_iter()
            .map(|e| FsEntry {
                name: e.name,
                is_dir: e.is_dir,
                size: e.size,
                modified: e.modified,
            })
            .collect())
    }

    fn create_dir_all(&self, path: &Path) -> Result<()> {
        let rel = self.to_rel(path)?;
        debug!("RemoteFs: create_dir_all {rel:?}");
        let url = format!("{}/mkdir?path={}", self.files_base(), Self::encode(&rel));
        self.auth(self.agent.post(&url))
            .send_empty()
            .context("RemoteFs mkdir HTTP call failed")?;
        events::emit(path.to_path_buf(), FsChangeKind::Created);
        Ok(())
    }

    fn exists(&self, path: &Path) -> Result<bool> {
        let rel = self.to_rel(path)?;
        let url = format!("{}/exists?path={}", self.files_base(), Self::encode(&rel));
        match self.auth(self.agent.get(&url)).call() {
            Ok(mut resp) => {
                let r: ApiExistsResponse = resp
                    .body_mut()
                    .read_json()
                    .context("RemoteFs exists: JSON parse error")?;
                Ok(r.exists)
            }
            // A server may also answer a missing file with 404.
            Err(ureq::Error::StatusCode(404)) => Ok(false),
            // A request that failed says nothing. As "not there", it would let
            // a document that could not be read be replaced by a new one.
            Err(error) => Err(error).context("RemoteFs exists HTTP call failed"),
        }
    }

    fn metadata(&self, path: &Path) -> Result<FsMetadata> {
        let rel = self.to_rel(path)?;
        let url = format!("{}/stat?path={}", self.files_base(), Self::encode(&rel));
        let mut resp = self
            .auth(self.agent.get(&url))
            .call()
            .context("RemoteFs stat HTTP call failed")?;
        let r: ApiStatResponse = resp
            .body_mut()
            .read_json()
            .context("RemoteFs stat: JSON parse error")?;
        Ok(FsMetadata {
            is_dir: r.is_dir,
            size: r.size,
            modified: r.modified,
            modified_ns: None,
        })
    }

    fn manifest(&self, path: &Path) -> Result<Vec<ManifestEntry>> {
        // Hit the dedicated manifest endpoint for a single round-trip.
        let rel = self.to_rel(path)?;
        let url = if rel.is_empty() {
            format!("{}/manifest", self.files_base())
        } else {
            format!("{}/manifest?path={}", self.files_base(), Self::encode(&rel))
        };
        let mut resp = self
            .auth(self.agent.get(&url))
            .call()
            .context("RemoteFs manifest HTTP call failed")?;
        let entries: Vec<ManifestEntry> = resp
            .body_mut()
            .read_json()
            .context("RemoteFs manifest: JSON parse error")?;
        Ok(entries)
    }

    fn is_remote(&self) -> bool {
        true
    }

    fn label(&self) -> &str {
        "Remote"
    }
}

// ── Base64 helpers ─────────────────────────────────────────────────────────────

fn encode_b64(bytes: &[u8]) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn decode_b64(s: &str) -> Result<Vec<u8>> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(s.trim())
        .context("base64 decode error")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn from_cloud_path_without_an_environment_segment_is_none() {
        // Two segments only: used to panic on the out-of-range slice.
        assert!(RemoteConfig::from_cloud_path(Path::new("cloud+pulsar://host/ws")).is_none());
        assert!(RemoteConfig::from_cloud_path(Path::new("cloud+pulsar://host/ws/")).is_none());
        assert!(RemoteConfig::from_cloud_path(Path::new("cloud+pulsar://host/")).is_none());
        assert!(RemoteConfig::from_cloud_path(Path::new("cloud+pulsar://host")).is_none());
        assert!(RemoteConfig::from_cloud_path(Path::new("/not/a/cloud/path")).is_none());
    }

    #[test]
    fn from_cloud_path_reads_host_workspace_and_environment() {
        let config = RemoteConfig::from_cloud_path(Path::new(
            "cloud+pulsar://studio.example:7700/ws/env/sub/file.txt",
        ))
        .expect("full cloud path");
        assert_eq!(config.server_url, "http://studio.example:7700");
        assert_eq!(config.workspace_id, "ws");
        assert_eq!(config.environment_id, "env");
        assert!(config.auth_token.is_none());

        let bare = RemoteConfig::from_cloud_path(Path::new("cloud+pulsar://host/ws/env"))
            .expect("environment without a subpath");
        assert_eq!(bare.environment_id, "env");
    }
}
