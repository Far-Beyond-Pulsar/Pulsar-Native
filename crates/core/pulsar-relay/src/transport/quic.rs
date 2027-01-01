//! QUIC server implementation for Pulsar Relay
//!
//! This module provides a production-ready QUIC server using the Quinn library.
//! It supports both relay and P2P transport modes with TLS, automatic certificate
//! generation, connection handling, and comprehensive metrics integration.

use anyhow::{Context, Result};
use quinn::{
    crypto::rustls::QuicClientConfig, Endpoint, RecvStream, SendStream, ServerConfig, VarInt,
};
use rcgen::{CertificateParams, DistinguishedName, DnType};
use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
use std::{
    net::SocketAddr,
    path::Path,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    sync::{mpsc, RwLock},
    time::Instant,
};
use tracing::{debug, error, info, warn, Instrument};

use crate::{config::Config, metrics::METRICS};

/// Maximum datagram size for QUIC
const MAX_DATAGRAM_SIZE: usize = 1350;

/// Connection idle timeout
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);

/// Keep-alive interval
const KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(10);

/// QUIC server for relay and P2P transport
pub struct QuicServer {
    endpoint: Endpoint,
    config: Arc<Config>,
    stats: Arc<ServerStats>,
    connections: Arc<RwLock<Vec<ConnectionHandle>>>,
}

/// Server statistics
#[derive(Default)]
struct ServerStats {
    total_connections: AtomicU64,
    active_connections: AtomicU64,
    bytes_sent: AtomicU64,
    bytes_received: AtomicU64,
}

/// Handle to an active connection
struct ConnectionHandle {
    session_id: String,
}

/// Connection type for metrics
#[derive(Debug, Clone, Copy)]
pub enum ConnectionType {
    Relay,
    P2P,
}

/// The certificates of a PEM file, the server's own first.
// Real machine: a deployment file on the host, as in `load_certificates`.
#[expect(clippy::disallowed_methods)]
pub(crate) fn read_certificates(path: &Path) -> Result<Vec<CertificateDer<'static>>> {
    let pem = std::fs::read(path).context("Failed to read certificate file")?;
    CertificateDer::pem_slice_iter(&pem)
        .collect::<Result<Vec<_>, _>>()
        .context("Failed to parse certificate")
}

impl QuicServer {
    /// Create a new QUIC server with the given configuration
    pub async fn new(config: Arc<Config>) -> Result<Self> {
        info!("Initializing QUIC server on {}", config.quic_bind);

        // Generate or load TLS certificate
        let (cert_chain, private_key) = if let (Some(cert_path), Some(key_path)) =
            (&config.tls_cert_path, &config.tls_key_path)
        {
            Self::load_certificates(cert_path, key_path)
                .context("Failed to load TLS certificates")?
        } else {
            info!("Generating self-signed certificate for QUIC");
            Self::generate_self_signed_cert().context("Failed to generate certificate")?
        };

        // Configure QUIC server
        let server_config = Self::configure_server(cert_chain, private_key)?;

        // Create endpoint
        let endpoint = Endpoint::server(server_config, config.quic_bind)
            .context("Failed to create QUIC endpoint")?;

        info!("QUIC server listening on {}", endpoint.local_addr()?);

        METRICS
            .connections_total
            .with_label_values(&["quic", "server"])
            .inc();

        Ok(Self {
            endpoint,
            config,
            stats: Arc::new(ServerStats::default()),
            connections: Arc::new(RwLock::new(Vec::new())),
        })
    }

    /// Run the QUIC server and accept incoming connections
    pub async fn run(self: Arc<Self>, shutdown: mpsc::Receiver<()>) -> Result<()> {
        info!("QUIC server started");
        let mut shutdown = shutdown;

        loop {
            tokio::select! {
                Some(incoming_conn) = self.endpoint.accept() => {
                    let server = self.clone();
                    tokio::spawn(async move {
                        match incoming_conn.await {
                            Ok(connecting) => {
                                if let Err(e) = server.handle_connection_inner(connecting).await {
                                    error!("Connection handling failed: {}", e);
                                    METRICS.connection_failures.with_label_values(&["quic", "handler_error"]).inc();
                                }
                            }
                            Err(e) => {
                                error!("Connection accept failed: {}", e);
                                METRICS.connection_failures.with_label_values(&["quic", "accept_error"]).inc();
                            }
                        }
                    });
                }
                _ = shutdown.recv() => {
                    info!("Shutdown signal received, stopping QUIC server");
                    break;
                }
            }
        }

        self.shutdown().await?;
        Ok(())
    }

