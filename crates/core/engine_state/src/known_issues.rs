//! Known problems of graphics cards and their drivers: the database
//! (`data/known_issues.json`) and which of its entries fit a computer.
//!
//! An entry with a `use_backend` is more than a notice. The graphics API it
//! names in `backend` is dangerous on the devices it fits, so Automatic picks
//! `use_backend` there ([`advice`]) and nothing starts the dangerous one
//! before a person has read the entry and insisted
//! ([`DevicePolicy::choose_backends`](crate::settings::DevicePolicy::choose_backends)).

use std::sync::LazyLock;

use serde::Deserialize;

use crate::settings::BackendPreference;

const ISSUE_DATABASE: &str = include_str!("../data/known_issues.json");

/// Machine details used to match the compiled compatibility database.
#[derive(Clone, Debug)]
pub struct HardwareProfile {
    /// Graphics API selected for wgpu (for example `Vulkan` or `DX12`).
    pub backend: String,
    /// Other graphics backends with at least one enumerated adapter.
    pub backend_alternatives: Vec<(String, String)>,
    /// GPU vendor, e.g. `NVIDIA` or `AMD`.
    pub manufacturer: String,
    /// GPU model name reported by wgpu.
    pub gpu_brand: String,
    /// GPU driver version reported by wgpu or the platform.
    pub driver: String,
    /// OS name and version, joined for matching (for example `Windows 11`).
    pub os: String,
    /// The processor this program was built for (`std::env::consts::ARCH`).
    pub arch: String,
}

#[derive(Clone, Debug, Deserialize)]
struct IssueDatabase {
    #[serde(default)]
    issues: Vec<KnownIssue>,
}

/// One entry of the database. A pattern that is empty or `*` fits everything.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct KnownIssue {
    pub id: String,
    pub title: String,
    pub description: String,
    #[serde(default)]
    pub manufacturer: String,
    #[serde(default)]
    pub driver: String,
    #[serde(default)]
    pub gpu_brand: String,
    /// A family of devices: the entry fits any one of these (none: all).
    #[serde(default)]
    pub devices: Vec<DevicePattern>,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub backend: String,
    /// The graphics API to use instead of `backend`, as the Graphics Backend
    /// setting writes it, where `backend` is too dangerous to start unasked.
    #[serde(default)]
    pub use_backend: Option<String>,
    pub engine_version: VersionRange,
}

/// One way to recognise a device of a family.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct DevicePattern {
    #[serde(default)]
    pub gpu_brand: String,
    #[serde(default)]
    pub arch: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct VersionRange {
    /// Inclusive lower bound. Omit to match all earlier versions.
    pub min_inclusive: Option<String>,
    /// Exclusive upper bound. Omit to match all later versions.
    pub max_exclusive: Option<String>,
}

impl KnownIssue {
    fn matches(&self, profile: &HardwareProfile, engine_version: &str) -> bool {
        self.matches_device(profile)
            && wildcard_matches(&self.driver, &profile.driver)
            && wildcard_matches(&self.backend, &profile.backend)
            && self.engine_version.matches(engine_version)
    }

    /// Whether the entry is about this computer, whatever it draws with.
    fn matches_device(&self, profile: &HardwareProfile) -> bool {
        let family = self.devices.is_empty()
            || (self.devices.iter()).any(|device| {
                wildcard_matches(&device.gpu_brand, &profile.gpu_brand)
                    && wildcard_matches(&device.arch, &profile.arch)
            });
        family
            && wildcard_matches(&self.manufacturer, &profile.manufacturer)
            && wildcard_matches(&self.gpu_brand, &profile.gpu_brand)
            && wildcard_matches(&self.os, &profile.os)
    }
}

impl VersionRange {
    fn matches(&self, version: &str) -> bool {
        let Some(version) = numeric_version(version) else {
            return false;
        };
        if self.min_inclusive.as_deref().is_some_and(|min| {
            numeric_version(min).is_none_or(|min| compare_versions(&version, &min).is_lt())
        }) {
            return false;
        }
        if self.max_exclusive.as_deref().is_some_and(|max| {
            numeric_version(max).is_none_or(|max| !compare_versions(&version, &max).is_lt())
        }) {
            return false;
        }
        true
    }
}

fn numeric_version(version: &str) -> Option<Vec<u64>> {
    let core = version
        .trim()
        .trim_start_matches('v')
        .split(['-', '+'])
        .next()?;
    let mut parts = core.split('.').map(str::parse::<u64>);
    let mut numbers = Vec::new();
    for part in &mut parts {
        numbers.push(part.ok()?);
    }
    if numbers.is_empty() {
        None
    } else {
        Some(numbers)
    }
}

fn compare_versions(a: &[u64], b: &[u64]) -> std::cmp::Ordering {
    let len = a.len().max(b.len());
    (0..len)
        .map(|index| {
            a.get(index)
                .copied()
                .unwrap_or(0)
                .cmp(&b.get(index).copied().unwrap_or(0))
        })
        .find(|ordering| !ordering.is_eq())
        .unwrap_or(std::cmp::Ordering::Equal)
}

