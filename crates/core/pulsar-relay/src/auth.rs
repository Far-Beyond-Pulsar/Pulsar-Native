use anyhow::{Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use jsonwebtoken::{decode, encode, Algorithm, DecodingKey, EncodingKey, Header, Validation};
use serde::{Deserialize, Serialize};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use pulsar_multiplayer_core::auth::{AuthError, SessionAuth};
use pulsar_multiplayer_core::session::Role;

use crate::config::Config;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claims {
    pub sub: String,               // Subject (user/peer ID)
    pub session_id: String,        // Session ID
    pub role: Role,                // User role
    pub capabilities: Vec<String>, // Capabilities/permissions
    pub exp: u64,                  // Expiration timestamp
    pub iat: u64,                  // Issued at timestamp
    pub nbf: u64,                  // Not before timestamp
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct JoinTokenClaims {
    s: String,
    r: Role,
    e: u64,
    i: u64,
}

/// A join token whose signature is good. It may be past its time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JoinToken {
    pub session_id: String,
    pub role: Role,
    /// Seconds since 1970. 0 for a token that does not say.
    pub issued_at: u64,
    pub expires_at: u64,
}

impl JoinToken {
    pub fn is_expired(&self, now: u64) -> bool {
        now > self.expires_at
    }
}

pub struct AuthService {
    jwt_encoding_key: EncodingKey,
    jwt_decoding_key: DecodingKey,
    server_signing_key: SigningKey,
    server_verifying_key: VerifyingKey,
}

/// Shorter secrets can be guessed.
const SHORT_SECRET: usize = 32;

const HOW_TO_SET: &str = "To set one, put the output of `openssl rand -base64 32` in \
     PULSAR_JWT_SECRET (the same for every relay behind one address) and restart.";

/// Whether `secret` is the example that our deployment files used to have.
fn is_the_example(secret: &str) -> bool {
    secret
        .trim()
        .eq_ignore_ascii_case("change-this-secret-in-production")
}

/// The secret to sign with, and what to tell whoever runs the relay. Everybody
/// knows the example, so with that one, or none, the relay makes its own.
///
/// It signs only the sign-in for notifications, which lasts an hour: people
/// sign in again after it changes. Nobody leaves a session because of it.
fn signing_secret(configured: &str) -> (String, Option<String>) {
    let what = if is_the_example(configured) {
        "The JWT secret is the public example, so it is not used"
    } else if configured.trim().is_empty() {
        "No JWT secret is set"
    } else {
        let short = configured.len() < SHORT_SECRET;
        let warning = short.then(|| {
            format!(
                "The JWT secret has fewer than {SHORT_SECRET} characters and can be guessed. \
                 {HOW_TO_SET}"
            )
        });
        return (configured.to_owned(), warning);
    };
    let made: [u8; 32] = rand::random();
    let warning = format!(
        "{what}. The relay made one that lasts until it stops; people then sign in to \
         notifications again. {HOW_TO_SET}"
    );
    (URL_SAFE_NO_PAD.encode(made), Some(warning))
}

impl AuthService {
    pub fn new(config: &Config) -> Result<Self> {
        let (secret, warning) = signing_secret(&config.jwt_secret);
        if let Some(warning) = warning {
            tracing::warn!("{warning}");
        }
        let jwt_encoding_key =
            EncodingKey::from_secret(secret.as_bytes()).context("Invalid JWT secret")?;
        let jwt_decoding_key =
            DecodingKey::from_secret(secret.as_bytes()).context("Invalid JWT secret")?;

        // Generate or load server Ed25519 keys
        let server_signing_key = if let Some(key_b64) = &config.server_ed25519_key {
            let key_bytes = hex_decode(key_b64)
                .map_err(|e| anyhow::anyhow!("Failed to decode server Ed25519 key: {}", e))?;
            SigningKey::from_bytes(
                &key_bytes
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("Invalid Ed25519 key length"))?,
            )
        } else {
            tracing::warn!(
                "Generating ephemeral Ed25519 server key - this should be persisted in production"
            );
            let key_bytes: [u8; 32] = rand::random();
            SigningKey::from_bytes(&key_bytes)
        };

        let server_verifying_key = server_signing_key.verifying_key();

        Ok(Self {
            jwt_encoding_key,
            jwt_decoding_key,
            server_signing_key,
            server_verifying_key,
        })
    }

    /// Create a new JWT token for a session
    pub fn create_token(
        &self,
        peer_id: String,
        session_id: String,
        role: Role,
        ttl: Duration,
    ) -> Result<String> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        let exp = now + ttl.as_secs();

        let claims = Claims {
            sub: peer_id,
            session_id,
            capabilities: role.capabilities(),
            role,
            exp,
            iat: now,
            nbf: now,
        };

        let token = encode(&Header::default(), &claims, &self.jwt_encoding_key)
            .context("Failed to encode JWT")?;

        Ok(token)
    }

    /// Verify and decode a JWT token
    pub fn verify_token(&self, token: &str) -> Result<Claims> {
        // Use explicit HS256 algorithm and require standard validation.
        // Validation::default() accepts any algorithm including "none",
        // which would allow signature bypass (CWE-347).
        let mut validation = Validation::new(Algorithm::HS256);
        validation.leeway = 0;
        validation.validate_exp = true;
        validation.required_spec_claims =
            std::collections::HashSet::from(["exp".to_string(), "iat".to_string()]);

        let token_data = decode::<Claims>(token, &self.jwt_decoding_key, &validation)
            .context("Failed to decode JWT")?;

        Ok(token_data.claims)
    }

    /// Create a session join token (signed and time-limited)
    pub fn create_join_token(
        &self,
        session_id: String,
        role: Role,
        ttl: Duration,
    ) -> Result<String> {
        let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
        self.create_join_token_at(now, session_id, role, ttl)
    }

    /// [`Self::create_join_token`] at the time `now`.
    pub(crate) fn create_join_token_at(
        &self,
        now: u64,
        session_id: String,
        role: Role,
        ttl: Duration,
    ) -> Result<String> {
        let exp = now + ttl.as_secs();

        let join_data = JoinTokenClaims {
            s: session_id,
            r: role,
            e: exp,
            i: now,
        };

        let payload = serde_json::to_vec(&join_data)?;
        let signature = self.server_signing_key.sign(&payload);

        Ok(format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(payload),
            URL_SAFE_NO_PAD.encode(signature.to_bytes())
        ))
    }

    /// Verify a session join token, its time included. For a session that people
    /// may still be in, ask `RendezvousCoordinator::admit`.
    pub fn verify_join_token(&self, token: &str) -> Result<(String, Role)> {
        let token = self.read_join_token(token)?;
        if token.is_expired(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs()) {
            anyhow::bail!("Join token expired");
        }
        Ok((token.session_id, token.role))
    }

    /// Read a join token this relay signed, whether or not its time is over.
    pub fn read_join_token(&self, token: &str) -> Result<JoinToken> {
        if let Some((payload_b64, sig_b64)) = token.split_once('.') {
            let payload = URL_SAFE_NO_PAD
                .decode(payload_b64)
                .map_err(|e| anyhow::anyhow!("Failed to decode join token payload: {}", e))?;
            let sig_bytes = URL_SAFE_NO_PAD
                .decode(sig_b64)
                .map_err(|e| anyhow::anyhow!("Failed to decode join token signature: {}", e))?;

            if sig_bytes.len() != 64 {
                anyhow::bail!("Invalid signature length");
            }

            let signature = Signature::from_bytes(
                sig_bytes
                    .as_slice()
                    .try_into()
                    .map_err(|_| anyhow::anyhow!("Invalid signature"))?,
            );

            self.server_verifying_key
                .verify(&payload, &signature)
                .context("Invalid signature")?;

            let join_data: JoinTokenClaims = serde_json::from_slice(&payload)?;

            return Ok(JoinToken {
                session_id: join_data.s,
                role: join_data.r,
                issued_at: join_data.i,
                expires_at: join_data.e,
            });
        }

        let token_bytes =
            hex_decode(token).map_err(|e| anyhow::anyhow!("Failed to decode join token: {}", e))?;

        if token_bytes.len() < 64 {
            anyhow::bail!("Invalid join token length");
        }

        let (payload, sig_bytes) = token_bytes.split_at(token_bytes.len() - 64);
        let signature = Signature::from_bytes(
            sig_bytes
                .try_into()
                .map_err(|_| anyhow::anyhow!("Invalid signature"))?,
        );

        self.server_verifying_key
            .verify(payload, &signature)
            .context("Invalid signature")?;

        let join_data: serde_json::Value = serde_json::from_slice(payload)?;

        let expires_at = join_data["exp"].as_u64().context("Missing exp field")?;
        let session_id = join_data["session_id"]
            .as_str()
            .context("Missing session_id")?
            .to_string();

        let role: Role = serde_json::from_value(join_data["role"].clone())?;

        Ok(JoinToken {
            session_id,
            role,
            issued_at: 0,
            expires_at,
        })
    }

    /// Sign arbitrary data with server key
    pub fn sign_data(&self, data: &[u8]) -> Vec<u8> {
        self.server_signing_key.sign(data).to_bytes().to_vec()
    }

    /// Verify signature on arbitrary data
    pub fn verify_signature(&self, data: &[u8], signature: &[u8]) -> Result<()> {
        let sig = Signature::from_bytes(
            signature
                .try_into()
                .map_err(|_| anyhow::anyhow!("Invalid signature length"))?,
        );

        self.server_verifying_key
            .verify(data, &sig)
            .context("Signature verification failed")?;

        Ok(())
    }

    /// Get server public key
    pub fn server_public_key(&self) -> &VerifyingKey {
        &self.server_verifying_key
    }
}

