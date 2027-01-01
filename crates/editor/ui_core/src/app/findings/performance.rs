//! Performance the editor can see without a renderer: textures drawn below
//! full detail to fit the texture VRAM budget, and an asset cache too small
//! for what the scene keeps using (it evicts values it then rebuilds).
//!
//! The detail bias announces its changes. SceneDB's load budget and cache
//! counters (a submodule) announce nothing, and thrashing is a rate, so these
//! are sampled: every [`IDLE`], and every [`BUSY`] (plus the burst wait, about
//! a second) while the cache is full or judged to be thrashing.

use std::time::{Duration, Instant};

use pulsar_findings::{Action, Category, Finding, SettingsWindow, Severity};

pub(super) const SOURCE: &str = "Streaming";

/// The cache counts as full above this share of its budget.
const FULL: f64 = 0.95;
/// Rebuilds of evicted values in one tick (a second) that make it thrash.
const THRASH_REBUILDS: u64 = 4;
/// Ticks of thrashing in a row before it is reported, and calm ticks in a
/// row before it clears.
const SUSTAINED: u32 = 5;
/// The least time between two samples of the cache: a wake for a setting in
/// between two must not count as a tick.
const TICK: Duration = Duration::from_millis(900);
/// When to sample again with the cache not near thrashing.
const IDLE: Duration = Duration::from_secs(5);
const BUSY: Duration = Duration::from_millis(750);

fn streaming_settings() -> Action {
    Action::OpenSettings {
        window: SettingsWindow::Project,
        page: Some("Streaming".to_string()),
    }
}

/// What the collector remembers between ticks.
#[derive(Default)]
pub(super) struct Performance {
    last_rebuilds: Option<u64>,
    thrash_ticks: u32,
    calm_ticks: u32,
    thrashing: bool,
    sampled: Option<Instant>,
}

impl Performance {
    /// The findings, and when to sample the counters again.
    pub(super) fn collect(&mut self) -> (Vec<Finding>, Duration) {
        let mut out = Vec::new();
        let bias = helio_textures::texture_detail::detail_bias();
        if bias > 0 {
            out.push(texture_detail(
                bias,
                helio_textures::texture_detail::balanced_native_bytes(),
                helio_textures::texture_detail::vram_budget_bytes(),
            ));
        }
        out.extend(load_budget(&pulsar_scenedb::load_budget_use()));
        let stats = pulsar_scenedb::residency_stats();
        let (resident, budget) = (stats.resident_bytes as u64, stats.budget as u64);
        if self.sampled.is_none_or(|at| at.elapsed() >= TICK) {
            self.sampled = Some(Instant::now());
            self.judge_cache(resident, budget, stats.rebuilds);
        }
        if self.thrashing {
            out.push(
                Finding::new("cache-thrash", Category::Performance, Severity::Warning, "The asset cache keeps rebuilding what it evicted")
                    .detail("Decoded asset data does not fit the CPU asset cache, so values are dropped and rebuilt from their source again and again (each rebuild decodes the file). Raise CPU Asset Cache in Project Settings > Streaming.")
                    .subject("Asset cache")
                    .metric(format!("{} / {} MB", stats.resident_bytes / (1024 * 1024), stats.budget / (1024 * 1024)))
                    .action("Open Streaming settings", streaming_settings()),
            );
        }
        (out, self.next_sample(resident, budget))
    }

    fn next_sample(&self, resident: u64, budget: u64) -> Duration {
        if self.thrashing || self.thrash_ticks > 0 || is_full(resident, budget) {
            BUSY
        } else {
            IDLE
        }
    }

    /// Whether the cache is thrashing: full, and rebuilding evicted values
    /// tick after tick. Reported after [`SUSTAINED`] such ticks, cleared after
    /// as many calm ones.
    fn judge_cache(&mut self, resident: u64, budget: u64, rebuilds: u64) -> bool {
        let new_rebuilds = self
            .last_rebuilds
            .map_or(0, |last| rebuilds.saturating_sub(last));
        self.last_rebuilds = Some(rebuilds);
        let full = is_full(resident, budget);
        if full && new_rebuilds >= THRASH_REBUILDS {
            self.thrash_ticks += 1;
            self.calm_ticks = 0;
            if self.thrash_ticks >= SUSTAINED {
                self.thrashing = true;
            }
        } else {
            self.thrash_ticks = 0;
            self.calm_ticks += 1;
            if self.calm_ticks >= SUSTAINED {
                self.thrashing = false;
            }
        }
        self.thrashing
    }
}

