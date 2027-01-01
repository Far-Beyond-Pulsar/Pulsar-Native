//! How much of each texture's mip chain the GPU holds, decided by a VRAM
//! budget.
//!
//! Every cooked texture carries its whole mip chain. When the textures the
//! scenes show would take more video memory than the project allows, the top
//! levels (the largest, and about three quarters of a texture's bytes) are left
//! off at upload: all textures drop the same number of levels, the *detail
//! bias*. A bias of 1 holds each texture at half its width and height for a
//! quarter of the bytes; the sampler reads the levels that are there, so the
//! picture softens instead of memory running out.
//!
//! The bias follows the total *native* size of the resident textures (what
//! they would take in full) against `streaming.texture_vram_budget_mb`. It is
//! balanced when a texture is published, when a streaming setting changes, and,
//! while levels are being dropped, when the total moved because textures were
//! released or a scene closed (`rebalance_after_release`). A
//! texture is uploaded at the bias current when it is bound. A texture bound
//! before the bias changed does not wait for its next bind: the bias has a
//! *generation* that counts its changes, and the textures bound to a scene
//! are brought to the current bias a few per frame
//! ([`crate::texture_assets::reconcile_detail`]), through the same staged
//! upload a bind uses, so the frame's upload budgets hold and the frame thread
//! never waits for a cook.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use pulsar_scenedb::gpu::shared_textures;
use pulsar_settings::project::streaming::{StreamingPolicy, defaults, ranges};

/// The most levels the budget drops when the project sets no other limit
/// (`streaming.texture_budget_max_bias`), which divides every texture's bytes by
/// about 4096.
pub const MAX_BIAS: u32 = defaults::BUDGET_MAX_BIAS;

/// The most the setting may raise it to: a cooked chain of a 16K texture has 15
/// levels, so no texture can drop more.
pub const BIAS_CEILING: u32 = ranges::BUDGET_MAX_BIAS.1 as u32;

/// The budget when the project sets none: 3 GB of cooked textures.
pub const DEFAULT_BUDGET_MB: i64 = defaults::TEXTURE_VRAM_BUDGET_MB as i64;

static BIAS: AtomicU32 = AtomicU32::new(0);

/// The number of top mip levels left off new uploads right now.
pub fn detail_bias() -> u32 {
    BIAS.load(Ordering::Relaxed)
}

/// How many times the bias has changed. A holder of textures compares it with
/// the one it last reconciled at: equal means nothing to do.
static GENERATION: AtomicU64 = AtomicU64::new(0);

pub fn set_detail_bias(bias: u32) {
    let bias = bias.min(BIAS_CEILING);
    let previous = BIAS.swap(bias, Ordering::Relaxed);
    if previous != bias {
        GENERATION.fetch_add(1, Ordering::Release);
        CHANGED.announce();
    }
}

static CHANGED: pulsar_plugins::Listeners = pulsar_plugins::Listeners::new();

/// Call `listener` after every change of [`detail_bias`] or
/// [`balanced_native_bytes`], until the returned subscription drops. It runs
/// with this module's locks held: send into a channel and return.
#[must_use = "the listener is removed when the subscription drops"]
pub fn subscribe_changes(listener: impl Fn() + Send + 'static) -> pulsar_plugins::Subscription {
    CHANGED.subscribe(listener)
}

/// Make every holder of textures look at what it holds again, as if the bias
/// had changed: the texture groups' values (floor, bias) or the per-texture
/// overrides changed ([`crate::texture_groups`]).
pub(crate) fn bump_generation() {
    GENERATION.fetch_add(1, Ordering::Release);
}

/// The count of bias changes so far ([`set_detail_bias`]).
pub fn bias_generation() -> u64 {
    GENERATION.load(Ordering::Acquire)
}

/// What the budget may do to the detail: the project's `streaming.texture_budget_*`
/// settings. The default is what it always did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BudgetRule {
    /// Detail comes back only when the textures would fit this percentage of
    /// the budget. Dropping happens over 100%, so a total that moves around the
    /// budget (levels binding and releasing) changes the bias once, not at every
    /// crossing: each change uploads every bound texture again.
    pub restore_percent: u64,
    /// The most levels the budget drops from every texture.
    pub max_bias: u32,
}

