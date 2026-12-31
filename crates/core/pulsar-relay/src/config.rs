//! Configuration management for Pulsar Relay Server
//!
//! This module handles loading configuration from multiple sources:
//! - Environment variables (highest priority)
//! - Command-line arguments
//! - Configuration files (JSON or TOML)
//! - Sensible defaults
//!
//! Configuration validation ensures all required parameters are set correctly.

use anyhow::{Context, Result};
use clap::Parser;
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;
use tracing::warn;

/// Pulsar Relay Service Configuration
///
/// All settings can be configured via:
/// - Environment variables (prefixed with `PULSAR_`)
/// - Command-line flags
/// - Config file (JSON or TOML format)
#[derive(Clone, Serialize, Deserialize)]
pub struct Config {
    /// HTTP admin server bind address
    pub http_bind: SocketAddr,

    /// QUIC relay bind address
    pub quic_bind: SocketAddr,

    /// TLS certificate path
    pub tls_cert_path: Option<PathBuf>,

    /// TLS private key path
    pub tls_key_path: Option<PathBuf>,

    /// Database connection URL
    pub database_url: Option<String>,

    /// Local storage directory for snapshots (S3 removed)
    pub storage_dir: Option<String>,

    /// Maximum concurrent sessions
    pub max_sessions: usize,

    /// Maximum relay bandwidth per session (bytes/sec)
    pub relay_bandwidth_limit: u64,

    /// NAT probe timeout
    pub nat_probe_timeout: Duration,

    /// Hole punch timeout
    pub hole_punch_timeout: Duration,

    /// Session TTL (time to live)
    pub session_ttl: Duration,

    /// Prometheus metrics port
    pub prometheus_port: u16,

    /// OpenTelemetry OTLP endpoint
    pub otlp_endpoint: Option<String>,

    /// Log level
    pub log_level: String,

    /// JWT secret for signing tokens. Empty: the relay makes one at start
    /// (`AuthService::new`).
    pub jwt_secret: String,

    /// Server Ed25519 private key (base64 encoded)
    pub server_ed25519_key: Option<String>,

    /// Enable mTLS for admin APIs
    pub mtls_enabled: bool,

    /// Client CA certificate path for mTLS
    pub client_ca_path: Option<PathBuf>,

    /// Allow skipping TLS certificate verification for P2P connections (DANGEROUS)
    /// Set to true only in trusted development environments.
    pub p2p_allow_insecure: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            http_bind: "0.0.0.0:8080"
                .parse()
                .expect("the literal bind address is valid"),
            quic_bind: "0.0.0.0:8443"
                .parse()
                .expect("the literal bind address is valid"),
            tls_cert_path: None,
            tls_key_path: None,
            database_url: None,
            storage_dir: None,
            max_sessions: 10000,
            relay_bandwidth_limit: 10 * 1024 * 1024, // 10 MB/s
            nat_probe_timeout: Duration::from_secs(5),
            hole_punch_timeout: Duration::from_secs(10),
            session_ttl: Duration::from_secs(3600),
            prometheus_port: 9090,
            otlp_endpoint: None,
            log_level: "info".to_string(),
            jwt_secret: String::new(),
            server_ed25519_key: None,
            mtls_enabled: false,
            client_ca_path: None,
            p2p_allow_insecure: false,
        }
    }
}

/// Says whether a secret is set, never what it is: a configuration ends up in
/// logs and error reports.
impl std::fmt::Debug for Config {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let set = |secret: bool| if secret { "set" } else { "not set" };
        f.debug_struct("Config")
            .field("http_bind", &self.http_bind)
            .field("quic_bind", &self.quic_bind)
            .field("tls_cert_path", &self.tls_cert_path)
            .field("tls_key_path", &self.tls_key_path)
            .field("database_url", &set(self.database_url.is_some()))
            .field("jwt_secret", &set(!self.jwt_secret.is_empty()))
            .field(
                "server_ed25519_key",
                &set(self.server_ed25519_key.is_some()),
            )
            .field("mtls_enabled", &self.mtls_enabled)
            .field("p2p_allow_insecure", &self.p2p_allow_insecure)
            .finish_non_exhaustive()
    }
}

/// CLI arguments
#[derive(Parser)]
#[command(name = "pulsar-relay")]
#[command(about = "Pulsar Relay — P2P rendezvous, relay, and signaling server")]
pub struct Cli {
    /// Configuration file path
    #[arg(short, long, env = "PULSAR_CONFIG")]
    pub config: Option<PathBuf>,

    /// HTTP bind address
    #[arg(long, env = "PULSAR_HTTP_BIND")]
    pub http_bind: Option<SocketAddr>,

    /// QUIC bind address
    #[arg(long, env = "PULSAR_QUIC_BIND")]
    pub quic_bind: Option<SocketAddr>,

    /// Database URL
    #[arg(long, env = "PULSAR_DATABASE_URL")]
    pub database_url: Option<String>,

    /// Local storage directory for snapshots
    #[arg(long, env = "PULSAR_STORAGE_DIR")]
    pub storage_dir: Option<String>,