    /// Handle an incoming connection (after it's been accepted)
    async fn handle_connection_inner(&self, connection: quinn::Connection) -> Result<()> {
        let remote_addr = connection.remote_address();
        debug!("New QUIC connection from {}", remote_addr);

        info!("QUIC connection established with {}", remote_addr);

        self.stats.total_connections.fetch_add(1, Ordering::Relaxed);
        self.stats
            .active_connections
            .fetch_add(1, Ordering::Relaxed);

        METRICS
            .connections_total
            .with_label_values(&["quic", "relay"])
            .inc();
        METRICS.relay_connections_active.inc();

        // Generate session ID
        let session_id = uuid::Uuid::new_v4().to_string();

        // Register connection
        self.connections.write().await.push(ConnectionHandle {
            session_id: session_id.clone(),
        });

        // Handle bidirectional streams
        let span = tracing::info_span!("quic_connection", session_id = %session_id);
        let result = self
            .handle_streams(connection, session_id.clone())
            .instrument(span)
            .await;

        // Cleanup
        self.stats
            .active_connections
            .fetch_sub(1, Ordering::Relaxed);
        METRICS.relay_connections_active.dec();
        // An error only means that nothing was relayed.
        let _ = METRICS
            .relay_bandwidth_usage
            .remove_label_values(&[&session_id]);

        let mut connections = self.connections.write().await;
        connections.retain(|c| c.session_id != session_id);

        if let Err(e) = result {
            warn!("Stream handling error for {}: {}", remote_addr, e);
            METRICS
                .connection_failures
                .with_label_values(&["quic", "stream_error"])
                .inc();
        }

        Ok(())
    }

    /// Handle bidirectional streams for a connection
    async fn handle_streams(
        &self,
        connection: quinn::Connection,
        session_id: String,
    ) -> Result<()> {
        loop {
            match connection.accept_bi().await {
                Ok((send, recv)) => {
                    let session_id = session_id.clone();
                    let stats = self.stats.clone();
                    let bandwidth_limit = self.config.relay_bandwidth_limit;

                    tokio::spawn(async move {
                        if let Err(e) = Self::relay_stream(
                            send,
                            recv,
                            session_id.clone(),
                            stats,
                            bandwidth_limit,
                        )
                        .await
                        {
                            debug!("Stream relay error for session {}: {}", session_id, e);
                        }
                    });
                }
                Err(quinn::ConnectionError::ApplicationClosed(_)) => {
                    debug!("Connection closed by peer");
                    break;
                }
                Err(e) => {
                    warn!("Failed to accept stream: {}", e);
                    break;
                }
            }
        }

        Ok(())
    }