impl Default for BudgetRule {
    fn default() -> Self {
        Self {
            restore_percent: u64::from(defaults::BUDGET_RESTORE_PERCENT),
            max_bias: MAX_BIAS,
        }
    }
}

impl BudgetRule {
    pub fn of(policy: &StreamingPolicy) -> Self {
        Self {
            restore_percent: u64::from(policy.budget_restore_percent),
            max_bias: policy.budget_max_bias.min(BIAS_CEILING),
        }
    }
}

/// The smallest number of levels to drop so `native_bytes` fits `budget_bytes`,
/// at most `rule.max_bias`. A budget of 0 means no limit.
pub fn bias_for_budget(native_bytes: u64, budget_bytes: u64, rule: BudgetRule) -> u32 {
    if budget_bytes == 0 {
        return 0;
    }
    let mut bias = 0;
    while bias < rule.max_bias && (native_bytes >> (2 * bias)) > budget_bytes {
        bias += 1;
    }
    bias
}

/// Project setting `streaming.texture_vram_budget_mb` in bytes; 0 is no limit.
/// From the cached policy ([`crate::texture_policy`]): no database read per call.
pub fn vram_budget_bytes() -> u64 {
    policy_budget_bytes(&crate::texture_policy::current())
}

fn policy_budget_bytes(policy: &StreamingPolicy) -> u64 {
    policy.texture_vram_budget_mb * 1024 * 1024
}

/// The bias to use next, given the `current` one, for `native_bytes` of
/// textures against `budget_bytes` (0 = no limit): more at once when over the
/// budget, fewer only down to what fits `rule.restore_percent` of it.
pub fn next_bias(current: u32, native_bytes: u64, budget_bytes: u64, rule: BudgetRule) -> u32 {
    let needed = bias_for_budget(native_bytes, budget_bytes, rule);
    if needed > current {
        return needed;
    }
    let room = match budget_bytes {
        0 => 0,
        bytes => (bytes / 100 * rule.restore_percent).max(1),
    };
    current
        .min(bias_for_budget(native_bytes, room, rule))
        .max(needed)
}

/// The total native size the bias was last balanced for. Held while the bias is
/// balanced, so a publish on another thread cannot leave the bias of one total
/// beside the record of another.
static BALANCED_FOR: Mutex<u64> = Mutex::new(0);

/// What the textures take at full detail, as the bias was last balanced for.
pub fn balanced_native_bytes() -> u64 {
    *BALANCED_FOR.lock().unwrap_or_else(|p| p.into_inner())
}

/// Set the detail bias for `native_bytes` of resident textures.
pub(crate) fn rebalance(native_bytes: u64) -> u32 {
    rebalance_with(&crate::texture_policy::current(), native_bytes)
}

fn rebalance_with(policy: &StreamingPolicy, native_bytes: u64) -> u32 {
    let mut balanced_for = BALANCED_FOR.lock().unwrap_or_else(|p| p.into_inner());
    let bias = next_bias(
        detail_bias(),
        native_bytes,
        policy_budget_bytes(policy),
        BudgetRule::of(policy),
    );
    set_detail_bias(bias);
    let moved = *balanced_for != native_bytes;
    *balanced_for = native_bytes;
    drop(balanced_for);
    // The totals are shown only while levels are dropped.
    if moved && bias > 0 {
        CHANGED.announce();
    }
    bias
}

/// The native size of the textures some living scene shows. SceneDB's totals
/// count what a dropped scene held until the next bind sweeps its table, so it
/// is swept here first.
pub(crate) fn live_native_bytes() -> u64 {
    if let Ok(mut table) = shared_textures::table() {
        table.prune();
    }
    shared_textures::totals().native_bytes
}

/// How often [`rebalance_after_release`] reads the totals, in ms: detail that
/// comes back a quarter of a second after a level closed is not late, and the
/// sum over every shared texture is not made each frame.
const RELEASE_CHECK_MS: u64 = 250;

