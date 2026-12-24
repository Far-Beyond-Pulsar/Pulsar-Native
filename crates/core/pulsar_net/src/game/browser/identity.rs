//! What a browser knows a server by: a certificate.
//!
//! A browser takes one that an authority signed for the server's name, or one
//! the page has the SHA-256 hash of. The latter has to use P-256 and to hold
//! for two weeks at most.

use std::sync::Arc;

use quinn_proto::crypto;
use quinn_proto::crypto::rustls::QuicServerConfig;
use rcgen::{CertificateParams, KeyPair};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use time::{Duration, OffsetDateTime};

/// How long a certificate made here holds, which is less than a browser
/// allows, and how much of that is before now: clocks differ.
pub(super) const HOLDS: Duration = Duration::days(13);
const BEFORE: Duration = Duration::days(1);
/// What HTTP/3 is called when a connection begins.
const HTTP3: &[u8] = b"h3";

/// Why there is no [`Identity`].
#[derive(Debug)]
pub enum IdentityError {
    /// The certificate or the key is not PEM.
    Pem(rustls::pki_types::pem::Error),
    /// There is no certificate in what was given.
    Empty,
    /// The key is not the certificate's, or of an unusable kind.
    Unusable(rustls::Error),
    /// None could be made.
    Unmade(rcgen::Error),
}

impl std::fmt::Display for IdentityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Pem(error) => write!(f, "the certificate or its key cannot be read: {error}"),
            Self::Empty => f.write_str("there is no certificate"),
            Self::Unusable(error) => write!(f, "the certificate cannot be used: {error}"),
            Self::Unmade(error) => write!(f, "cannot make a certificate: {error}"),
        }
    }
}

impl std::error::Error for IdentityError {}

/// A certificate and its key.
pub struct Identity {
    crypto: Arc<QuicServerConfig>,
    hash: [u8; 32],
}

impl Identity {
    /// From PEM: the certificate, with those that vouch for it after it, and
    /// its key.
    pub fn from_pem(certificates: &[u8], key: &[u8]) -> Result<Self, IdentityError> {
        let chain = CertificateDer::pem_slice_iter(certificates).collect::<Result<Vec<_>, _>>();
        let key = PrivateKeyDer::from_pem_slice(key).map_err(IdentityError::Pem)?;
        Self::new(chain.map_err(IdentityError::Pem)?, key)
    }

    /// One nobody vouches for, that holds for twelve days. A page has to be
    /// told its [`hash`](Self::hash).
    pub fn made_here() -> Result<Self, IdentityError> {
        let key = KeyPair::generate().map_err(IdentityError::Unmade)?;
        let mut params =
            CertificateParams::new(["localhost".to_owned()]).map_err(IdentityError::Unmade)?;
        params.not_before = OffsetDateTime::now_utc() - BEFORE;
        params.not_after = params.not_before + HOLDS;
        let certificate = params.self_signed(&key).map_err(IdentityError::Unmade)?;
        let key = PrivatePkcs8KeyDer::from(key.serialize_der());
        Self::new(vec![certificate.der().clone()], key.into())
    }

    fn new(
        chain: Vec<CertificateDer<'static>>,
        key: PrivateKeyDer<'static>,
    ) -> Result<Self, IdentityError> {
        let own = chain.first().ok_or(IdentityError::Empty)?;
        let hash = ring::digest::digest(&ring::digest::SHA256, own);
        let mut bytes = [0; 32];
        bytes.copy_from_slice(hash.as_ref());
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut config = rustls::ServerConfig::builder_with_provider(provider)
            .with_protocol_versions(&[&rustls::version::TLS13])
            .map_err(IdentityError::Unusable)?
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .map_err(IdentityError::Unusable)?;
        config.alpn_protocols = vec![HTTP3.to_vec()];
        let crypto = QuicServerConfig::try_from(config).map_err(|_| {
            IdentityError::Unusable(rustls::Error::General("no cipher for QUIC".into()))
        })?;
        Ok(Self {
            crypto: Arc::new(crypto),
            hash: bytes,
        })
    }

    /// The SHA-256 hash of the certificate, in hexadecimal: what a page needs
    /// to know when no authority vouches for the server.
    pub fn hash(&self) -> String {
        self.hash.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    pub(super) fn crypto(&self) -> Arc<dyn crypto::ServerConfig> {
        self.crypto.clone()
    }
}