    /// Log level
    #[arg(long, env = "PULSAR_LOG_LEVEL", default_value = "info")]
    pub log_level: String,

    /// JWT secret
    #[arg(long, env = "PULSAR_JWT_SECRET")]
    pub jwt_secret: Option<String>,

    /// OTLP endpoint
    #[arg(long, env = "PULSAR_OTLP_ENDPOINT")]
    pub otlp_endpoint: Option<String>,

    /// TLS certificate path
    #[arg(long, env = "PULSAR_TLS_CERT")]
    pub tls_cert: Option<PathBuf>,

    /// TLS private key path
    #[arg(long, env = "PULSAR_TLS_KEY")]
    pub tls_key: Option<PathBuf>,

    /// Server Ed25519 private key (base64)
    #[arg(long, env = "PULSAR_SERVER_ED25519_KEY")]
    pub server_ed25519_key: Option<String>,
}

impl Config {
    /// Load configuration from environment, CLI args, and optional config file
    // Real machine: the relay is a standalone server; its config and TLS key files are
    // deployment files on the host, not project files, and it has no project virtual FS.
    #[expect(clippy::disallowed_methods)]
    pub fn from_env() -> Result<Self> {
        let cli = Cli::parse();
        let mut config = Self::default();

        // Load from config file if provided
        if let Some(config_path) = &cli.config {
            let config_str =
                std::fs::read_to_string(config_path).context("Failed to read config file")?;
            let file_config: Config = serde_json::from_str(&config_str)
                .or_else(|_| toml::from_str(&config_str))
                .context("Failed to parse config file")?;
            config = file_config;
        }

        // Override with CLI args
        if let Some(http_bind) = cli.http_bind {
            config.http_bind = http_bind;
        }
        if let Some(quic_bind) = cli.quic_bind {
            config.quic_bind = quic_bind;
        }
        if let Some(database_url) = cli.database_url {
            config.database_url = Some(database_url);
        }
        if let Some(storage_dir) = cli.storage_dir {
            config.storage_dir = Some(storage_dir);
        }
        if let Some(jwt_secret) = cli.jwt_secret {
            config.jwt_secret = jwt_secret;
        }
        if let Some(otlp_endpoint) = cli.otlp_endpoint {
            config.otlp_endpoint = Some(otlp_endpoint);
        }
        if let Some(tls_cert) = cli.tls_cert {
            config.tls_cert_path = Some(tls_cert);
        }
        if let Some(tls_key) = cli.tls_key {
            config.tls_key_path = Some(tls_key);
        }
        if let Some(key) = cli.server_ed25519_key {
            config.server_ed25519_key = Some(key);
        }

        config.log_level = cli.log_level;

        // Validate configuration
        config.validate()?;

        Ok(config)
    }

    /// Validate configuration settings
    ///
    /// Ensures all required parameters are set correctly and warns about
    /// insecure defaults that should be changed in production.
    fn validate(&self) -> Result<()> {
        if self.max_sessions == 0 {
            anyhow::bail!("❌ max_sessions must be greater than 0");
        }

        // Refused, not ignored: a relay that starts anyway looks protected.
        if self.mtls_enabled || self.client_ca_path.is_some() {
            anyhow::bail!(
                "❌ this relay does not check client certificates: remove mtls_enabled and \
                 client_ca_path, and keep the admin address off public networks"
            );
        }
        if self.tls_cert_path.is_some() != self.tls_key_path.is_some() {
            anyhow::bail!("❌ a TLS certificate and its key are set together or not at all");
        }

        if self.tls_cert_path.is_none() {
            warn!("🔓 Using self-signed TLS certificate (not recommended for production)");
        }

        Ok(())
    }
}

// TOML parsing is handled inline in from_env() via toml::from_str

// We need to add toml dependency
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_config_validation() {
        let mut config = Config::default();
        assert!(config.validate().is_ok());

        config.max_sessions = 0;
        assert!(config.validate().is_err());
    }

    #[test]
    fn encryption_that_would_be_ignored_is_refused() {
        let asks_for_mtls = Config {
            mtls_enabled: true,
            client_ca_path: Some("ca.pem".into()),
            ..Default::default()
        };
        assert!(asks_for_mtls.validate().is_err());
        let half = Config {
            tls_cert_path: Some("cert.pem".into()),
            ..Default::default()
        };
        assert!(half.validate().is_err());
    }
}

#[cfg(test)]
mod debug_tests {
    use super::*;

    #[test]
    fn printing_the_configuration_shows_no_secret() {
        let config = Config {
            database_url: Some("postgres://relay:hunter2@db/relay".into()),
            jwt_secret: "sign-with-this".into(),
            server_ed25519_key: Some("private-key-bytes".into()),
            ..Default::default()
        };
        let printed = format!("{config:?}");
        for secret in ["hunter2", "sign-with-this", "private-key-bytes"] {
            assert!(!printed.contains(secret), "{printed}");
        }
        assert!(printed.contains("jwt_secret: \"set\""), "{printed}");
    }
}