#[async_trait::async_trait]
impl SessionAuth for AuthService {
    async fn create_join_token(
        &self,
        session_id: &str,
        role: Role,
        ttl: Duration,
    ) -> Result<String, AuthError> {
        self.create_join_token(session_id.to_string(), role, ttl)
            .map_err(|e| AuthError::Internal(e.to_string()))
    }

    async fn verify_join_token(&self, token: &str) -> Result<(String, Role), AuthError> {
        self.verify_join_token(token)
            .map_err(|e| AuthError::Invalid(e.to_string()))
    }
}

// Hex decoding helper
fn hex_decode(s: &str) -> Result<Vec<u8>, String> {
    // The slicing below is by byte index; a multi-byte character in a
    // (client-supplied) token would make it panic at a char boundary.
    if !s.is_ascii() {
        return Err("Invalid hex string".to_string());
    }
    if !s.len().is_multiple_of(2) {
        return Err("Invalid hex string length".to_string());
    }

    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(|e| format!("Invalid hex: {}", e)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config() -> Config {
        Config {
            jwt_secret: "test-secret-key-for-testing".to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn test_create_and_verify_token() {
        let config = test_config();
        let auth = AuthService::new(&config).unwrap();

        let token = auth
            .create_token(
                "peer123".to_string(),
                "session456".to_string(),
                Role::Editor,
                Duration::from_secs(3600),
            )
            .unwrap();

        let claims = auth.verify_token(&token).unwrap();
        assert_eq!(claims.sub, "peer123");
        assert_eq!(claims.session_id, "session456");
        assert_eq!(claims.role, Role::Editor);
        assert_eq!(claims.exp, claims.iat + 3600);
    }

    #[test]
    fn test_role_capabilities() {
        assert!(Role::Host.capabilities().contains(&"kick".to_string()));
        assert!(Role::Editor.capabilities().contains(&"edit".to_string()));
        assert!(Role::Observer.capabilities().contains(&"read".to_string()));
        assert!(!Role::Observer.capabilities().contains(&"edit".to_string()));
    }

    #[test]
    fn test_join_token() {
        let config = test_config();
        let auth = AuthService::new(&config).unwrap();

        let token = auth
            .create_join_token(
                "session789".to_string(),
                Role::Host,
                Duration::from_secs(3600),
            )
            .unwrap();

        let (session_id, role) = auth.verify_join_token(&token).unwrap();
        assert_eq!(session_id, "session789");
        assert_eq!(role, Role::Host);
    }

    #[test]
    fn a_join_token_is_its_own_relays_and_lasts_as_long_as_it_says() {
        let auth = AuthService::new(&test_config()).unwrap();
        let minute = Duration::from_secs(60);
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let made = |ago: u64| {
            let at = now.as_secs() - ago;
            auth.create_join_token_at(at, "s".into(), Role::Observer, minute)
                .unwrap()
        };
        let good = made(0);
        assert_eq!(
            auth.verify_join_token(&good).unwrap(),
            ("s".to_owned(), Role::Observer)
        );
        assert!(auth.verify_join_token(&made(61)).is_err(), "too old");
        let read = auth.read_join_token(&made(61)).unwrap();
        assert_eq!(read.expires_at, read.issued_at + 60);

        // Another relay's, and one with another relay's signature.
        let other = AuthService::new(&test_config()).unwrap();
        assert!(other.verify_join_token(&good).is_err());
        let hosts = auth
            .create_join_token("s".into(), Role::Host, minute)
            .unwrap();
        let (says, _) = hosts.split_once('.').unwrap();
        let (_, signature) = good.split_once('.').unwrap();
        let mixed = format!("{says}.{signature}");
        assert!(auth.verify_join_token(&mixed).is_err());
        for broken in ["", ".", "nonsense", says] {
            assert!(auth.verify_join_token(broken).is_err(), "{broken:?}");
        }
    }

    /// Tokens as older relays made them: one hex number, signed at its end.
    #[test]
    fn a_join_token_of_the_older_form_is_read() {
        let auth = AuthService::new(&test_config()).unwrap();
        let hex = |bytes: &[u8]| bytes.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let says = br#"{"session_id":"s","role":"host","exp":4102444800}"#;
        let token = format!("{}{}", hex(says), hex(&auth.sign_data(says)));
        let read = auth.read_join_token(&token).unwrap();
        assert_eq!((&*read.session_id, read.role), ("s", Role::Host));
        assert_eq!((read.issued_at, read.expires_at), (0, 4_102_444_800));

        let other = AuthService::new(&test_config()).unwrap();
        assert!(other.read_join_token(&token).is_err());
        for broken in ["abc", "zz", "é", &hex(says), &token[2..]] {
            assert!(auth.read_join_token(broken).is_err(), "{broken:?}");
        }
        assert_eq!(hex_decode("00ff10"), Ok(vec![0, 255, 16]));
    }

    #[tokio::test]
    async fn the_shared_interface_makes_the_same_join_tokens() {
        let auth = AuthService::new(&test_config()).unwrap();
        let minute = Duration::from_secs(60);
        let shared: &dyn SessionAuth = &auth;
        let token = shared
            .create_join_token("s", Role::Editor, minute)
            .await
            .unwrap();
        let read = auth.verify_join_token(&token).unwrap();
        assert_eq!(read, ("s".to_owned(), Role::Editor));
        assert_eq!(shared.verify_join_token(&token).await.unwrap(), read);
        assert!(shared.verify_join_token("nonsense").await.is_err());
    }

    #[test]
    fn test_sign_and_verify() {
        let config = test_config();
        let auth = AuthService::new(&config).unwrap();

        let data = b"test data to sign";
        let signature = auth.sign_data(data);

        assert!(auth.verify_signature(data, &signature).is_ok());

        // Tampered data should fail
        let tampered = b"tampered data";
        assert!(auth.verify_signature(tampered, &signature).is_err());
    }

    #[test]
    fn nobody_signs_in_with_the_example_secret() {
        const EXAMPLE: &str = "change-this-secret-in-production";
        let with = |secret: &str| {
            AuthService::new(&Config {
                jwt_secret: secret.to_owned(),
                ..Config::default()
            })
            .unwrap()
        };
        let signed = |secret: &str| {
            let claims = Claims {
                sub: "somebody".into(),
                session_id: "auth".into(),
                role: Role::Editor,
                capabilities: Vec::new(),
                exp: u64::from(u32::MAX),
                iat: 0,
                nbf: 0,
            };
            let key = EncodingKey::from_secret(secret.as_bytes()).unwrap();
            encode(&Header::default(), &claims, &key).unwrap()
        };
        let upper = EXAMPLE.to_uppercase();
        for secret in ["", " ", EXAMPLE, upper.as_str(), &format!("{EXAMPLE}\n")] {
            let auth = with(secret);
            if !secret.is_empty() {
                assert!(auth.verify_token(&signed(secret)).is_err(), "{secret:?}");
            }
            let (one, warning) = signing_secret(secret);
            assert_ne!(one, signing_secret(secret).0);
            assert!(warning.unwrap().contains("PULSAR_JWT_SECRET"));
        }
        let own = "q3Yk0v8mQm3m1m0bqk2bq0a8m4o0yJ2f0b7rX1c9d5E=";
        assert!(with(own).verify_token(&signed(own)).is_ok());
        assert_eq!(signing_secret(own), (own.to_owned(), None));
        let (short, warning) = signing_secret("short");
        assert_eq!(short, "short");
        assert!(warning.is_some());
    }
}