    /// Relay data between send and receive streams
    async fn relay_stream(
        mut send: SendStream,
        mut recv: RecvStream,
        session_id: String,
        stats: Arc<ServerStats>,
        bandwidth_limit: u64,
    ) -> Result<()> {
        let mut buffer = vec![0u8; 8192];
        let start = Instant::now();
        let mut total_bytes = 0u64;

        loop {
            // Read from receive stream
            match recv.read(&mut buffer).await {
                Ok(Some(n)) => {
                    total_bytes += n as u64;

                    // Track metrics
                    stats.bytes_received.fetch_add(n as u64, Ordering::Relaxed);
                    METRICS
                        .relay_bytes_total
                        .with_label_values(&[&session_id, "inbound"])
                        .inc_by(n as f64);

                    // Rate limiting
                    let elapsed = start.elapsed().as_secs_f64();
                    if elapsed > 0.0 {
                        let current_rate = note_rate(&session_id, total_bytes, elapsed);
                        if current_rate > (bandwidth_limit as f64) {
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                    }

                    // Echo back (relay mode)
                    send.write_all(&buffer[..n])
                        .await
                        .context("Failed to write to send stream")?;

                    stats.bytes_sent.fetch_add(n as u64, Ordering::Relaxed);
                    METRICS
                        .relay_bytes_total
                        .with_label_values(&[&session_id, "outbound"])
                        .inc_by(n as f64);
                }
                Ok(None) => {
                    debug!("Stream closed gracefully");
                    break;
                }
                Err(e) => {
                    debug!("Stream read error: {}", e);
                    break;
                }
            }
        }

        send.finish()?;
        Ok(())
    }

    /// The server's TLS, with post-quantum key exchange
    fn server_tls(
        cert_chain: Vec<CertificateDer<'static>>,
        private_key: PrivateKeyDer<'static>,
    ) -> Result<rustls::ServerConfig> {
        let provider = rustls::crypto::aws_lc_rs::default_provider();

        let mut crypto = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .context("Failed to set protocol versions")?
            .with_no_client_auth()
            .with_single_cert(cert_chain, private_key)
            .context("Failed to configure TLS")?;

        crypto.alpn_protocols = vec![b"pulsar-relay".to_vec()];
        Ok(crypto)
    }

    /// Configure QUIC server with TLS and post-quantum key exchange
    fn configure_server(
        cert_chain: Vec<CertificateDer<'static>>,
        private_key: PrivateKeyDer<'static>,
    ) -> Result<ServerConfig> {
        let crypto = Self::server_tls(cert_chain, private_key)?;
        info!("Post-quantum key exchange enabled (X25519MLKEM768)");

        let mut config = ServerConfig::with_crypto(Arc::new(
            quinn::crypto::rustls::QuicServerConfig::try_from(crypto)
                .context("Failed to create QUIC crypto config")?,
        ));

        let transport_config = Arc::get_mut(&mut config.transport)
            .context("Failed to get mutable transport config")?;

        transport_config
            .max_concurrent_bidi_streams(VarInt::from_u32(100))
            .max_concurrent_uni_streams(VarInt::from_u32(100))
            .max_idle_timeout(Some(
                IDLE_TIMEOUT
                    .try_into()
                    .context("IDLE_TIMEOUT out of range")?,
            ))
            .keep_alive_interval(Some(KEEP_ALIVE_INTERVAL))
            .datagram_receive_buffer_size(Some(MAX_DATAGRAM_SIZE));

        Ok(config)
    }

    /// Generate a self-signed certificate for testing/development
    fn generate_self_signed_cert() -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)>
    {
        let mut params = CertificateParams::default();
        params.distinguished_name = DistinguishedName::new();
        params
            .distinguished_name
            .push(DnType::CommonName, "pulsar-relay");
        params
            .distinguished_name
            .push(DnType::OrganizationName, "Pulsar");

        let (cert_der, key_der) = pulsar_net::game::self_signed(params)?;

        Ok((vec![cert_der], PrivateKeyDer::Pkcs8(key_der)))
    }

    /// Load certificates from files
    // Real machine: the relay is a standalone server; its config and TLS key files are
    // deployment files on the host, not project files, and it has no project virtual FS.
    #[expect(clippy::disallowed_methods)]
    fn load_certificates(
        cert_path: &Path,
        key_path: &Path,
    ) -> Result<(Vec<CertificateDer<'static>>, PrivateKeyDer<'static>)> {
        let certs = read_certificates(cert_path)?;
        let key_data = std::fs::read(key_path).context("Failed to read key file")?;

        let key =
            PrivateKeyDer::from_pem_slice(&key_data).context("Failed to read a private key")?;

        Ok((certs, key))
    }

