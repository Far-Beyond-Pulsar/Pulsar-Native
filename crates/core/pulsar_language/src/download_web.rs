//! Managed installs on the web: a browser runs no language server, so nothing
//! is fetched. Same API as `download.rs`.

/// The most a download may be: a language server's archive is tens of MB.
pub const MAX_DOWNLOAD_BYTES: u64 = 512 * 1024 * 1024;

/// Always refuses: there is nothing to install into.
pub fn fetch(url: &str) -> Result<Vec<u8>, String> {
    Err(format!(
        "could not download {url}: not available in a browser"
    ))
}
