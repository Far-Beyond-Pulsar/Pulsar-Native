//! Choosing the release to offer.

use pulsar_download::github::{self, Asset, Release, PER_PAGE};
use pulsar_download::FetchError;
use serde::{Deserialize, Serialize};

use super::{is_version, Pin, Platform, ReleaseSource};

/// A release is offered as the latest only once it is this old, so that a bad
/// one has time to be noticed.
const MIN_AGE_SECONDS: i64 = 3 * 24 * 60 * 60;
/// How many pages of releases are looked through.
const PAGES: u32 = 3;

/// The body of an address.
pub type Get<'a> = &'a dyn Fn(&str) -> Result<Vec<u8>, FetchError>;

/// One release file a person can be asked to download. The install uses exactly
/// these values.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Offer {
    /// The version as shown: the tag without its prefix.
    pub version: String,
    pub tag: String,
    /// The file's name.
    pub asset: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
    /// The release's day, `YYYY-MM-DD`.
    pub published: String,
}

/// Why there is nothing to offer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoOffer {
    NoneForPlatform,
    NoneWithChecksum,
    NoneOldEnough,
    NoSuchVersion(String),
    BadVersion(String),
    /// GitHub could not be asked or did not answer with releases.
    Fetch(String),
}

impl std::fmt::Display for NoOffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoneForPlatform => f.write_str("No release has a file for this system."),
            Self::NoneWithChecksum => {
                f.write_str("No release publishes a checksum for this system's file.")
            }
            Self::NoneOldEnough => {
                f.write_str("No release is three days old yet. A version can be chosen by hand.")
            }
            Self::NoSuchVersion(version) => write!(f, "There is no release {version}."),
            Self::BadVersion(version) => write!(f, "{version:?} is not a version."),
            Self::Fetch(why) => f.write_str(why),
        }
    }
}

/// The release of `source` to offer on `platform` at `now` (Unix seconds): the
/// pinned one if the description pins one, or else the `chosen` version, or else
/// the highest that is at least three days old.
pub fn find_offer(
    source: &ReleaseSource,
    chosen: Option<&str>,
    platform: Platform,
    now: i64,
    get: Get,
) -> Result<Offer, NoOffer> {
    if let Some(pin) = &source.download.pin {
        return pinned_offer(source, pin, chosen, platform, get);
    }
    match chosen {
        Some(version) => chosen_offer(source, version, platform, get),
        None => latest_offer(source, platform, now, get),
    }
}

/// The pinned release, with the pinned digest in place of GitHub's.
fn pinned_offer(
    source: &ReleaseSource,
    pin: &Pin,
    chosen: Option<&str>,
    platform: Platform,
    get: Get,
) -> Result<Offer, NoOffer> {
    let version = version_of(&pin.tag, source.download.tag.as_deref())
        .ok_or_else(|| NoOffer::BadVersion(pin.tag.clone()))?;
    if let Some(other) = chosen.filter(|chosen| *chosen != version) {
        return Err(NoOffer::NoSuchVersion(other.to_string()));
    }
    let url = github::release_url(&source.download.github, &pin.tag);
    let body = match get(&url) {
        Ok(body) => body,
        Err(FetchError::Status(404)) => return Err(NoOffer::NoSuchVersion(version.to_string())),
        Err(error) => return Err(NoOffer::Fetch(error.describe(&url))),
    };
    let release = github::parse_release(&body).map_err(NoOffer::Fetch)?;
    let asset = asset_of(source, &release, version, platform).ok_or(NoOffer::NoneForPlatform)?;
    let sha256 = pin
        .sha256
        .get(&asset.name)
        .ok_or(NoOffer::NoneForPlatform)?;
    Ok(offer(&release, asset, version, sha256.clone()))
}