    /// Create a QUIC client endpoint for P2P connections with post-quantum key exchange
    ///
    /// # Arguments
    /// * `bind_addr` - Local socket address to bind to
    /// * `allow_insecure` - If true, skips server certificate verification (DANGEROUS, dev only)
    ///
    /// # Security
    ///
    /// When `allow_insecure` is `false` (the default), the endpoint performs standard
    /// TLS certificate validation using the system CA roots. P2P connections that use
    /// self-signed certificates will fail unless the server certificate chains to a
    /// trusted root. For development environments, set `allow_insecure` to `true`,
    /// or provide trusted certificates via the `PULSAR_TLS_CERT` / `PULSAR_TLS_KEY`
    /// configuration variables.
    pub async fn create_p2p_endpoint(
        bind_addr: SocketAddr,
        allow_insecure: bool,
    ) -> Result<Endpoint> {
        let mut endpoint =
            Endpoint::client(bind_addr).context("Failed to create client endpoint")?;

        let provider = rustls::crypto::aws_lc_rs::default_provider();

        let crypto = if allow_insecure {
            warn!("⚠️  P2P certificate verification is DISABLED — connections are vulnerable to MITM attacks");
            rustls::ClientConfig::builder_with_provider(Arc::new(provider))
                .with_safe_default_protocol_versions()
                .context("rustls rejected its default protocol versions")?
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(SkipServerVerification))
                .with_no_client_auth()
        } else {
            // Default: use platform CA roots for proper certificate validation.
            // If no CA roots are available and the server uses self-signed certs,
            // the handshake will fail — this is the correct secure behaviour.
            // Users should either:
            //   • provide trusted certificates via PULSAR_TLS_CERT/PULSAR_TLS_KEY, or
            //   • set p2p_allow_insecure = true for development only.
            let mut root_store = rustls::RootCertStore::empty();
            root_store.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());

            rustls::ClientConfig::builder_with_provider(Arc::new(provider))
                .with_safe_default_protocol_versions()
                .context("rustls rejected its default protocol versions")?
                .with_root_certificates(root_store)
                .with_no_client_auth()
        };

        let mut client_config = quinn::ClientConfig::new(Arc::new(
            QuicClientConfig::try_from(crypto).context("Failed to create QUIC client config")?,
        ));

        let mut transport = quinn::TransportConfig::default();
        transport
            .max_idle_timeout(Some(
                IDLE_TIMEOUT
                    .try_into()
                    .context("IDLE_TIMEOUT out of range")?,
            ))
            .keep_alive_interval(Some(KEEP_ALIVE_INTERVAL));

        client_config.transport_config(Arc::new(transport));
        endpoint.set_default_client_config(client_config);

        METRICS
            .connections_total
            .with_label_values(&["quic", "p2p"])
            .inc();

        Ok(endpoint)
    }

    /// Get server statistics
    pub fn stats(&self) -> (u64, u64, u64, u64) {
        (
            self.stats.total_connections.load(Ordering::Relaxed),
            self.stats.active_connections.load(Ordering::Relaxed),
            self.stats.bytes_sent.load(Ordering::Relaxed),
            self.stats.bytes_received.load(Ordering::Relaxed),
        )
    }

    /// Shutdown the server gracefully
    async fn shutdown(&self) -> Result<()> {
        info!("Shutting down QUIC server");
        self.endpoint.close(VarInt::from_u32(0), b"server shutdown");

        // Wait for all connections to close
        tokio::time::sleep(Duration::from_secs(1)).await;

        Ok(())
    }
}

/// Custom certificate verifier that skips verification for P2P connections
#[derive(Debug)]
struct SkipServerVerification;

impl rustls::client::danger::ServerCertVerifier for SkipServerVerification {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn verify_tls13_signature(
        &self,
        _message: &[u8],
        _cert: &CertificateDer<'_>,
        _dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        Ok(rustls::client::danger::HandshakeSignatureValid::assertion())
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        vec![
            rustls::SignatureScheme::RSA_PKCS1_SHA256,
            rustls::SignatureScheme::ECDSA_NISTP256_SHA256,
            rustls::SignatureScheme::ED25519,
        ]
    }
}

