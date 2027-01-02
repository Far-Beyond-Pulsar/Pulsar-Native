//! Servers Pulsar downloads from their GitHub releases.
//!
//! A plugin only says where its server is released: a `[download]` table in the
//! server's description file, which becomes a [`ReleaseSource`] on the spec
//! ([`LanguageServerSpec::releases`](crate::LanguageServerSpec::releases)).
//! Everything else is the host's and is here: choosing a release
//! ([`find_offer`]), installing it under the tools folder and cleaning up
//! ([`Store`]).
//!
//! Nothing here decides to download: [`Store::install`] is called only when the
//! person approved the [`Offer`] it is given.

mod offer;
mod store;

use std::collections::BTreeMap;
use std::path::PathBuf;

use pulsar_download::names::is_safe_component;
use serde::Deserialize;

pub use offer::{find_offer, Get, NoOffer, Offer};
pub use store::{runs_version, Installed, State, Store, Tools};

/// The `[download]` table of a server's description file.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Download {
    /// `owner/repository`.
    pub github: String,
    /// The release file's name; may hold `{target}` and `{version}`.
    pub asset: String,
    /// The tags that count, holding `{version}` once. Without it `v1.2.3` and
    /// `1.2.3` both do.
    #[serde(default)]
    pub tag: Option<String>,
    /// `asset` for one system (`windows`, `linux`, `macos`).
    #[serde(default)]
    pub asset_for: BTreeMap<String, String>,
    /// The one release that is downloaded, whatever has come out since.
    #[serde(default)]
    pub pin: Option<Pin>,
    /// What this version does not know, which is only warned about.
    #[serde(flatten)]
    pub unknown: BTreeMap<String, toml::Value>,
}

/// `[download.pin]`: a release and the digest of each of its files, kept with
/// the description so that they are not read from the same place as the file.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Pin {
    pub tag: String,
    /// `sha256` by file name; a system without an entry gets no download.
    pub sha256: BTreeMap<String, String>,
}

impl Download {
    /// Whether `offer` is one this table lets be downloaded.
    pub fn allows(&self, offer: &Offer) -> bool {
        self.pin.as_ref().is_none_or(|pin| {
            pin.tag == offer.tag && pin.sha256.get(&offer.asset) == Some(&offer.sha256)
        })
    }
}

/// Where a server is released and what is needed to install it.
#[derive(Clone, Debug, PartialEq)]
pub struct ReleaseSource {
    /// The folder it is installed under, and how the person knows it.
    pub name: String,
    /// The program's file name, without `.exe`.
    pub program: String,
    /// What the program is started with, on top of the editor's environment.
    pub env: BTreeMap<String, String>,
    pub download: Download,
}

impl ReleaseSource {
    /// Refuse what cannot safely go into an address or a folder name, naming
    /// the key that is wrong.
    pub fn check(&self) -> Result<(), String> {
        let download = &self.download;
        if !pulsar_download::github::is_repository(&download.github) {
            return Err("download.github must be `owner/repository`".into());
        }
        for asset in std::iter::once(&download.asset).chain(download.asset_for.values()) {
            let filled = asset.replace("{target}", "x").replace("{version}", "x");
            if filled.contains(['{', '}']) || !is_safe_component(&filled) {
                return Err(format!(
                    "download.asset must be a file name, with only {{target}} and {{version}} filled in: {asset:?}"
                ));
            }
        }
        if let Some(system) = download
            .asset_for
            .keys()
            .find(|key| !matches!(key.as_str(), "windows" | "linux" | "macos"))
        {
            return Err(format!(
                "download.asset_for knows windows, linux and macos, not {system:?}"
            ));
        }
        if let Some(tag) = &download.tag {
            let rest = tag.replacen("{version}", "", 1);
            if !tag.contains("{version}")
                || !rest
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
            {
                return Err("download.tag must hold {version} once".into());
            }
        }
        if let Some(pin) = &download.pin {
            if offer::version_of(&pin.tag, download.tag.as_deref()).is_none() {
                return Err("download.pin.tag must name a version".into());
            }
            let hex = |d: &str| {
                d.len() == 64 && d.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            };
            if pin.sha256.is_empty() || !pin.sha256.values().all(|d| hex(d)) {
                return Err("download.pin.sha256 must hold lower-case sha256 digests".into());
            }
        }
        if !is_safe_component(&self.program) || self.program.to_ascii_lowercase().ends_with(".exe")
        {
            return Err("program must be a file name without .exe when it is downloaded".into());
        }
        let folder = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || "-_.".contains(c);
        if !is_safe_component(&self.name) || !self.name.chars().all(folder) {
            return Err(
                "name must be of a-z, 0-9, -, _ and . when the server is downloaded".into(),
            );
        }
        Ok(())
    }

    /// The program's file name on this system.
    pub fn program_file(&self) -> String {
        format!("{}{}", self.program, std::env::consts::EXE_SUFFIX)
    }