fn wildcard_matches(pattern: &str, value: &str) -> bool {
    let pattern = pattern.trim();
    if pattern.is_empty() || pattern == "*" {
        return true;
    }
    let pattern = pattern.to_ascii_lowercase();
    let value = value.to_ascii_lowercase();
    let parts: Vec<_> = pattern.split('*').collect();
    let mut rest = value.as_str();
    let anchored_start = !pattern.starts_with('*');
    let anchored_end = !pattern.ends_with('*');

    for (index, part) in parts
        .iter()
        .enumerate()
        .filter(|(_, part)| !part.is_empty())
    {
        let Some(position) = rest.find(part) else {
            return false;
        };
        if index == 0 && anchored_start && position != 0 {
            return false;
        }
        rest = &rest[position + part.len()..];
    }

    if anchored_end {
        parts.last().is_some_and(|last| value.ends_with(last))
    } else {
        true
    }
}

fn database() -> &'static [KnownIssue] {
    static ISSUES: LazyLock<Vec<KnownIssue>> =
        LazyLock::new(|| match serde_json::from_str(ISSUE_DATABASE) {
            Ok(IssueDatabase { issues }) => issues,
            Err(error) => {
                tracing::error!("Failed to parse compiled hardware issue database: {error}");
                Vec::new()
            }
        });
    &ISSUES
}

/// The entries that fit `profile` and `engine_version`.
pub fn matching_issues(profile: &HardwareProfile, engine_version: &str) -> Vec<KnownIssue> {
    (database().iter())
        .filter(|issue| issue.matches(profile, engine_version))
        .cloned()
        .collect()
}

/// A graphics API that must not be started unasked on this computer.
#[derive(Clone, Copy, Debug)]
pub struct Advice {
    pub avoid: BackendPreference,
    pub instead: BackendPreference,
    /// Why, for a person to read.
    pub issue: &'static KnownIssue,
}

impl PartialEq for Advice {
    fn eq(&self, other: &Self) -> bool {
        (self.avoid, self.instead, &self.issue.id) == (other.avoid, other.instead, &other.issue.id)
    }
}

impl Eq for Advice {}

/// What the database advises on this computer, if anything. It is asked before
/// any graphics API is started, so the cards are read from DXGI, which starts
/// none, and only once: they don't change while the program runs.
pub fn advice() -> Option<Advice> {
    static ADVICE: LazyLock<Option<Advice>> = LazyLock::new(|| {
        let advice = advice_for(&graphics_cards(), std::env::consts::ARCH);
        if let Some(advice) = advice {
            tracing::info!(
                "{} is advised here instead of {}: {} ({})",
                advice.instead.label(),
                advice.avoid.label(),
                advice.issue.title,
                advice.issue.id
            );
        }
        advice
    });
    *ADVICE
}

/// A graphics card, by its maker's name and its own.
type Card = (&'static str, String);

/// Every version of the driver and the engine counts: `advice` is asked before
/// either is known, and an entry with `use_backend` has to name neither.
fn advice_for(cards: &[Card], arch: &str) -> Option<Advice> {
    cards.iter().find_map(|(manufacturer, gpu_brand)| {
        let profile = HardwareProfile {
            backend: String::new(),
            backend_alternatives: Vec::new(),
            manufacturer: (*manufacturer).to_owned(),
            gpu_brand: gpu_brand.clone(),
            driver: String::new(),
            // Only Windows lists its cards here.
            os: "Windows".to_owned(),
            arch: arch.to_owned(),
        };
        database().iter().find_map(|issue| {
            let instead = BackendPreference::parse(issue.use_backend.as_deref()?);
            issue.matches_device(&profile).then(|| Advice {
                avoid: BackendPreference::parse(&issue.backend.to_ascii_lowercase()),
                instead,
                issue,
            })
        })
    })
}

#[cfg(windows)]
fn graphics_cards() -> Vec<Card> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};

    // SAFETY: a plain COM call; the factory is owned by this function.
    let factory: IDXGIFactory1 = match unsafe { CreateDXGIFactory1() } {
        Ok(factory) => factory,
        Err(error) => {
            tracing::warn!("The graphics cards could not be listed: {error}");
            return Vec::new();
        }
    };
    (0..)
        // SAFETY: the factory is alive; past the last card this is an error.
        .map_while(|index| unsafe { factory.EnumAdapters1(index) }.ok())
        // SAFETY: the adapter is alive and the description is returned by value.
        .filter_map(|adapter| unsafe { adapter.GetDesc1() }.ok())
        .map(|card| {
            let name = String::from_utf16_lossy(&card.Description);
            let manufacturer = if card.VendorId == 0x10DE {
                "NVIDIA"
            } else {
                "Other"
            };
            (manufacturer, name.trim_end_matches('\0').to_owned())
        })
        .collect()
}

/// Entries with a `use_backend` are about Windows, the one system where a
/// second API can stand in for Vulkan.
#[cfg(not(windows))]
fn graphics_cards() -> Vec<Card> {
    Vec::new()
}

#[cfg(test)]
#[path = "known_issues_tests.rs"]
mod tests;