/// Bring the detail back when textures were released (their assets went out of
/// use, or their scene closed): neither publishes a texture, so nothing else
/// balances the bias then. Called every frame with a monotonic `now_ms`.
///
/// Free (one atomic load) while no level is dropped, since a release can only
/// bring detail back. Otherwise the totals are read every [`RELEASE_CHECK_MS`],
/// and the bias is balanced only when they are not what it was balanced for.
pub(crate) fn rebalance_after_release(now_ms: u64) {
    static NEXT_CHECK_MS: AtomicU64 = AtomicU64::new(0);
    if detail_bias() == 0 || now_ms < NEXT_CHECK_MS.load(Ordering::Relaxed) {
        return;
    }
    NEXT_CHECK_MS.store(now_ms + RELEASE_CHECK_MS, Ordering::Relaxed);
    follow_total(&crate::texture_policy::current(), live_native_bytes);
}

/// Balance the bias for the total `native_bytes` reads, unless it is balanced
/// for it already. Read again after each change: a texture published in between
/// has a newer total, which must not be overwritten by the older one.
fn follow_total(policy: &StreamingPolicy, mut native_bytes: impl FnMut() -> u64) {
    loop {
        let native = native_bytes();
        if *BALANCED_FOR.lock().unwrap_or_else(|p| p.into_inner()) == native {
            return;
        }
        rebalance_with(policy, native);
    }
}

/// Take the textures there are now as what the bias is balanced for, so a bias a
/// test sets by hand stays until the total changes.
#[cfg(test)]
pub(crate) fn note_balanced() {
    let native = live_native_bytes();
    *BALANCED_FOR.lock().unwrap_or_else(|p| p.into_inner()) = native;
}

