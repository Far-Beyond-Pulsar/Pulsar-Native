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
    get(url, true, MAX_DOWNLOAD_BYTES, received)
}

/// The request of [`fetch_with`]. Tests reach a local server over plain HTTP.
fn get(
    url: &str,
    https_only: bool,
    limit: u64,
    received: &mut dyn FnMut(u64),
) -> Result<Vec<u8>, String> {
    let failed = |error: &dyn std::fmt::Display| format!("could not download {url}: {error}");
    let agent = ureq::Agent::config_builder()
        .https_only(https_only)
        .timeout_global(Some(Duration::from_secs(900)))
        .user_agent("pulsar-installer")
        .build()
        .new_agent();
    let mut response = agent.get(url).call().map_err(|e| failed(&e))?;
    let mut reader = response.body_mut().with_config().limit(limit).reader();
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

#[cfg(test)]
mod tests {
    use wiremock::matchers::{header, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    /// A local web server answering `at` once with `answer`. Its runtime
    /// answers while the test thread downloads.
    fn serve(at: &str, answer: ResponseTemplate) -> (tokio::runtime::Runtime, MockServer) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let server = runtime.block_on(async {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path(at))
                .and(header("User-Agent", "pulsar-installer"))
                .respond_with(answer)
                .expect(1)
                .mount(&server)
                .await;
            server
        });
        (runtime, server)
    }

    fn fetch_local(server: &MockServer, at: &str, limit: u64) -> Result<Vec<u8>, String> {
        get(&format!("{}{at}", server.uri()), false, limit, &mut |_| {})
    }

    #[test]
    fn the_whole_body_arrives_and_its_bytes_are_counted() {
        let body: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
        let answer = ResponseTemplate::new(200).set_body_bytes(body.clone());
        let (_runtime, server) = serve("/x.zip", answer);
        let mut counts = Vec::new();
        let url = format!("{}/x.zip", server.uri());
        // A body exactly as long as the limit is allowed.
        let got = get(&url, false, body.len() as u64, &mut |n| counts.push(n)).unwrap();
        assert_eq!(got, body);
        assert!(
            counts.windows(2).all(|pair| pair[0] < pair[1]),
            "{counts:?}"
        );
        assert_eq!(counts.last(), Some(&(body.len() as u64)));
    }

    #[test]
    fn a_redirect_is_followed() {
        let answer = ResponseTemplate::new(302).insert_header("Location", "/there");
        let (runtime, server) = serve("/here", answer);
        runtime.block_on(
            Mock::given(path("/there"))
                .respond_with(ResponseTemplate::new(200).set_body_string("abc"))
                .expect(1)
                .mount(&server),
        );
        assert_eq!(fetch_local(&server, "/here", 100).unwrap(), b"abc");
    }

    #[test]
    fn a_download_of_the_wrong_size_is_refused() {
        let answer = ResponseTemplate::new(200).set_body_string("abc");
        let (_runtime, server) = serve("/x.zip", answer);
        let got = fetch_local(&server, "/x.zip", 100).unwrap();
        let why = crate::verify(&got, 4, "").unwrap_err();
        assert!(why.contains("3 bytes, not the 4"), "{why}");
    }

    #[test]
    fn a_body_over_the_limit_is_not_kept() {
        let answer = ResponseTemplate::new(200).set_body_string("abcd");
        let (_runtime, server) = serve("/x.zip", answer);
        let why = fetch_local(&server, "/x.zip", 3).unwrap_err();
        assert!(why.contains("limit"), "{why}");
    }

    #[test]
    fn an_error_status_is_reported_with_the_address() {
        let (_runtime, server) = serve("/gone.zip", ResponseTemplate::new(404));
        let why = fetch_local(&server, "/gone.zip", 100).unwrap_err();
        assert!(why.contains("404") && why.contains("/gone.zip"), "{why}");
    }
}