fn is_full(resident: u64, budget: u64) -> bool {
    budget > 0 && resident as f64 >= budget as f64 * FULL
}

/// An asset that takes more than the whole load budget: it loads alone, while
/// every other large one waits.
fn load_budget(used: &pulsar_scenedb::LoadBudgetUse) -> Option<Finding> {
    const MB: u64 = 1024 * 1024;
    (used.largest > used.limit).then(|| {
        Finding::new("load-budget", Category::Performance, Severity::Warning, "An asset needs more memory to load than the Load Budget")
            .detail(format!(
                "The largest asset takes {} MB while it loads and the Load Budget is {} MB, so it loads alone and the others wait. Raise Load Budget in Project Settings > Streaming, or split the asset.",
                used.largest / MB,
                used.limit / MB
            ))
            .subject("Asset loading")
            .metric(format!("{} / {} MB", used.largest / MB, used.limit / MB))
            .action("Open Streaming settings", streaming_settings())
    })
}

fn texture_detail(bias: u32, full_bytes: u64, budget_bytes: u64) -> Finding {
    const MB: u64 = 1024 * 1024;
    let (full, budget) = (full_bytes.div_ceil(MB), budget_bytes / MB);
    let levels = if bias == 1 { "1 level" } else { "levels" };
    Finding::new("texture-detail", Category::Performance, Severity::Warning, "Textures are drawn below full detail")
        .detail(format!(
            "At full detail the scene's textures take {full} MB and the texture VRAM budget is {budget} MB, so every texture is drawn {bias} mip {levels} lower (each level a quarter of the texels). Raise Texture VRAM Budget (MB) in Project Settings > Streaming > Textures, lower Max Texture Size, or use fewer or smaller textures."
        ))
        .subject("Textures")
        .metric(format!("-{bias} mip, {full} / {budget} MB"))
        .action("Open Streaming settings", streaming_settings())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_texture_budget_finding_says_how_much_is_wanted_and_which_setting() {
        const MB: u64 = 1024 * 1024;
        let finding = texture_detail(1, 4000 * MB + 1, 3072 * MB);
        assert!(finding.detail.contains("4001 MB"), "{}", finding.detail);
        assert!(finding.detail.contains("3072 MB"));
        assert!(finding.detail.contains("Texture VRAM Budget (MB)"));
    }

    #[test]
    fn an_asset_past_the_load_budget_is_told_and_one_within_it_is_not() {
        let used = |largest| pulsar_scenedb::LoadBudgetUse {
            limit: 100,
            largest,
            ..Default::default()
        };
        assert!(load_budget(&used(101)).is_some());
        assert!(load_budget(&used(100)).is_none());
    }

    #[test]
    fn the_counters_are_sampled_often_only_near_thrashing() {
        let mut perf = Performance::default();
        assert_eq!(perf.next_sample(10, 100), IDLE);
        assert_eq!(perf.next_sample(99, 100), BUSY);
        perf.thrashing = true;
        assert_eq!(perf.next_sample(10, 100), BUSY, "until it calms");
    }

    #[test]
    fn a_full_cache_that_rebuilds_tick_after_tick_is_thrashing_until_it_calms() {
        let mut perf = Performance::default();
        let mut rebuilds = 0;
        let mut tick = |perf: &mut Performance, resident: u64, more: u64| {
            rebuilds += more;
            perf.judge_cache(resident, 100, rebuilds)
        };
        assert!(!tick(&mut perf, 99, 0));
        for _ in 0..(SUSTAINED - 1) {
            assert!(!tick(&mut perf, 99, 10), "not yet sustained");
        }
        assert!(tick(&mut perf, 99, 10));
        assert!(tick(&mut perf, 50, 0), "one calm tick does not clear it");
        for _ in 0..SUSTAINED {
            tick(&mut perf, 50, 0);
        }
        assert!(!tick(&mut perf, 50, 0));
        assert!(
            !tick(&mut perf, 50, 100),
            "rebuilding with room to spare is not thrashing"
        );
    }
}