    /// The copy an older Pulsar left beside the program, if there is one.
    pub fn deps_copy(&self) -> Option<PathBuf> {
        let copy = deps_dir()?.join(self.program_file());
        engine_fs::FsProvider::exists(&engine_fs::providers::LocalFsProvider::new(), &copy)
            .unwrap_or(false)
            .then_some(copy)
    }
}

/// Whether `version` can go into an address and a folder name.
pub fn is_version(version: &str) -> bool {
    (1..=64).contains(&version.len())
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '_' | '-'))
        && !version.contains("..")
        && !version.starts_with(['.', '-'])
        && is_safe_component(version)
        && version != "state.json"
        && !version.ends_with(".partial")
}

/// The system a server is downloaded for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Platform {
    /// The Rust target triple (`{target}`).
    pub target: &'static str,
    /// As in `std::env::consts::OS`.
    pub os: &'static str,
}

impl Platform {
    /// The running editor's; `None` where there is no managed install.
    pub fn current() -> Option<Self> {
        let target = if cfg!(all(target_os = "windows", target_env = "msvc")) {
            if cfg!(target_arch = "x86_64") {
                "x86_64-pc-windows-msvc"
            } else if cfg!(target_arch = "aarch64") {
                "aarch64-pc-windows-msvc"
            } else {
                return None;
            }
        } else if cfg!(all(target_os = "linux", target_env = "gnu")) {
            if cfg!(target_arch = "x86_64") {
                "x86_64-unknown-linux-gnu"
            } else if cfg!(target_arch = "aarch64") {
                "aarch64-unknown-linux-gnu"
            } else {
                return None;
            }
        } else if cfg!(target_os = "macos") {
            if cfg!(target_arch = "x86_64") {
                "x86_64-apple-darwin"
            } else if cfg!(target_arch = "aarch64") {
                "aarch64-apple-darwin"
            } else {
                return None;
            }
        } else {
            return None;
        };
        Some(Self {
            target,
            os: std::env::consts::OS,
        })
    }
}

/// `deps/` beside the running program, where older Pulsars put servers.
pub(crate) fn deps_dir() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.join("deps"))
}

/// Whether `version` comes after `current`; versions that are not numbers only
/// have to differ.
pub fn is_newer(version: &str, current: &str) -> bool {
    match (offer::numbers(version), offer::numbers(current)) {
        (Some(version), Some(current)) => version > current,
        _ => version != current,
    }
}

/// Seconds since the Unix epoch.
pub fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_secs() as i64)
        .unwrap_or_default()
}

#[cfg(test)]
pub(crate) mod testing {
    use super::*;

    pub(crate) fn source(name: &str) -> ReleaseSource {
        ReleaseSource {
            name: name.into(),
            program: name.into(),
            env: BTreeMap::new(),
            download: Download {
                github: "owner/repo".into(),
                asset: format!("{name}-{{target}}.gz"),
                pin: None,
                tag: None,
                asset_for: BTreeMap::new(),
                unknown: BTreeMap::new(),
            },
        }
    }

    pub(crate) const PLATFORM: Platform = Platform {
        target: "x86_64-unknown-linux-gnu",
        os: "linux",
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_source_that_cannot_be_trusted_names_the_key() {
        assert_eq!(testing::source("demo").check(), Ok(()));
        type Break = fn(&mut ReleaseSource);
        let cases: [(Break, &str); 8] = [
            (|s| s.download.github = "a/b/c".into(), "download.github"),
            (|s| s.download.asset = "../x".into(), "download.asset"),
            (|s| s.download.asset = "x-{tag}".into(), "download.asset"),
            (
                |s| {
                    s.download.asset_for.insert("bsd".into(), "x".into());
                },
                "asset_for",
            ),
            (|s| s.download.tag = Some("release".into()), "download.tag"),
            (|s| s.program = "bin/x".into(), "program"),
            (|s| s.program = "x.exe".into(), "program"),
            (|s| s.name = "nul".into(), "name"),
        ];
        for (break_it, key) in cases {
            let mut source = testing::source("demo");
            break_it(&mut source);
            let error = source.check().unwrap_err();
            assert!(error.contains(key), "{key}: {error}");
        }
    }

    #[test]
    fn a_newer_version_is_told_by_its_numbers() {
        assert!(is_newer("0.10.0", "0.9.0"));
        assert!(!is_newer("0.9.0", "0.9.0"));
        assert!(!is_newer("0.8.0", "0.9.0"));
        assert!(is_newer("1.0.0-rc", "0.9.0"));
    }

    #[test]
    fn a_version_text_cannot_leave_its_folder() {
        for good in ["0.6.0", "2026-12-28", "1.2.3+build_1"] {
            assert!(is_version(good), "{good}");
        }
        for bad in [
            "",
            ".1",
            "-1",
            "1..2",
            "1/2",
            "1 2",
            "a\\b",
            "nul",
            "state.json",
            "1.partial",
        ] {
            assert!(!is_version(bad), "{bad:?}");
        }
        assert!(!is_version(&"1".repeat(65)));
    }
}