fn latest_offer(
    source: &ReleaseSource,
    platform: Platform,
    now: i64,
    get: Get,
) -> Result<Offer, NoOffer> {
    let (mut any_asset, mut any_digest) = (false, false);
    let template = source.download.tag.as_deref();
    for page in 1..=PAGES {
        let url = github::releases_url(&source.download.github, page);
        let body = get(&url).map_err(|e| NoOffer::Fetch(e.describe(&url)))?;
        let releases = github::parse_releases(&body).map_err(NoOffer::Fetch)?;
        let count = releases.len();
        let mut best: Option<(Vec<u64>, Offer)> = None;
        for release in releases.iter().filter(|r| !r.draft && !r.prerelease) {
            let Some(version) = version_of(&release.tag_name, template) else {
                continue;
            };
            let Some(numbers) = numbers(version) else {
                continue;
            };
            let Some(asset) = asset_of(source, release, version, platform) else {
                continue;
            };
            any_asset = true;
            let Some(sha256) = asset.sha256() else {
                continue;
            };
            any_digest = true;
            if !old_enough(release, asset, now) {
                continue;
            }
            if best.as_ref().is_none_or(|(highest, _)| numbers > *highest) {
                best = Some((numbers, offer(release, asset, version, sha256)));
            }
        }
        if let Some((_, offer)) = best {
            return Ok(offer);
        }
        if count < PER_PAGE {
            break;
        }
    }
    Err(if !any_asset {
        NoOffer::NoneForPlatform
    } else if !any_digest {
        NoOffer::NoneWithChecksum
    } else {
        NoOffer::NoneOldEnough
    })
}

/// A version asked for by name: a prerelease counts and age does not.
fn chosen_offer(
    source: &ReleaseSource,
    version: &str,
    platform: Platform,
    get: Get,
) -> Result<Offer, NoOffer> {
    if !is_version(version) {
        return Err(NoOffer::BadVersion(version.to_string()));
    }
    let tags = match &source.download.tag {
        Some(template) => vec![template.replace("{version}", version)],
        None => vec![format!("v{version}"), version.to_string()],
    };
    for tag in tags {
        let url = github::release_url(&source.download.github, &tag);
        let body = match get(&url) {
            Ok(body) => body,
            Err(FetchError::Status(404)) => continue,
            Err(error) => return Err(NoOffer::Fetch(error.describe(&url))),
        };
        let release = github::parse_release(&body).map_err(NoOffer::Fetch)?;
        if release.draft {
            continue;
        }
        let asset =
            asset_of(source, &release, version, platform).ok_or(NoOffer::NoneForPlatform)?;
        let sha256 = asset.sha256().ok_or(NoOffer::NoneWithChecksum)?;
        return Ok(offer(&release, asset, version, sha256));
    }
    Err(NoOffer::NoSuchVersion(version.to_string()))
}

fn offer(release: &Release, asset: &Asset, version: &str, sha256: String) -> Offer {
    Offer {
        version: version.to_string(),
        tag: release.tag_name.clone(),
        asset: asset.name.clone(),
        url: asset.browser_download_url.clone(),
        size: asset.size,
        sha256,
        published: release
            .published_at
            .as_deref()
            .and_then(|at| at.get(..10))
            .unwrap_or_default()
            .to_string(),
    }
}

/// The version a tag names, if it is one of the tags that count.
pub(super) fn version_of<'a>(tag: &'a str, template: Option<&str>) -> Option<&'a str> {
    let version = match template {
        Some(template) => {
            let (before, after) = template.split_once("{version}")?;
            tag.strip_prefix(before)?.strip_suffix(after)?
        }
        None => tag.strip_prefix('v').unwrap_or(tag),
    };
    is_version(version).then_some(version)
}

/// What versions are ordered by: numbers separated by `.` or `-`.
pub(crate) fn numbers(version: &str) -> Option<Vec<u64>> {
    version
        .split(['.', '-'])
        .map(|part| {
            part.bytes()
                .all(|b| b.is_ascii_digit())
                .then(|| part.parse().ok())
                .flatten()
        })
        .collect()
}

