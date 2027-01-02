//! The HTTPS client.

use std::io::Read as _;
use std::time::Duration;

use crate::{FetchError, MAX_DOWNLOAD_BYTES};

/// A question to GitHub is short; a file may be large and the line slow.
fn timeout(url: &str) -> Duration {
    let asks = url.starts_with("https://api.github.com/");
    Duration::from_secs(if asks { 30 } else { 900 })
}

/// The body of `url`, telling `received` how many bytes have arrived as they
/// do.
pub fn try_fetch(url: &str, received: &mut dyn FnMut(u64)) -> Result<Vec<u8>, FetchError> {
    if !url.starts_with("https://") {
        return Err(FetchError::NotHttps);
    }
    let agent = ureq::Agent::config_builder()
        .https_only(true)
        .timeout_global(Some(timeout(url)))
        .user_agent("pulsar-installer")
        .build()
        .new_agent();
    let mut response = agent.get(url).call().map_err(|error| match error {
        ureq::Error::StatusCode(status) => FetchError::Status(status),
        error => FetchError::Transport(error.to_string()),
    })?;
    let mut reader = response
        .body_mut()
        .with_config()
        .limit(MAX_DOWNLOAD_BYTES)
        .reader();
    let mut body = Vec::new();
    let mut chunk = vec![0; 64 * 1024];
    loop {
        match reader
            .read(&mut chunk)
            .map_err(|error| FetchError::Transport(error.to_string()))?
        {
            0 => return Ok(body),
            read => {
                body.extend_from_slice(&chunk[..read]);
                received(body.len() as u64);
            }
        }
    }
}
