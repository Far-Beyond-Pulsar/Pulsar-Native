use anyhow::{Context, Result};
use chrono::{DateTime, NaiveDateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use crate::config::Config;
use crate::metrics::METRICS;
use crate::transport::quic::read_certificates;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthStatus {
    pub status: String,
    pub timestamp: u64,
    pub checks: Vec<HealthCheck>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HealthCheck {
    pub name: String,
    pub status: CheckStatus,
    pub message: Option<String>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    Healthy,
    Degraded,
    Unhealthy,
}

/// A certificate that ends sooner than this is reported as degraded.
const CERTIFICATE_WARNING: Duration = Duration::from_secs(14 * 24 * 60 * 60);

pub struct HealthChecker {
    config: Arc<Config>,
}

impl HealthChecker {
    pub fn new(config: Arc<Config>) -> Self {
        Self { config }
    }

    /// Perform all health checks
    pub async fn check_health(&self) -> HealthStatus {
        let mut checks = Vec::new();

        // Check database connectivity
        if self.config.database_url.is_some() {
            checks.push(self.check_database().await);
        }

        // Check TLS certificates validity
        if self.config.tls_cert_path.is_some() {
            checks.push(self.check_certificates().await);
        }

        checks.extend(self.check_load().await);
        Self::status(checks)
    }

    /// Whether this server can take more clients. Only its load counts:
    /// sessions need neither the database nor the QUIC certificate, so a fault
    /// there is reported by [`Self::check_health`] and takes nobody offline.
    pub async fn check_readiness(&self) -> HealthStatus {
        Self::status(self.check_load().await.into())
    }

    async fn check_load(&self) -> [HealthCheck; 2] {
        [self.check_sessions().await, self.check_relay_health().await]
    }

    fn status(checks: Vec<HealthCheck>) -> HealthStatus {
        let timestamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let status = if checks.iter().all(|c| c.status == CheckStatus::Healthy) {
            "healthy".to_string()
        } else if checks.iter().any(|c| c.status == CheckStatus::Unhealthy) {
            "unhealthy".to_string()
        } else {
            "degraded".to_string()
        };

        HealthStatus {
            status,
            timestamp,
            checks,
        }
    }

    /// Whether the database answered the last time it was asked
    /// (`PersistenceLayer::watch_database`).
    async fn check_database(&self) -> HealthCheck {
        let start = SystemTime::now();
        let name = "database".to_string();

        let status = if METRICS.database_health.get() > 0.5 {
            CheckStatus::Healthy
        } else {
            CheckStatus::Unhealthy
        };

        let duration_ms = start.elapsed().unwrap_or_default().as_millis() as u64;

        HealthCheck {
            name,
            status: status.clone(),
            message: if status == CheckStatus::Healthy {
                Some("Database connection healthy".to_string())
            } else {
                Some("Database connection failed".to_string())
            },
            duration_ms,
        }
    }

    /// Whether the certificate file holds a certificate that is valid now.
    async fn check_certificates(&self) -> HealthCheck {
        let start = SystemTime::now();
        let (status, message) = match self.config.tls_cert_path.as_deref().map(validity) {
            Some(Ok(validity)) => judge(validity, Utc::now()),
            Some(Err(error)) => (CheckStatus::Unhealthy, format!("{error:#}")),
            None => (CheckStatus::Healthy, "No certificate is set".to_string()),
        };
        HealthCheck {
            name: "certificates".to_string(),
            status,
            message: Some(message),
            duration_ms: start.elapsed().unwrap_or_default().as_millis() as u64,
        }
    }

    /// How many of the allowed sessions are open.
    async fn check_sessions(&self) -> HealthCheck {
        let start = SystemTime::now();
        let name = "sessions".to_string();

        let active_sessions = METRICS.sessions_active.get();
        let max_sessions = self.config.max_sessions as f64;

        let status = if active_sessions < max_sessions * 0.8 {
            CheckStatus::Healthy
        } else if active_sessions < max_sessions * 0.95 {
            CheckStatus::Degraded
        } else {
            CheckStatus::Unhealthy
        };

        let duration_ms = start.elapsed().unwrap_or_default().as_millis() as u64;

        HealthCheck {
            name,
            status,
            message: Some(format!(
                "Active sessions: {}/{}",
                active_sessions, max_sessions
            )),
            duration_ms,
        }
    }

    /// Check relay health
    async fn check_relay_health(&self) -> HealthCheck {
        let start = SystemTime::now();
        let name = "relay".to_string();

        let active_relays = METRICS.relay_connections_active.get();

        let status = if active_relays < 1000.0 {
            CheckStatus::Healthy
        } else if active_relays < 5000.0 {
            CheckStatus::Degraded
        } else {
            CheckStatus::Unhealthy
        };

        let duration_ms = start.elapsed().unwrap_or_default().as_millis() as u64;

        HealthCheck {
            name,
            status,
            message: Some(format!("Active relay connections: {}", active_relays)),
            duration_ms,
        }
    }

    /// Simple liveness check (always returns healthy if service is running)
    pub async fn liveness_check(&self) -> HealthStatus {
        let timestamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());

        HealthStatus {
            status: "healthy".to_string(),
            timestamp,
            checks: vec![HealthCheck {
                name: "liveness".to_string(),
                status: CheckStatus::Healthy,
                message: Some("Service is running".to_string()),
                duration_ms: 0,
            }],
        }
    }
}

/// From when until when a certificate is valid.
type Validity = (DateTime<Utc>, DateTime<Utc>);

fn judge((from, until): Validity, now: DateTime<Utc>) -> (CheckStatus, String) {
    if now < from {
        let message = format!("The certificate is not valid before {from}");
        return (CheckStatus::Unhealthy, message);
    }
    if now >= until {
        let message = format!("The certificate expired at {until}");
        return (CheckStatus::Unhealthy, message);
    }
    let status = if now + CERTIFICATE_WARNING >= until {
        CheckStatus::Degraded
    } else {
        CheckStatus::Healthy
    };
    (status, format!("The certificate is valid until {until}"))
}

/// The time in which every certificate of the file is valid.
fn validity(path: &Path) -> Result<Validity> {
    let mut both: Option<Validity> = None;
    for certificate in read_certificates(path)? {
        let (from, until) =
            read_validity(&certificate).context("The certificate has no readable dates")?;
        both = Some(match both {
            Some((first, last)) => (first.max(from), last.min(until)),
            None => (from, until),
        });
    }
    both.context("The certificate file holds no certificate")
}

/// The `validity` of an X.509 certificate (RFC 5280, section 4.1).
fn read_validity(certificate: &[u8]) -> Option<Validity> {
    const SEQUENCE: u8 = 0x30;
    const VERSION: u8 = 0xa0;
    let (tag, certificate, _) = read_der(certificate)?;
    let (body_tag, body, _) = read_der(certificate)?;
    if (tag, body_tag) != (SEQUENCE, SEQUENCE) {
        return None;
    }
    // The version, which may be left out, the serial number, the signature
    // algorithm and the issuer stand before it.
    let (first, _, mut rest) = read_der(body)?;
    for _ in 0..if first == VERSION { 3 } else { 2 } {
        rest = read_der(rest)?.2;
    }
    let (tag, validity, _) = read_der(rest)?;
    if tag != SEQUENCE {
        return None;
    }
    let (from_tag, from, rest) = read_der(validity)?;
    let (until_tag, until, _) = read_der(rest)?;
    Some((read_time(from_tag, from)?, read_time(until_tag, until)?))
}

/// The tag and content of the first DER element, and what follows it.
fn read_der(bytes: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = bytes.split_first()?;
    let (&short, rest) = rest.split_first()?;
    let (length, rest) = if short < 0x80 {
        (usize::from(short), rest)
    } else {
        let count = usize::from(short & 0x7f);
        if !(1..=4).contains(&count) {
            return None;
        }
        let (digits, rest) = rest.split_at_checked(count)?;
        let length = digits
            .iter()
            .fold(0, |sum, digit| sum << 8 | usize::from(*digit));
        (length, rest)
    };
    let (content, rest) = rest.split_at_checked(length)?;
    Some((tag, content, rest))
}

fn read_time(tag: u8, text: &[u8]) -> Option<DateTime<Utc>> {
    const UTC_TIME: u8 = 0x17;
    const GENERALIZED_TIME: u8 = 0x18;
    let text = std::str::from_utf8(text).ok()?;
    let text = match tag {
        // Two digits of the year: 50 to 99 are 1950 to 1999.
        UTC_TIME => {
            let century = if text.get(..2)? < "50" { "20" } else { "19" };
            format!("{century}{text}")
        }
        GENERALIZED_TIME => text.to_string(),
        _ => return None,
    };
    let time = NaiveDateTime::parse_from_str(&text, "%Y%m%d%H%M%SZ").ok()?;
    Some(time.and_utc())
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;

    /// A checker of a file with one certificate, valid between these days.
    fn checker(from: (i32, u8, u8), until: (i32, u8, u8)) -> HealthChecker {
        let mut params = rcgen::CertificateParams::default();
        params.not_before = rcgen::date_time_ymd(from.0, from.1, from.2);
        params.not_after = rcgen::date_time_ymd(until.0, until.1, until.2);
        let (certificate, _) = pulsar_net::game::self_signed(params).unwrap();
        let body = base64::engine::general_purpose::STANDARD.encode(&certificate);
        checker_of(&format!(
            "-----BEGIN CERTIFICATE-----\n{body}\n-----END CERTIFICATE-----\n"
        ))
    }

    #[expect(clippy::disallowed_methods)]
    fn checker_of(pem: &str) -> HealthChecker {
        let name = format!("pulsar-relay-{}.pem", uuid::Uuid::new_v4());
        let path = std::env::temp_dir().join(name);
        std::fs::write(&path, pem).unwrap();
        HealthChecker::new(Arc::new(Config {
            tls_cert_path: Some(path),
            ..Default::default()
        }))
    }

    async fn certificates(checker: HealthChecker) -> (CheckStatus, String, String) {
        let health = checker.check_health().await;
        #[expect(clippy::disallowed_methods)]
        std::fs::remove_file(checker.config.tls_cert_path.as_ref().unwrap()).unwrap();
        let check = health.checks.iter().find(|c| c.name == "certificates");
        let check = check.unwrap().clone();
        (check.status, check.message.unwrap(), health.status)
    }

    #[tokio::test]
    async fn an_expired_certificate_is_unhealthy() {
        // One date in each of the two forms: 2050 and later are written out.
        let (status, message, all) = certificates(checker((2020, 1, 1), (2021, 2, 3))).await;
        assert_eq!(
            (status, all.as_str()),
            (CheckStatus::Unhealthy, "unhealthy")
        );
        assert!(message.contains("expired at 2021-02-03"), "{message}");

        let (status, message, _) = certificates(checker((2020, 1, 1), (2090, 5, 6))).await;
        assert_eq!(status, CheckStatus::Healthy, "{message}");
        assert!(message.contains("until 2090-05-06"), "{message}");

        let (status, message, _) = certificates(checker((2080, 1, 1), (2090, 5, 6))).await;
        assert_eq!(status, CheckStatus::Unhealthy, "{message}");
    }

    #[tokio::test]
    async fn a_file_without_a_certificate_is_unhealthy() {
        assert_eq!(
            certificates(checker_of("no certificate")).await.0,
            CheckStatus::Unhealthy
        );
    }

    #[test]
    fn a_certificate_warns_before_it_ends() {
        let day = |day| {
            let date = chrono::NaiveDate::from_ymd_opt(2026, 3, day).unwrap();
            date.and_time(chrono::NaiveTime::MIN).and_utc()
        };
        let validity = (day(1), day(30));
        assert_eq!(judge(validity, day(15)).0, CheckStatus::Healthy);
        assert_eq!(judge(validity, day(16)).0, CheckStatus::Degraded);
        assert_eq!(judge(validity, day(30)).0, CheckStatus::Unhealthy);
    }

    #[test]
    fn damaged_certificates_are_refused() {
        for bytes in [
            &[][..],
            &[0x30],
            &[0x30, 0x84, 0xff, 0xff, 0xff, 0xff],
            &[0x30, 0],
        ] {
            assert!(read_validity(bytes).is_none(), "{bytes:?}");
        }
    }
}
