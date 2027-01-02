//! Managed installs on the web: a browser has nothing to install into, so
//! nothing is fetched. Same API as `transport.rs`.

use crate::FetchError;

/// Always refuses.
pub fn try_fetch(_url: &str, _received: &mut dyn FnMut(u64)) -> Result<Vec<u8>, FetchError> {
    Err(FetchError::Transport(
        "not available in a browser".to_string(),
    ))
}