/// The bias is process-wide: a test that sets it or reads what it changes holds
/// this, so another test's bias does not change what it sees.
#[cfg(test)]
pub(crate) static TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1024 * 1024;
    const RULE: BudgetRule = BudgetRule {
        restore_percent: 85,
        max_bias: 6,
    };

    fn exclusive() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner())
    }

    #[test]
    fn nothing_is_dropped_while_the_textures_fit() {
        assert_eq!(bias_for_budget(100 * MB, 100 * MB, RULE), 0);
        assert_eq!(bias_for_budget(0, 100 * MB, RULE), 0);
    }

    #[test]
    fn each_dropped_level_divides_the_bytes_by_four() {
        assert_eq!(bias_for_budget(101 * MB, 100 * MB, RULE), 1);
        assert_eq!(bias_for_budget(400 * MB, 100 * MB, RULE), 1);
        assert_eq!(bias_for_budget(401 * MB, 100 * MB, RULE), 2);
        assert_eq!(bias_for_budget(1600 * MB, 100 * MB, RULE), 2);
        assert_eq!(bias_for_budget(1601 * MB, 100 * MB, RULE), 3);
    }

    #[test]
    fn a_zero_budget_is_unlimited_and_the_bias_is_capped() {
        assert_eq!(bias_for_budget(u64::MAX, 0, RULE), 0);
        assert_eq!(bias_for_budget(u64::MAX, 1, RULE), MAX_BIAS);
    }

    #[test]
    fn a_total_oscillating_around_the_budget_changes_the_bias_once() {
        let budget = 100 * MB;
        let mut bias = 0;
        let mut changes = 0;
        // Levels binding (over) and releasing (back under), many times.
        for round in 0..50 {
            let total = if round % 2 == 0 { 104 * MB } else { 97 * MB };
            let next = next_bias(bias, total, budget, RULE);
            changes += u32::from(next != bias);
            bias = next;
        }
        assert_eq!((bias, changes), (1, 1), "dropped once, and held");
        // Room (under 85%) brings the detail back, once.
        assert_eq!(next_bias(bias, 80 * MB, budget, RULE), 0);
        assert_eq!(next_bias(bias, 86 * MB, budget, RULE), 1);
        assert_eq!(
            next_bias(0, 100 * MB, budget, RULE),
            0,
            "at the budget is not over it"
        );
    }

    #[test]
    fn the_dead_band_never_hides_an_over_budget_total_or_a_zero_budget() {
        assert_eq!(next_bias(0, 401 * MB, 100 * MB, RULE), 2);
        assert_eq!(
            next_bias(3, 401 * MB, 100 * MB, RULE),
            2,
            "far under: back to what fits 85%"
        );
        assert_eq!(
            next_bias(5, u64::MAX, 0, RULE),
            0,
            "no limit: all the detail"
        );
        assert_eq!(next_bias(0, u64::MAX, 1, RULE), MAX_BIAS);
    }

    #[test]
    fn the_rule_moves_the_dead_band_and_the_ceiling() {
        let budget = 100 * MB;
        let default_rule = BudgetRule::default();
        assert_eq!(
            default_rule, RULE,
            "the default is what the code always did"
        );
        // 86 MB is inside the default 85 % dead band: the bias held stays.
        assert_eq!(next_bias(1, 86 * MB, budget, RULE), 1);
        let eager = BudgetRule {
            restore_percent: 100,
            ..RULE
        };
        assert_eq!(
            next_bias(1, 86 * MB, budget, eager),
            0,
            "no dead band: back as soon as it fits"
        );
        let wide = BudgetRule {
            restore_percent: 50,
            ..RULE
        };
        assert_eq!(
            next_bias(1, 80 * MB, budget, wide),
            1,
            "a wider band holds longer"
        );
        // The ceiling: 100000 MB over a 1 MB budget needs 9 levels.
        let native = 100_000 * MB;
        assert_eq!(bias_for_budget(native, MB, RULE), 6);
        let deep = BudgetRule {
            max_bias: 12,
            ..RULE
        };
        assert_eq!(bias_for_budget(native, MB, deep), 9);
        let none = BudgetRule {
            max_bias: 0,
            ..RULE
        };
        assert_eq!(
            bias_for_budget(native, MB, none),
            0,
            "no drop allowed: the budget is exceeded"
        );
        assert_eq!(
            next_bias(4, native, MB, none),
            0,
            "a lowered ceiling brings detail back"
        );
    }

    #[test]
    fn a_total_that_fell_brings_the_detail_back_and_one_that_did_not_changes_nothing() {
        let _exclusive = exclusive();
        let policy = StreamingPolicy {
            texture_vram_budget_mb: 100,
            ..StreamingPolicy::default()
        };
        set_detail_bias(0);
        assert_eq!(rebalance_with(&policy, 401 * MB), 2);

        // A bias set by hand stays while the total is what it was.
        set_detail_bias(3);
        follow_total(&policy, || 401 * MB);
        assert_eq!(detail_bias(), 3);

        // Released step by step: the dead band holds a level until there is room.
        follow_total(&policy, || 90 * MB);
        assert_eq!(detail_bias(), 1);
        follow_total(&policy, || 80 * MB);
        assert_eq!(detail_bias(), 0);
    }

    #[test]
    fn a_texture_published_while_the_total_is_followed_is_not_overwritten() {
        let _exclusive = exclusive();
        let policy = StreamingPolicy {
            texture_vram_budget_mb: 100,
            ..StreamingPolicy::default()
        };
        set_detail_bias(0);
        rebalance_with(&policy, 401 * MB);
        // The first read is from before the publish, the later ones after it.
        let mut reads = [80 * MB].into_iter();
        follow_total(&policy, || reads.next().unwrap_or(402 * MB));
        assert_eq!(detail_bias(), 2);
        set_detail_bias(0);
    }

    #[test]
    fn the_generation_counts_changes_of_the_bias_and_nothing_else() {
        let _exclusive = exclusive();
        // The bias is process-wide: other tests set it, so only differences count.
        set_detail_bias(2);
        let before = bias_generation();
        set_detail_bias(2);
        assert_eq!(bias_generation(), before, "the same bias is no change");
        set_detail_bias(3);
        assert!(bias_generation() > before);
        let after = bias_generation();
        set_detail_bias(99);
        assert_eq!(detail_bias(), BIAS_CEILING);
        set_detail_bias(BIAS_CEILING);
        assert!(
            bias_generation() >= after,
            "a clamped value is the same bias"
        );
        set_detail_bias(0);
    }

    #[test]
    fn the_bias_never_exceeds_the_cap_when_set() {
        let _exclusive = exclusive();
        set_detail_bias(99);
        assert_eq!(detail_bias(), BIAS_CEILING);
        set_detail_bias(0);
        assert_eq!(detail_bias(), 0);
    }
}