/// The rate of a stream that carried `bytes` in `seconds`, kept in the metrics
/// as its connection's current one.
fn note_rate(session_id: &str, bytes: u64, seconds: f64) -> f64 {
    let rate = bytes as f64 / seconds;
    METRICS
        .relay_bandwidth_usage
        .with_label_values(&[session_id])
        .set(rate);
    rate
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::sync::mpsc;

    #[tokio::test]
    async fn test_server_stats() {
        crate::init_test_crypto();
        let mut config = Config::default();
        config.quic_bind = "127.0.0.1:0".parse().unwrap();

        let server = QuicServer::new(Arc::new(config)).await.unwrap();
        let (total, active, sent, recv) = server.stats();

        assert_eq!(total, 0);
        assert_eq!(active, 0);
        assert_eq!(sent, 0);
        assert_eq!(recv, 0);
    }

    #[tokio::test]
    async fn test_self_signed_cert_generation() {
        let result = QuicServer::generate_self_signed_cert();
        assert!(result.is_ok());
        let (certs, _key) = result.unwrap();
        assert!(!certs.is_empty());
    }

    /// PKCS#8, PKCS#1 and SEC1 keys are all read, each as its own kind.
    /// Only the PEM label and the base64 are read here, so no real key is needed.
    #[test]
    fn a_key_file_of_each_kind_is_read() {
        let pem =
            |label: &str| format!("-----BEGIN {label}-----\nAAECAw==\n-----END {label}-----\n");
        let read = |label| PrivateKeyDer::from_pem_slice(pem(label).as_bytes()).unwrap();
        assert!(matches!(read("PRIVATE KEY"), PrivateKeyDer::Pkcs8(_)));
        assert!(matches!(read("RSA PRIVATE KEY"), PrivateKeyDer::Pkcs1(_)));
        assert!(matches!(read("EC PRIVATE KEY"), PrivateKeyDer::Sec1(_)));
    }

    #[test]
    fn key_exchange_is_post_quantum() {
        let (certs, key) = QuicServer::generate_self_signed_cert().unwrap();
        let server = QuicServer::server_tls(certs, key).unwrap();
        let provider = rustls::crypto::aws_lc_rs::default_provider();
        let client = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
            .with_safe_default_protocol_versions()
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(SkipServerVerification))
            .with_no_client_auth();
        let name = "localhost".try_into().unwrap();
        let mut client = rustls::ClientConnection::new(Arc::new(client), name).unwrap();
        let mut server = rustls::ServerConnection::new(Arc::new(server)).unwrap();
        while client.is_handshaking() || server.is_handshaking() {
            let mut sent = Vec::new();
            client.write_tls(&mut sent).unwrap();
            server.read_tls(&mut sent.as_slice()).unwrap();
            server.process_new_packets().unwrap();
            let mut sent = Vec::new();
            server.write_tls(&mut sent).unwrap();
            client.read_tls(&mut sent.as_slice()).unwrap();
            client.process_new_packets().unwrap();
        }
        let group = server.negotiated_key_exchange_group().unwrap();
        assert_eq!(group.name(), rustls::NamedGroup::X25519MLKEM768);
    }

    #[tokio::test]
    async fn test_p2p_endpoint_creation() {
        crate::init_test_crypto();
        let bind_addr = "127.0.0.1:0".parse().unwrap();
        let endpoint = QuicServer::create_p2p_endpoint(bind_addr, true).await;
        assert!(endpoint.is_ok());
    }

    #[tokio::test]
    async fn test_server_shutdown() {
        crate::init_test_crypto();
        let mut config = Config::default();
        config.quic_bind = "127.0.0.1:0".parse().unwrap();

        let server = Arc::new(QuicServer::new(Arc::new(config)).await.unwrap());
        let (_tx, rx) = mpsc::channel(1);

        let server_clone = server.clone();
        let handle = tokio::spawn(async move { server_clone.run(rx).await });

        // Give it a moment to start
        tokio::time::sleep(Duration::from_millis(100)).await;

        // Trigger shutdown
        drop(_tx);

        // Wait for completion
        let result = tokio::time::timeout(Duration::from_secs(5), handle).await;
        assert!(result.is_ok());
    }
}

#[cfg(test)]
mod rate_tests {
    use super::*;

    #[test]
    fn the_rate_of_a_stream_is_a_metric() {
        note_rate("rate-test", 4096, 2.0);
        let gauge = METRICS
            .relay_bandwidth_usage
            .with_label_values(&["rate-test"]);
        assert_eq!(gauge.get(), 2048.0);
    }
}