fn asset_of<'a>(
    source: &ReleaseSource,
    release: &'a Release,
    version: &str,
    platform: Platform,
) -> Option<&'a Asset> {
    let download = &source.download;
    let name = download
        .asset_for
        .get(platform.os)
        .unwrap_or(&download.asset)
        .replace("{target}", platform.target)
        .replace("{version}", version);
    release.assets.iter().find(|asset| asset.name == name)
}

/// Old enough since the later of its publication and the file's last change, so
/// that a replaced file waits again.
fn old_enough(release: &Release, asset: &Asset, now: i64) -> bool {
    let seconds = |at: &str| {
        chrono::DateTime::parse_from_rfc3339(at)
            .ok()
            .map(|at| at.timestamp())
    };
    let Some(published) = release.published_at.as_deref().and_then(seconds) else {
        return false;
    };
    let changed = asset.updated_at.as_deref().and_then(seconds);
    now - published.max(changed.unwrap_or(published)) >= MIN_AGE_SECONDS
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use serde_json::{json, Value};

    use super::*;
    use crate::managed::testing::{source, PLATFORM};

    /// 2027-01-01T00:00:00Z.
    const NOW: i64 = 1_798_761_600;
    const HASH: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    fn release(tag: &str, published: &str) -> Value {
        json!({
            "tag_name": tag,
            "published_at": format!("{published}T00:00:00Z"),
            "assets": [{
                "name": "demo-x86_64-unknown-linux-gnu.gz",
                "size": 3,
                "digest": format!("sha256:{HASH}"),
                "browser_download_url":
                    format!("https://github.com/owner/repo/releases/download/{tag}/demo.gz"),
            }],
        })
    }

    fn latest(releases: Value) -> Result<Offer, NoOffer> {
        let body = releases.to_string().into_bytes();
        find_offer(&source("demo"), None, PLATFORM, NOW, &|_| Ok(body.clone()))
    }

    #[test]
    fn the_highest_version_wins_whatever_the_order() {
        let offer = latest(json!([
            release("v0.5.3", "2026-12-20"),
            release("v0.6.0", "2026-12-01"),
            release("v0.5.4", "2026-12-25"),
            release("nightly", "2026-12-25"),
        ]))
        .unwrap();
        assert_eq!(offer.version, "0.6.0");
        assert_eq!(offer.tag, "v0.6.0");
        assert_eq!(offer.published, "2026-12-01");
        let dated = latest(json!([
            release("2026-12-21", "2026-12-21"),
            release("2026-12-28", "2026-12-28"),
        ]))
        .unwrap();
        assert_eq!(dated.version, "2026-12-28");
    }

    #[test]
    fn a_release_waits_three_days_and_a_replaced_file_waits_again() {
        let offer = latest(json!([
            release("1.0.0", "2026-12-20"),
            release("1.1.0", "2026-12-30"),
        ]))
        .unwrap();
        assert_eq!(offer.version, "1.0.0");
        let mut replaced = release("1.1.0", "2026-12-20");
        replaced["assets"][0]["updated_at"] = json!("2026-12-31T00:00:00Z");
        assert_eq!(latest(json!([replaced])), Err(NoOffer::NoneOldEnough));
        assert_eq!(
            latest(json!([release("1.0.0", "2026-12-29")]))
                .unwrap()
                .version,
            "1.0.0",
            "exactly three days"
        );
    }

    #[test]
    fn drafts_prereleases_and_files_that_do_not_count_are_passed_over() {
        let mut draft = release("3.0.0", "2026-12-01");
        draft["draft"] = json!(true);
        let mut pre = release("2.0.0", "2026-12-01");
        pre["prerelease"] = json!(true);
        let offer = latest(json!([draft, pre, release("1.0.0", "2026-12-01")])).unwrap();
        assert_eq!(offer.version, "1.0.0");

        let mut other_system = release("1.0.0", "2026-12-01");
        other_system["assets"][0]["name"] = json!("demo-other.gz");
        assert_eq!(latest(json!([other_system])), Err(NoOffer::NoneForPlatform));
        let mut no_digest = release("1.0.0", "2026-12-01");
        no_digest["assets"][0]["digest"] = Value::Null;
        assert_eq!(latest(json!([no_digest])), Err(NoOffer::NoneWithChecksum));
    }

    #[test]
    fn a_tag_template_picks_its_own_tags() {
        let mut source = source("demo");
        source.download.tag = Some("server-v{version}".into());
        let body = json!([
            release("v9.0.0", "2026-12-01"),
            release("server-v1.0.0", "2026-12-01"),
        ])
        .to_string()
        .into_bytes();
        let offer = find_offer(&source, None, PLATFORM, NOW, &|_| Ok(body.clone())).unwrap();
        assert_eq!(offer.version, "1.0.0");
    }

    #[test]
    fn later_pages_are_read_until_one_has_a_release() {
        let asked = RefCell::new(Vec::new());
        let first: Vec<Value> = (0..PER_PAGE)
            .map(|_| release("nightly", "2026-12-01"))
            .collect();
        let offer = find_offer(&source("demo"), None, PLATFORM, NOW, &|url| {
            asked.borrow_mut().push(url.to_string());
            Ok(if url.ends_with("page=1") {
                json!(first).to_string().into_bytes()
            } else {
                json!([release("1.0.0", "2026-12-01")])
                    .to_string()
                    .into_bytes()
            })
        })
        .unwrap();
        assert_eq!(offer.version, "1.0.0");
        assert_eq!(asked.borrow().len(), 2);
    }

    #[test]
    fn a_chosen_version_is_looked_up_by_its_tag_with_no_wait() {
        let asked = RefCell::new(Vec::new());
        let mut pre = release("1.0.0-rc", "2026-12-31");
        pre["prerelease"] = json!(true);
        let offer = find_offer(&source("demo"), Some("1.0.0-rc"), PLATFORM, NOW, &|url| {
            asked.borrow_mut().push(url.to_string());
            if url.ends_with("/tags/v1.0.0-rc") {
                Err(FetchError::Status(404))
            } else {
                Ok(pre.to_string().into_bytes())
            }
        })
        .unwrap();
        assert_eq!(offer.version, "1.0.0-rc");
        assert_eq!(asked.borrow().len(), 2);
        let missing = find_offer(&source("demo"), Some("9.9.9"), PLATFORM, NOW, &|_| {
            Err(FetchError::Status(404))
        });
        assert_eq!(missing, Err(NoOffer::NoSuchVersion("9.9.9".into())));
        let bad = find_offer(&source("demo"), Some("../x"), PLATFORM, NOW, &|_| {
            panic!("a bad version asks nothing")
        });
        assert_eq!(bad, Err(NoOffer::BadVersion("../x".into())));
    }

    #[test]
    fn a_limit_is_said_plainly() {
        let error = find_offer(&source("demo"), None, PLATFORM, NOW, &|_| {
            Err(FetchError::Status(403))
        })
        .unwrap_err();
        assert!(error.to_string().contains("limiting"), "{error}");
    }

    #[test]
    fn a_pinned_release_is_offered_with_the_pinned_digest() {
        let mut source = source("demo");
        let asset = format!("demo-{}.gz", PLATFORM.target);
        source.download.pin = Some(Pin {
            tag: "v1.0.0".into(),
            sha256: [(asset, "1".repeat(64))].into(),
        });
        let body = serde_json::to_vec(&release("v1.0.0", "2026-12-01")).unwrap();
        let get = |url: &str| {
            assert!(url.ends_with("/releases/tags/v1.0.0"), "{url}");
            Ok(body.clone())
        };
        let offer = find_offer(&source, None, PLATFORM, NOW, &get).unwrap();
        assert_eq!(offer.sha256, "1".repeat(64));
        assert!(source.download.allows(&offer));
        assert!(find_offer(&source, Some("2.0.0"), PLATFORM, NOW, &get).is_err());
    }
}
