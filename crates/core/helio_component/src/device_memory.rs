//! The asset budgets of a device whose CPU and GPU share one memory.
//!
//! `streaming.texture_vram_budget_mb` (3072) and `streaming.cpu_cache_mb`
//! (1024) are sized for a desktop with its own video memory. On a phone both
//! come out of the same RAM as everything else, and the system kills the game
//! when they fill. There, the two together are also held to
//! `streaming.shared_memory_budget_percent` of the device's memory: three
//! quarters for textures, one quarter for the asset cache, each never more than
//! its own setting. A low-memory report from the system halves both again
//! ([`report_low_memory`]), for the rest of the run.
//!
//! Only Android has such a device memory here; everywhere else the settings are
//! used as they are.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU32, Ordering};

use pulsar_settings::project::StreamingPolicy;

/// The smallest texture budget a share or a low-memory report leaves, in MB.
const MIN_TEXTURE_MB: u64 = 128;
/// The smallest asset cache, in MB (the setting's own minimum).
const MIN_CACHE_MB: u64 = 64;
/// What an unlimited texture budget (0) counts as when memory runs low, in MB.
const UNLIMITED_UNDER_PRESSURE_MB: u64 = 2048;
/// How many times the budgets are halved, at most.
const MAX_HALVINGS: u32 = 3;

static HALVINGS: AtomicU32 = AtomicU32::new(0);

/// The budgets a device holds textures and asset data in, in MB.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Budgets {
    /// 0 is no limit.
    pub texture_mb: u64,
    pub cpu_cache_mb: u64,
}

/// The budgets for `configured`, on a device with `total_bytes` of shared memory
/// (`None`: its memory is not shared, or unknown), `percent` of which assets may
/// take (0: no share), after `halvings` low-memory reports.
pub fn budgets(
    configured: Budgets,
    total_bytes: Option<u64>,
    percent: u32,
    halvings: u32,
) -> Budgets {
    let mut out = configured;
    if let Some(total) = total_bytes
        && percent > 0
    {
        let share_mb = total / (1024 * 1024) * u64::from(percent) / 100;
        let textures = (share_mb * 3 / 4).max(MIN_TEXTURE_MB);
        out.texture_mb = match configured.texture_mb {
            0 => textures,
            set => set.min(textures),
        };
        out.cpu_cache_mb = configured
            .cpu_cache_mb
            .min((share_mb / 4).max(MIN_CACHE_MB));
    }
    let halvings = halvings.min(MAX_HALVINGS);
    if halvings > 0 {
        let textures = match out.texture_mb {
            0 => UNLIMITED_UNDER_PRESSURE_MB,
            set => set,
        };
        // A budget set below the floor is not raised to it.
        out.texture_mb = (textures >> halvings).max(MIN_TEXTURE_MB.min(textures));
        out.cpu_cache_mb = (out.cpu_cache_mb >> halvings).max(MIN_CACHE_MB.min(out.cpu_cache_mb));
    }
    out
}

/// `MemTotal` of a Linux `/proc/meminfo`, in bytes.
pub fn parse_mem_total(meminfo: &str) -> Option<u64> {
    let line = meminfo
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))?;
    let kib: u64 = line.split_whitespace().next()?.parse().ok()?;
    kib.checked_mul(1024)
}

/// The memory the CPU and GPU share on this device, read once. `None` on a
/// device where the budgets do not follow it.
pub fn shared_memory_bytes() -> Option<u64> {
    static BYTES: OnceLock<Option<u64>> = OnceLock::new();
    *BYTES.get_or_init(|| {
        if !cfg!(target_os = "android") {
            return None;
        }
        let bytes = engine_fs::virtual_fs::read_file(std::path::Path::new("/proc/meminfo")).ok()?;
        parse_mem_total(&String::from_utf8_lossy(&bytes))
    })
}

/// `policy` with its texture budget held to what this device can carry.
pub(crate) fn apply(mut policy: StreamingPolicy) -> StreamingPolicy {
    policy.texture_vram_budget_mb = budgets(
        Budgets {
            texture_mb: policy.texture_vram_budget_mb,
            cpu_cache_mb: 0,
        },
        shared_memory_bytes(),
        policy.shared_memory_budget_percent,
        HALVINGS.load(Ordering::Relaxed),
    )
    .texture_mb;
    policy
}

/// The asset cache's budget in bytes, for a project that set `configured_mb`.
pub fn cpu_cache_bytes(configured_mb: u64) -> usize {
    let mb = budgets(
        Budgets {
            texture_mb: 0,
            cpu_cache_mb: configured_mb,
        },
        shared_memory_bytes(),
        crate::texture_policy::current().shared_memory_budget_percent,
        HALVINGS.load(Ordering::Relaxed),
    )
    .cpu_cache_mb;
    usize::try_from(mb.saturating_mul(1024 * 1024)).unwrap_or(usize::MAX)
}

/// The system is short of memory: halve the budgets (textures drop detail within
/// a few frames) for the rest of the run.
pub fn report_low_memory() {
    let _ = HALVINGS.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |halvings| {
        (halvings < MAX_HALVINGS).then_some(halvings + 1)
    });
    crate::texture_policy::reapply();
}

#[cfg(test)]
mod tests {
    use super::*;

    const DESKTOP: Budgets = Budgets {
        texture_mb: 3072,
        cpu_cache_mb: 1024,
    };
    const GB: u64 = 1024 * 1024 * 1024;

    #[test]
    fn a_device_without_shared_memory_keeps_the_settings() {
        assert_eq!(budgets(DESKTOP, None, 15, 0), DESKTOP);
    }

    #[test]
    fn a_phone_holds_both_budgets_to_its_share_of_memory() {
        let phone = budgets(DESKTOP, Some(12 * GB), 15, 0);
        let share = 12 * 1024 * 15 / 100;
        assert_eq!(phone.texture_mb, share * 3 / 4);
        assert_eq!(phone.cpu_cache_mb, share / 4);
        assert!(budgets(DESKTOP, Some(6 * GB), 15, 0).texture_mb < phone.texture_mb);
        // A smaller setting wins, an unlimited one takes the share, 0 % is off.
        let small = Budgets {
            texture_mb: 256,
            cpu_cache_mb: 64,
        };
        assert_eq!(budgets(small, Some(12 * GB), 15, 0), small);
        let unlimited = Budgets {
            texture_mb: 0,
            ..DESKTOP
        };
        assert_eq!(
            budgets(unlimited, Some(12 * GB), 15, 0).texture_mb,
            share * 3 / 4
        );
        assert_eq!(budgets(DESKTOP, Some(12 * GB), 0, 0), DESKTOP);
    }

    #[test]
    fn low_memory_reports_halve_down_to_a_floor() {
        assert_eq!(budgets(DESKTOP, None, 15, 1).texture_mb, 1536);
        assert_eq!(budgets(DESKTOP, None, 15, 9), budgets(DESKTOP, None, 15, 3));
        let low = budgets(DESKTOP, Some(2 * GB), 15, 3);
        assert_eq!(low.texture_mb, MIN_TEXTURE_MB);
        assert_eq!(low.cpu_cache_mb, MIN_CACHE_MB);
    }

    #[test]
    fn meminfo_total_is_read_in_bytes() {
        let text = "MemTotal:       11379964 kB\nMemFree:          600892 kB\n";
        assert_eq!(parse_mem_total(text), Some(11_379_964 * 1024));
        assert_eq!(parse_mem_total("MemFree: 1 kB\n"), None);
    }
}
