//! Web pages of a plugin, offered on its page in the Extensions window.

/// One of a plugin's web pages ([`crate::Facts::links`]). The names are fixed,
/// so every plugin shows the same ones in the same order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub label: &'static str,
    /// An `https://` address ([`is_web_address`]).
    pub url: String,
}

/// Whether `url` is an `https://` address. Nothing else is opened: a project's
/// own plugin must not start a program or open a local file through a link.
pub fn is_web_address(url: &str) -> bool {
    let rest = url.strip_prefix("https://").unwrap_or_default();
    !rest.is_empty() && !rest.starts_with('/') && !rest.contains(char::is_whitespace)
}
