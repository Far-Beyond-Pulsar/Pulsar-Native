//! Managed installs on the web: a browser has nothing to install into, so
//! nothing is fetched. Same API as `transport.rs`.

/// Always refuses.
pub fn fetch(url: &str) -> Result<Vec<u8>, String> {
    Err(format!(
        "could not download {url}: not available in a browser"
    ))
}

/// Always refuses.
pub fn fetch_with(url: &str, _received: &mut dyn FnMut(u64)) -> Result<Vec<u8>, String> {
    fetch(url)
}
