//! URL Nodes
//!
//! Nodes for parsing and manipulating URLs in Pulsar blueprints.
//!
//! # Node Category: URL
//!
//! Provides utilities for breaking down and building URLs.

use crate::blueprint;
use std::fmt::Write as _;

/// Parse a URL into its components.
///
/// # Inputs
/// - `url`: The URL string to parse
///
/// # Returns
/// A JSON object with `scheme`, `host`, `port`, `path`, `query` and
/// `fragment`, which JSON Get reads. A part that the URL does not have is
/// empty, and `port` is then the usual one of the scheme. Empty if it is not a
/// URL.
///
/// # URL Parse
/// Splits a URL into a JSON object with scheme, host, port, path, query and fragment. Read them with JSON Get.
#[blueprint(type: crate::NodeTypes::pure, category: "URL")]
pub fn parse_url(url: String) -> String {
    let Ok(url) = url::Url::parse(&url) else {
        return String::new();
    };
    let port = url.port_or_known_default();
    serde_json::json!({
        "scheme": url.scheme(),
        "host": url.host_str().unwrap_or_default(),
        "port": port.map(|port| port.to_string()).unwrap_or_default(),
        "path": url.path(),
        "query": url.query().unwrap_or_default(),
        "fragment": url.fragment().unwrap_or_default(),
    })
    .to_string()
}

/// Build a URL from components.
///
/// # Inputs
/// - `base`: The base URL
/// - `path`: The path to append
///
/// # Returns
/// The path directly after the base.
///
/// # URL Build
/// Constructs a URL from base and path.
#[blueprint(type: crate::NodeTypes::pure, category: "URL")]
pub fn build_url(base: String, path: String) -> String {
    format!("{}{}", base, path)
}

/// Encode a string for use in a URL.
///
/// # Inputs
/// - `s`: The string to encode
///
/// # Returns
/// The text with every byte but letters, digits, `-`, `_`, `.` and `~` as
/// `%XX`.
///
/// # URL Encode
/// Encodes a string for use in a URL.
#[blueprint(type: crate::NodeTypes::pure, category: "URL")]
pub fn url_encode(s: String) -> String {
    let mut encoded = String::with_capacity(s.len());
    for byte in s.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

/// Decode a URL-encoded string.
///
/// # Inputs
/// - `s`: The string to decode
///
/// # Returns
/// The decoded text. A `%` without two hexadecimal digits after it stays as it
/// is.
///
/// # URL Decode
/// Decodes a URL-encoded string.
#[blueprint(type: crate::NodeTypes::pure, category: "URL")]
pub fn url_decode(s: String) -> String {
    let digit = |byte: Option<&u8>| char::from(*byte?).to_digit(16);
    let (from, mut decoded, mut at) = (s.as_bytes(), Vec::with_capacity(s.len()), 0);
    while let Some(&byte) = from.get(at) {
        let pair = (byte == b'%').then(|| (digit(from.get(at + 1)), digit(from.get(at + 2))));
        if let Some((Some(high), Some(low))) = pair {
            decoded.push((high << 4 | low) as u8);
            at += 3;
        } else {
            decoded.push(byte);
            at += 1;
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::nodes::json::json_get;

    #[test]
    fn a_url_is_split_into_its_parts() {
        let part = |url: &str, key: &str| json_get(parse_url(url.to_owned()), key.to_owned());
        let url = "https://example.com:8080/a/b.html?x=1&y=2#top";
        let parts = [
            ("scheme", "https"),
            ("host", "example.com"),
            ("port", "8080"),
            ("path", "/a/b.html"),
            ("query", "x=1&y=2"),
            ("fragment", "top"),
        ];
        for (key, value) in parts {
            assert_eq!(part(url, key), value, "{key}");
        }
        assert_eq!(part("http://example.com", "port"), "80");
        assert_eq!(part("http://example.com", "query"), "");
        assert_eq!(parse_url("not a url".to_owned()), "");
    }

    #[test]
    fn text_is_encoded_and_decoded() {
        let text = "a b/ü&50%~";
        let encoded = url_encode(text.to_owned());
        assert_eq!(encoded, "a%20b%2F%C3%BC%2650%25~");
        assert_eq!(url_decode(encoded), text);
        for kept in ["100%", "%4", "%zz", "a+b"] {
            assert_eq!(url_decode(kept.to_owned()), kept);
        }
    }
}
