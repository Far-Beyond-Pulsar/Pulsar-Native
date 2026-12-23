//! The HTTPS client.

use std::io::Read as _;
use std::time::Duration;

use crate::MAX_DOWNLOAD_BYTES;

/// The body of `url` (redirects followed, HTTPS only, at most
/// [`MAX_DOWNLOAD_BYTES`]), or why it could not be fetched.
pub fn fetch(url: &str) -> Result<Vec<u8>, String> {
    fetch_with(url, &mut |_| {})
}

/// [`fetch`], telling `received` how many bytes have arrived as they do.
pub fn fetch_with(url: &str, received: &mut dyn FnMut(u64)) -> Result<Vec<u8>, String> {
    if !url.starts_with("https://") {
        return Err(format!("refusing to download {url}: not HTTPS"));
    }
    let failed = |error: &dyn std::fmt::Display| format!("could not download {url}: {error}");
    let agent = ureq::Agent::config_builder()
        .https_only(true)
        .timeout_global(Some(Duration::from_secs(900)))
        .user_agent("pulsar-installer")
        .build()
        .new_agent();
    let mut response = agent.get(url).call().map_err(|e| failed(&e))?;
    let mut reader = response
        .body_mut()
        .with_config()
        .limit(MAX_DOWNLOAD_BYTES)
        .reader();
    let mut body = Vec::new();
    let mut chunk = vec![0; 64 * 1024];
    loop {
        match reader.read(&mut chunk).map_err(|e| failed(&e))? {
            0 => return Ok(body),
            read => {
                body.extend_from_slice(&chunk[..read]);
                received(body.len() as u64);
            }
        }
    }
}
