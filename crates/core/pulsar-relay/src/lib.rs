//! # Pulsar Relay - P2P rendezvous, relay, and signaling server
//!
//! A comprehensive collaborative editing service that provides:
//!
//! ## Features
//!
//! - **WebSocket Signaling** - Real-time peer coordination and messaging
//! - **QUIC Relay** - High-performance encrypted relay for P2P connections
//! - **Session Management** - Create, join, and manage collaborative sessions
//! - **Authentication** - JWT-based auth with role management
//! - **Bandwidth Control** - Per-session rate limiting and monitoring
//! - **Health Checks** - Kubernetes-ready liveness and readiness probes
//! - **Metrics** - Prometheus metrics for observability
//! - **Telemetry** - OpenTelemetry tracing support
//! - **Persistence** - PostgreSQL for session snapshots
//!
//! ## Architecture
//!
//! The server consists of several independent services:
//!
//! - **HTTP Server** - REST API + WebSocket signaling (port 8080)
//! - **QUIC Relay** - Encrypted relay for peer traffic (port 8443)
//! - **UDP Punch** - NAT traversal coordinator (port 7000)
//! - **Metrics** - Prometheus endpoint (port 9090)
//!
//! ## Quick Start
//!
//! ```bash
//! # Start with defaults
//! cargo run --bin pulsar-relay
//!
//! # With custom configuration
//! cargo run --bin pulsar-relay -- --http-bind 0.0.0.0:8080 --log-level debug
//! ```
//!
//! ## Module Overview
//!
//! - [`config`] - Configuration management
//! - [`logging`] - Pretty logging with colors
//! - [`http_server`] - HTTP API and WebSocket signaling
//! - [`session`] - Session lifecycle management
//! - [`auth`] - Authentication and authorization
//! - [`metrics`] - Prometheus metrics
//! - [`health`] - Health check endpoints
//! - [`telemetry`] - OpenTelemetry integration
//! - [`persistence`] - Database and S3 storage

#![cfg_attr(test, expect(clippy::disallowed_methods))]

pub mod auth;
pub mod config;
pub mod crdt;
pub mod health;
pub mod http_server;
pub mod logging;
pub mod metrics;
pub mod nat;
pub mod notifications;
pub mod persistence;
pub mod rendezvous;
pub mod session;
pub mod simple_test_server;
pub mod telemetry;
pub mod transport;

// Re-export commonly used types
pub use auth::AuthService;
pub use config::Config;
pub use crdt::{ORSet, RGASeq};
pub use health::HealthChecker;
pub use metrics::METRICS;
pub use persistence::PersistenceLayer;
pub use pulsar_multiplayer_core::session::Role;
pub use session::SessionStore;
pub use transport::{QuicServer, TcpSimultaneousOpen, UdpHolePuncher};

#[cfg(test)]
pub(crate) fn init_test_crypto() {
    use std::sync::Once;
    static INIT: Once = Once::new();
    INIT.call_once(|| {
        // Use ring provider (post-quantum disabled for Windows compatibility)
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}
