//! What GitHub's API says about a repository's releases.
//!
//! This reads and checks the answers; which release to take is the caller's
//! choice.

use serde::Deserialize;

/// How many releases one page of [`releases_url`] holds.
pub const PER_PAGE: usize = 30;

#[derive(Clone, Debug, Deserialize)]
pub struct Release {
    pub tag_name: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    /// RFC 3339, absent while a release is a draft.
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub assets: Vec<Asset>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Asset {
    pub name: String,
    pub size: u64,
    /// `sha256:<hex>`; older releases have none.
    #[serde(default)]
    pub digest: Option<String>,
    /// RFC 3339: when the file was last changed.
    #[serde(default)]
    pub updated_at: Option<String>,
    pub browser_download_url: String,
}

impl Asset {
    /// The file's published SHA-256, in lower case hex.
    pub fn sha256(&self) -> Option<String> {
        let hex = self.digest.as_deref()?.strip_prefix("sha256:")?;
        (hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| hex.to_ascii_lowercase())
    }
}

/// Whether `repository` is an `owner/repository` that can go into an address.
pub fn is_repository(repository: &str) -> bool {
    let part = |part: &str| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    };
    repository
        .split_once('/')
        .is_some_and(|(owner, name)| part(owner) && part(name))
}

/// The address of one page (from 1) of `repository`'s releases, newest first.
pub fn releases_url(repository: &str, page: u32) -> String {
    format!("https://api.github.com/repos/{repository}/releases?per_page={PER_PAGE}&page={page}")
}

/// The address of the release tagged `tag`.
pub fn release_url(repository: &str, tag: &str) -> String {
    format!("https://api.github.com/repos/{repository}/releases/tags/{tag}")
}

/// Whether `url` is a release file of `repository`, over HTTPS.
pub fn is_asset_url(repository: &str, url: &str) -> bool {
    let prefix = format!("https://github.com/{repository}/releases/download/");
    url.get(..prefix.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(&prefix))
        && url.len() > prefix.len()
        && !url.contains(['?', '#', '\\'])
        && !url[prefix.len()..].split('/').any(|part| part == "..")
}

/// Read a page of releases.
pub fn parse_releases(body: &[u8]) -> Result<Vec<Release>, String> {
    serde_json::from_slice(body).map_err(|e| format!("GitHub's list of releases is not one: {e}"))
}

/// Read one release.
pub fn parse_release(body: &[u8]) -> Result<Release, String> {
    serde_json::from_slice(body).map_err(|e| format!("GitHub's release is not one: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_of_releases_is_read() {
        let hex = "a".repeat(64);
        let body = format!(
            r#"[{{"tag_name":"v1.2.0","draft":false,"prerelease":false,
                 "published_at":"2026-12-24T10:00:00Z","extra":1,
                 "assets":[{{"name":"a.gz","size":3,"digest":"sha256:{hex}",
                   "updated_at":null,"browser_download_url":"https://github.com/o/r/releases/download/v1.2.0/a.gz"}}]}},
                {{"tag_name":"v1.1.0","assets":[]}}]"#
        );
        let releases = parse_releases(body.as_bytes()).unwrap();
        assert_eq!(releases.len(), 2);
        assert_eq!(releases[0].assets[0].sha256(), Some(hex));
        assert!(releases[1].published_at.is_none());
        assert!(parse_releases(b"{}").is_err());
    }

    #[test]
    fn only_a_sha256_digest_counts() {
        let mut asset = Asset {
            name: "a".into(),
            size: 1,
            digest: None,
            updated_at: None,
            browser_download_url: String::new(),
        };
        assert_eq!(asset.sha256(), None);
        for digest in ["sha1:abc", "sha256:xyz", "sha256:"] {
            asset.digest = Some(digest.into());
            assert_eq!(asset.sha256(), None, "{digest}");
        }
        asset.digest = Some(format!("sha256:{}", "A".repeat(64)));
        assert_eq!(asset.sha256(), Some("a".repeat(64)));
    }

    #[test]
    fn a_repository_is_an_owner_and_a_name() {
        assert!(is_repository("rust-lang/rust-analyzer"));
        for bad in ["a", "a/b/c", "a/..", "./b", "a/b?x", "/b", "a/"] {
            assert!(!is_repository(bad), "{bad}");
        }
    }

    #[test]
    fn a_file_is_taken_only_from_the_repositorys_releases_over_https() {
        let ok = "https://github.com/O/R/releases/download/v1/a.gz";
        assert!(is_asset_url("o/r", ok));
        for bad in [
            "http://github.com/o/r/releases/download/v1/a.gz",
            "https://github.com/o/other/releases/download/v1/a.gz",
            "https://github.com.evil.example/o/r/releases/download/v1/a.gz",
            "https://github.com/o/r/releases/download/../../../x",
            "https://github.com/o/r/releases/download/",
        ] {
            assert!(!is_asset_url("o/r", bad), "{bad}");
        }
    }
}
