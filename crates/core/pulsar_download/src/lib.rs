//! Fetching a managed install over HTTPS, in process (#1940): no system
//! `curl`, `wget` or PowerShell. Every managed install downloads through this.
//! The transport is not trusted: what arrives is verified against a digest
//! ([`verify`]) before anything is unpacked, written or run. The digest is one
//! pinned in the plugin, or the one GitHub publishes for a release's file
//! ([`github`]). [`unpack`] writes an archive without letting an entry leave
//! the folder.
//!
//! Nothing here decides to download: a caller does so only when the user asked
//! for what it installs.

#![cfg_attr(test, expect(clippy::disallowed_methods))]

use std::time::Duration;

use sha2::{Digest as _, Sha256};

#[cfg_attr(target_arch = "wasm32", path = "web.rs")]
mod transport;

pub mod github;
pub mod names;
pub mod unpack;

pub use transport::try_fetch;

/// The most a download may be: the archives installed are tens of MB.
pub const MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;

/// How often [`with_retry`] tries before it gives up.
const ATTEMPTS: u32 = 3;

/// Why a fetch did not give a body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FetchError {
    /// The address is not HTTPS: nothing was requested.
    NotHttps,
    /// The server answered with this status.
    Status(u16),
    /// No answer, or one that ended early.
    Transport(String),
}

impl FetchError {
    /// Whether the same request may well work a moment later.
    pub fn is_transient(&self) -> bool {
        matches!(self, Self::Transport(_) | Self::Status(408 | 500..=599))
    }

    /// What a person reads about `url` failing like this.
    pub fn describe(&self, url: &str) -> String {
        match self {
            Self::NotHttps => format!("refusing to download {url}: not HTTPS"),
            Self::Status(status) => {
                let why = match status {
                    403 | 429 => {
                        "the server is limiting requests from this address; try again later"
                    }
                    404 => "there is nothing at this address",
                    500..=599 => "the server has a problem of its own; try again later",
                    _ => "the server refused the request",
                };
                format!("could not download {url}: {why} (HTTP {status})")
            }
            Self::Transport(error) => format!("could not download {url}: {error}"),
        }
    }
}

/// Call `attempt` until it works, fails in a way that will not change, or has
/// been tried [`ATTEMPTS`] times, calling `wait` in between.
pub fn with_retry<T>(
    mut attempt: impl FnMut() -> Result<T, FetchError>,
    mut wait: impl FnMut(Duration),
) -> Result<T, FetchError> {
    let mut tried = 1;
    loop {
        match attempt() {
            Err(error) if error.is_transient() && tried < ATTEMPTS => {
                wait(Duration::from_secs(u64::from(tried * tried)));
                tried += 1;
            }
            result => return result,
        }
    }
}

/// The body of `url` (redirects followed, HTTPS only, at most
/// [`MAX_DOWNLOAD_BYTES`]), or why it could not be fetched.
pub fn fetch(url: &str) -> Result<Vec<u8>, String> {
    fetch_with(url, &mut |_| {})
}

/// [`fetch`], telling `received` how many bytes have arrived as they do.
pub fn fetch_with(url: &str, received: &mut dyn FnMut(u64)) -> Result<Vec<u8>, String> {
    try_fetch(url, received).map_err(|error| error.describe(url))
}

/// Refuse `bytes` unless they are `size` long and their SHA-256 is `sha256`
/// (hex).
pub fn verify(bytes: &[u8], size: u64, sha256: &str) -> Result<(), String> {
    if bytes.len() as u64 != size {
        return Err(format!(
            "the download is {} bytes, not the {size} expected",
            bytes.len()
        ));
    }
    let actual = sha256_hex(bytes);
    if !actual.eq_ignore_ascii_case(sha256) {
        return Err(format!(
            "the download's SHA-256 is {actual}, not the {sha256} expected"
        ));
    }
    Ok(())
}

/// The SHA-256 of `bytes`, in lower case hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// SHA-256 of `abc`.
    const ABC: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    #[test]
    fn only_the_pinned_bytes_pass() {
        assert_eq!(verify(b"abc", 3, ABC), Ok(()));
        assert_eq!(verify(b"abc", 3, &ABC.to_uppercase()), Ok(()));
        assert!(verify(b"abd", 3, ABC).unwrap_err().contains("SHA-256"));
        assert!(verify(b"abc", 4, ABC).unwrap_err().contains("bytes"));
    }

    #[test]
    fn plain_http_is_refused_before_any_request() {
        let error = fetch("http://example.com/x.zip").unwrap_err();
        assert!(error.contains("not HTTPS"), "{error}");
    }

    #[test]
    fn a_transient_failure_is_tried_again_and_a_lasting_one_is_not() {
        let mut calls = 0;
        let mut waited = Vec::new();
        let result = with_retry(
            || {
                calls += 1;
                if calls < 3 {
                    Err(FetchError::Status(502))
                } else {
                    Ok(calls)
                }
            },
            |wait| waited.push(wait.as_secs()),
        );
        assert_eq!(result, Ok(3));
        assert_eq!(waited, [1, 4]);

        let mut calls = 0;
        let result: Result<(), _> = with_retry(
            || {
                calls += 1;
                Err(FetchError::Status(403))
            },
            |_| {},
        );
        assert_eq!(result, Err(FetchError::Status(403)));
        assert_eq!(calls, 1);

        let mut calls = 0;
        let result: Result<(), _> = with_retry(
            || {
                calls += 1;
                Err(FetchError::Transport("reset".into()))
            },
            |_| {},
        );
        assert!(result.is_err());
        assert_eq!(calls, 3);
    }

    #[test]
    fn a_limit_is_said_in_plain_words() {
        let said = FetchError::Status(403).describe("https://api.github.com/x");
        assert!(said.contains("limiting requests"), "{said}");
    }
}
