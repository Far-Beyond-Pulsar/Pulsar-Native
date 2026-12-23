//! Fetching a managed install over HTTPS, in process (#1940): no system
//! `curl`, `wget` or PowerShell. Every managed install downloads through this.
//! The transport is not trusted: what arrives is verified against a digest
//! pinned in the plugin ([`verify`], [`fetch_pinned`]) before anything is
//! unpacked, written or run.
//!
//! Nothing here decides to download: a caller does so only when the user asked
//! for what it installs.

use sha2::{Digest as _, Sha256};

#[cfg_attr(target_arch = "wasm32", path = "web.rs")]
mod transport;

pub use transport::{fetch, fetch_with};

/// The most a download may be: the archives installed are tens of MB.
pub const MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;

/// Refuse `bytes` unless they are `size` long and their SHA-256 is `sha256`
/// (hex).
pub fn verify(bytes: &[u8], size: u64, sha256: &str) -> Result<(), String> {
    if bytes.len() as u64 != size {
        return Err(format!(
            "the download is {} bytes, not the {size} expected",
            bytes.len()
        ));
    }
    let actual: String = Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if !actual.eq_ignore_ascii_case(sha256) {
        return Err(format!(
            "the download's SHA-256 is {actual}, not the {sha256} expected"
        ));
    }
    Ok(())
}

/// The file at `url`, only if it is the pinned one; `received` is told how
/// many bytes have arrived. What does not match is dropped: it was only ever
/// in memory.
pub fn fetch_pinned(
    url: &str,
    size: u64,
    sha256: &str,
    received: &mut dyn FnMut(u64),
) -> Result<Vec<u8>, String> {
    let bytes = fetch_with(url, received)?;
    verify(&bytes, size, sha256).map_err(|error| format!("refusing {url}: {error}"))?;
    Ok(bytes)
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
}
