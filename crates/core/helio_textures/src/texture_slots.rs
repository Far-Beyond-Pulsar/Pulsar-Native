//! How much of a scene's texture table is taken, and what happened to the
//! images that got no slot.
//!
//! A scene's bound textures live in one table of physical slots (4096 on a bindless
//! device, far fewer elsewhere); what a material row holds is a virtual id, which
//! is not scarce (16 million). A texture that finds the table full is drawn without
//! its image, which is a quiet failure: the material shows its fallback and
//! nothing says why. This module counts it:
//!
//! - **slot use**: physical slots taken and the table's capacity, and beside them
//!   the ids held, per scene, read from the store itself (a texture that gave its
//!   memory back holds its id but no physical slot);
//! - **exhaustion**: which images went without a slot (the last [`RECENT`], each
//!   with its attempts; the rest only counted). An image stops being one when it
//!   binds, or when nothing holds it any more (its object or asset was
//!   unloaded).
//!
//! Counting costs nothing on the bind path: a successful bind reads one atomic
//! (no image has failed) and a failure takes one lock. Nothing logs per
//! attempt: the log gets a line when a scene's table crosses into "nearly
//! full" or "full" and one when it leaves it.
//!
//! The Problems panel reads it through the [`FindingSource`] registered at the
//! bottom of this file, which the editor runs on a worker about once a second.
//! Warning at [`WARN_PERCENT`] of the table, error on any image without a
//! slot. The source is the engine's (`engine_origin!`): this crate is a kernel
//! crate and may depend on `pulsar_findings` (`architecture/layers.toml`), so no
//! plugin has to carry it.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock, Weak};
use std::time::Duration;

use pulsar_findings::{Action, Category, Finding, FindingSource, Location, Severity};
use pulsar_scenedb::gpu::TextureStore;

/// Images that got no slot, remembered by name for the finding, when the project
/// sets no other number (`streaming.texture_slots_listed`). More are only
/// counted.
pub const RECENT: usize = pulsar_settings::project::streaming::defaults::SLOTS_LISTED;

/// A table this full (percent) is a warning, when the project says nothing else
/// (`streaming.texture_slots_warn_percent`).
pub const WARN_PERCENT: u32 = pulsar_settings::project::streaming::defaults::SLOTS_WARN_PERCENT;

/// Where a table is, for logging once per change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Level {
    Fine,
    NearlyFull,
    Full,
}

/// An image that found the table full.
struct Unbound {
    attempts: u64,
    /// Whether anything still holds the image: false once its object or asset
    /// is gone, and then there is nothing to tell anyone about.
    alive: Box<dyn Fn() -> bool + Send + Sync>,
}

struct Ledger {
    store: Weak<RwLock<TextureStore>>,
    /// Images that have no slot now.
    unbound: HashMap<String, Unbound>,
    /// The last [`RECENT`] of `unbound`, oldest first.
    recent: VecDeque<String>,
    level: Level,
}

/// What one scene's table looks like.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SlotUse {
    /// The scene's texture store (its address): what tells two scenes apart.
    pub store: usize,
    /// Physical slots held (a texture whose memory was given back holds none, an
    /// upload in flight holds its).
    pub in_use: u32,
    /// Physical slots a texture can hold.
    pub capacity: u32,
    /// Virtual ids held, evicted textures included. Ids do not run out in practice;
    /// this is what the report shows beside the slots.
    pub ids: u32,
    /// Images with no slot right now.
    pub unbound: usize,
    /// Up to [`RECENT`] of them, with the attempts each made: `(path, attempts)`.
    pub recent: Vec<(String, u64)>,
}

fn ledgers() -> &'static Mutex<HashMap<usize, Ledger>> {
    // Static: written from component derives, which have no engine context,
    // and read by the findings worker.
    static LEDGERS: std::sync::OnceLock<Mutex<HashMap<usize, Ledger>>> = std::sync::OnceLock::new();
    LEDGERS.get_or_init(Default::default)
}

/// Images without a slot, over every scene: zero lets a successful bind skip
/// the ledger altogether.
static UNBOUND_ANY: AtomicUsize = AtomicUsize::new(0);

/// Announced when a table's use or its refused images may have changed.
static CHANGED: pulsar_plugins::Listeners = pulsar_plugins::Listeners::new();

/// Whether the last [`slot_use`] saw a table it could not read, or one with a
/// problem. What ends a problem (textures released) and the frame thread's
/// hold on a table tell nobody, so the check is then run again later.
static RECHECK: AtomicBool = AtomicBool::new(false);
const RECHECK_EVERY: Duration = Duration::from_secs(5);

fn recount(ledgers: &HashMap<usize, Ledger>) {
    UNBOUND_ANY.store(
        ledgers.values().map(|ledger| ledger.unbound.len()).sum(),
        Ordering::Release,
    );
}

fn address(store: &Arc<RwLock<TextureStore>>) -> usize {
    Arc::as_ptr(store) as *const () as usize
}

fn fresh(store: &Arc<RwLock<TextureStore>>) -> Ledger {
    Ledger {
        store: Arc::downgrade(store),
        unbound: HashMap::new(),
        recent: VecDeque::new(),
        level: Level::Fine,
    }
}

/// A scene's store has bound a texture: it is known from now on.
pub(crate) fn note_store(store: &Arc<RwLock<TextureStore>>) {
    let Ok(mut ledgers) = ledgers().lock() else {
        return;
    };
    let key = address(store);
    // An address a dropped store had can be handed to a new one.
    if ledgers
        .get(&key)
        .is_some_and(|ledger| ledger.store.strong_count() == 0)
    {
        ledgers.remove(&key);
        recount(&ledgers);
    }
    ledgers.entry(key).or_insert_with(|| fresh(store));
    drop(ledgers);
    CHANGED.announce();
}

/// An attempt to give the image at `source` a slot found `store`'s table full.
/// `alive` says whether anything still holds the image. Logs once when the
/// table becomes full, not per attempt.
pub(crate) fn note_exhausted(
    store: &Arc<RwLock<TextureStore>>,
    source: &str,
    alive: Box<dyn Fn() -> bool + Send + Sync>,
) {
    // The settings are read before the ledger is locked; a refused image is the
    // rare path, so this costs the bind path nothing.
    let listed = crate::texture_policy::current().slots_listed;
    let Ok(mut ledgers) = ledgers().lock() else {
        return;
    };
    let key = address(store);
    let ledger = ledgers.entry(key).or_insert_with(|| fresh(store));
    match ledger.unbound.get_mut(source) {
        Some(known) => {
            known.attempts += 1;
            known.alive = alive;
        }
        None => {
            ledger
                .unbound
                .insert(source.to_string(), Unbound { attempts: 1, alive });
        }
    }
    ledger.recent.retain(|path| path != source);
    ledger.recent.push_back(source.to_string());
    while ledger.recent.len() > listed {
        ledger.recent.pop_front();
    }
    if ledger.level != Level::Full {
        ledger.level = Level::Full;
        tracing::warn!(
            "a scene's texture table is full: '{source}' and any image after it is drawn without \
             its texture until slots free up (Problems panel, Performance)"
        );
    }
    recount(&ledgers);
    drop(ledgers);
    CHANGED.announce();
}

/// The image at `source` got a slot (or has one): it is no longer one that
/// went without. One atomic read when nothing has.
pub(crate) fn note_bound(store_address: usize, source: &str) {
    if UNBOUND_ANY.load(Ordering::Acquire) == 0 {
        return;
    }
    let Ok(mut ledgers) = ledgers().lock() else {
        return;
    };
    if let Some(ledger) = ledgers.get_mut(&store_address)
        && ledger.unbound.remove(source).is_some()
    {
        ledger.recent.retain(|path| path != source);
        recount(&ledgers);
        drop(ledgers);
        CHANGED.announce();
    }
}

/// `(physical slots held, physical slots the table has, ids held)` of a store, as the
/// store itself counts them (reserved slots excluded; a texture that gave its memory
/// back holds an id and no slot). `None` while the frame thread is writing the store.
fn table_use(store: &Arc<RwLock<TextureStore>>) -> Option<(u32, u32, u32)> {
    let guard = store.try_read().ok()?;
    Some((
        guard.slots_in_use(),
        guard.slot_capacity(),
        guard.ids_in_use(),
    ))
}

fn percent(in_use: u32, capacity: u32) -> u32 {
    if capacity == 0 {
        return 0;
    }
    (u64::from(in_use) * 100 / u64::from(capacity)) as u32
}

fn level_of(use_: &SlotUse, warn_percent: u32) -> Level {
    if use_.unbound > 0 {
        Level::Full
    } else if use_.capacity > 0 && percent(use_.in_use, use_.capacity) >= warn_percent {
        Level::NearlyFull
    } else {
        Level::Fine
    }
}

/// Slot use of every scene that has bound a texture or been refused one. A
/// scene that is gone takes its record with it, and an image nothing holds any
/// more (its object or asset was unloaded) is no longer owed a slot.
pub fn slot_use() -> Vec<SlotUse> {
    let warn_percent = crate::texture_policy::current().slots_warn_percent;
    let Ok(mut ledgers) = ledgers().lock() else {
        return Vec::new();
    };
    ledgers.retain(|_, ledger| ledger.store.strong_count() > 0);
    for ledger in ledgers.values_mut() {
        ledger.unbound.retain(|_, image| (image.alive)());
        let unbound = &ledger.unbound;
        ledger.recent.retain(|path| unbound.contains_key(path));
    }
    recount(&ledgers);
    let mut recheck = false;
    let mut out = Vec::new();
    for (key, ledger) in ledgers.iter_mut() {
        let Some(store) = ledger.store.upgrade() else {
            continue;
        };
        let Some((in_use, capacity, ids)) = table_use(&store) else {
            recheck = true;
            continue;
        };
        let use_ = SlotUse {
            store: *key,
            in_use,
            capacity,
            ids,
            unbound: ledger.unbound.len(),
            recent: ledger
                .recent
                .iter()
                .map(|path| {
                    (
                        path.clone(),
                        ledger.unbound.get(path).map_or(0, |image| image.attempts),
                    )
                })
                .collect(),
        };
        let level = level_of(&use_, warn_percent);
        if level != ledger.level {
            match level {
                Level::NearlyFull => tracing::warn!(
                    "a scene's texture table is {} percent full ({} of {} physical slots)",
                    percent(use_.in_use, use_.capacity),
                    use_.in_use,
                    use_.capacity
                ),
                Level::Fine => tracing::info!(
                    "a scene's texture table has room again ({} of {} physical slots)",
                    use_.in_use,
                    use_.capacity
                ),
                Level::Full => {}
            }
            ledger.level = level;
        }
        recheck |= level != Level::Fine;
        out.push(use_);
    }
    RECHECK.store(recheck, Ordering::Release);
    out.sort_by_key(|use_| std::cmp::Reverse(use_.in_use));
    out
}

fn file_name(path: &str) -> String {
    std::path::Path::new(path).file_name().map_or_else(
        || path.to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

/// The findings for `uses`: an error for each image that has no slot (up to
/// the listed limit, then one line for the rest), a warning for a table at
/// `warn_percent` with no image refused. Keys come from what the finding is
/// about, never from a count. Two scenes with the same problem list it once.
pub fn findings_for(uses: &[SlotUse], warn_percent: u32) -> Vec<Finding> {
    let mut findings: Vec<Finding> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut push = |finding: Finding| {
        if seen.insert(finding.key.clone()) {
            findings.push(finding);
        }
    };
    for use_ in uses {
        let table = format!("{} / {} slots", use_.in_use, use_.capacity);
        let ids = use_.ids;
        if use_.unbound > 0 {
            for (path, attempts) in use_.recent.iter().rev() {
                let name = file_name(path);
                push(
                    Finding::new(
                        format!("texture-no-slot:{path}"),
                        Category::Performance,
                        Severity::Error,
                        format!("No texture slot for {name}: it is drawn without its image"),
                    )
                    .detail(format!(
                        "The scene's texture table is full ({} of {} physical slots; {ids} texture \
                         ids are held, and ids are not what runs out), so this image got no slot \
                         ({attempts} attempts) and every material that uses it shows its \
                         fallback surface. Show fewer different images at once: share one image \
                         between materials, pack small ones into an atlas, or stream the level's \
                         parts in and out. A texture nobody has looked at for a long time gives \
                         its video memory and its slot back, and comes back, keeping its id, \
                         when a view names it again.",
                        use_.in_use, use_.capacity
                    ))
                    .subject(name)
                    .location(Location::Asset(PathBuf::from(path)))
                    .metric(table.clone())
                    .action(
                        "Open image",
                        Action::OpenFile {
                            path: PathBuf::from(path),
                            line: 0,
                            column: 0,
                        },
                    ),
                );
            }
            let more = use_.unbound.saturating_sub(use_.recent.len());
            if more > 0 {
                push(
                    Finding::new(
                        format!("texture-no-slot-more:{:x}", use_.store),
                        Category::Performance,
                        Severity::Error,
                        format!("{more} more images have no texture slot"),
                    )
                    .detail(
                        "Only the latest images are named here. See the entries above, and show \
                         fewer different images at once.",
                    )
                    .subject("Texture table")
                    .metric(table),
                );
            }
        } else if use_.capacity > 0 && percent(use_.in_use, use_.capacity) >= warn_percent {
            push(
                Finding::new(
                    "texture-table-nearly-full",
                    Category::Performance,
                    Severity::Warning,
                    "The texture table is nearly full",
                )
                .detail(format!(
                    "{} of {} physical slots are taken ({ids} texture ids are held). When the \
                     table is full, the next images are drawn without their texture. Show fewer different images at once: share one \
                     image between materials, pack small ones into an atlas, or stream the \
                     level's parts in and out.",
                    use_.in_use, use_.capacity
                ))
                .subject("Texture table")
                .metric(table),
            );
        }
    }
    findings
}

/// What the findings worker collects.
fn collect() -> Vec<Finding> {
    let warn_percent = crate::texture_policy::current().slots_warn_percent;
    findings_for(&slot_use(), warn_percent)
}

inventory::submit! {
    FindingSource {
        origin: pulsar_plugins::engine_origin!(),
        id: "texture_slots",
        label: "Texture slots",
        collect,
        changes: &CHANGED,
        recheck: || RECHECK.load(Ordering::Acquire).then_some(RECHECK_EVERY),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    fn table(in_use: u32, capacity: u32) -> SlotUse {
        SlotUse {
            store: 1,
            in_use,
            capacity,
            ids: in_use,
            unbound: 0,
            recent: Vec::new(),
        }
    }

    #[test]
    fn a_table_with_room_says_nothing_and_90_percent_warns_once() {
        assert!(findings_for(&[table(3000, 4096)], WARN_PERCENT).is_empty());
        assert!(
            findings_for(&[table(3686, 4096)], WARN_PERCENT).is_empty(),
            "89.99 percent"
        );
        let findings = findings_for(&[table(3687, 4096), table(3687, 4096)], WARN_PERCENT);
        assert_eq!(findings.len(), 1, "two scenes, one entry");
        assert_eq!(findings[0].severity, Severity::Warning);
        assert_eq!(findings[0].key, "texture-table-nearly-full");
        assert_eq!(findings[0].metric.as_deref(), Some("3687 / 4096 slots"));
    }

    #[test]
    fn a_refused_image_is_an_error_naming_it_with_the_counts() {
        let mut use_ = table(16, 16);
        use_.unbound = 2;
        use_.recent = vec![("C:/p/a.png".into(), 3), ("C:/p/b.png".into(), 2)];
        let findings = findings_for(&[use_], WARN_PERCENT);
        assert_eq!(findings.len(), 2, "one per image, no warning beside them");
        assert!(findings.iter().all(|f| f.severity == Severity::Error));
        let b = &findings[0];
        assert_eq!(b.key, "texture-no-slot:C:/p/b.png");
        assert_eq!(b.subject.as_deref(), Some("b.png"));
        assert!(b.detail.contains("16 of 16 physical slots") && b.detail.contains("2 attempts"));
        assert_eq!(b.metric.as_deref(), Some("16 / 16 slots"));
        assert!(!b.actions.is_empty(), "it says what to do");
    }

    #[test]
    fn a_table_and_a_refused_image_are_announced() {
        static TOLD: AtomicUsize = AtomicUsize::new(0);
        let _subscription = CHANGED.subscribe(|| {
            TOLD.fetch_add(1, Ordering::Relaxed);
        });
        // Other tests announce too, so at least one more each time.
        let mut last = 0;
        let mut expect_more = |what: &str| {
            let now = TOLD.load(Ordering::Relaxed);
            assert!(now > last, "{what}");
            last = now;
        };
        let store = Arc::new(RwLock::new(TextureStore::with_reserved_slots(6, 1)));
        note_store(&store);
        expect_more("a table");
        note_exhausted(&store, "announced", Box::new(|| true));
        expect_more("a refused image");
        note_bound(address(&store), "announced");
        expect_more("it got a slot");
    }

    #[test]
    fn images_past_the_list_are_counted_in_one_line_per_scene() {
        let overflow = |store: usize| {
            let mut use_ = table(16, 16);
            use_.store = store;
            use_.unbound = RECENT + 5;
            use_.recent = (0..RECENT).map(|i| (format!("C:/p/{i}.png"), 1)).collect();
            use_
        };
        let findings = findings_for(&[overflow(1)], WARN_PERCENT);
        assert_eq!(findings.len(), RECENT + 1);
        let more = findings.last().unwrap();
        assert!(more.title.starts_with("5 more"));
        // A second scene with its own overflow is not hidden by the first.
        let mut second = overflow(2);
        second.unbound = RECENT + 9;
        let findings = findings_for(&[overflow(1), second], WARN_PERCENT);
        let titles: Vec<&str> = findings
            .iter()
            .filter(|f| f.key.starts_with("texture-no-slot-more"))
            .map(|f| f.title.as_str())
            .collect();
        assert_eq!(titles.len(), 2, "{titles:?}");
    }

    #[test]
    fn the_ledger_reads_the_stores_own_slots_forgets_what_binds_and_what_nothing_holds() {
        let store = Arc::new(RwLock::new(TextureStore::with_reserved_slots(6, 1)));
        let key = address(&store);
        note_store(&store);
        let alive = Arc::new(AtomicBool::new(true));
        for round in 0..3 {
            for name in 0..(RECENT + 3) {
                let _ = round;
                let flag = Arc::clone(&alive);
                note_exhausted(
                    &store,
                    &format!("img-{name}"),
                    Box::new(move || flag.load(Ordering::Relaxed)),
                );
            }
        }
        let mine = |uses: Vec<SlotUse>| uses.into_iter().find(|use_| use_.store == key).unwrap();
        let use_ = mine(slot_use());
        assert_eq!(
            (use_.in_use, use_.capacity),
            (0, 5),
            "the store's own count, reserved slot excluded"
        );
        assert_eq!(use_.unbound, RECENT + 3);
        assert_eq!(use_.recent.len(), RECENT);
        assert_eq!(use_.recent.last().unwrap().0, format!("img-{}", RECENT + 2));
        assert!(use_.recent.iter().all(|(_, attempts)| *attempts == 3));

        note_bound(key, "img-0");
        assert_eq!(mine(slot_use()).unbound, RECENT + 2);

        // Nothing holds them any more (the object was deleted, the asset unloaded).
        alive.store(false, Ordering::Relaxed);
        let use_ = mine(slot_use());
        assert_eq!((use_.unbound, use_.recent.len()), (0, 0));
        assert!(
            findings_for(&[use_], WARN_PERCENT).is_empty(),
            "nothing is left to tell"
        );
        drop(store);
        assert!(
            slot_use().iter().all(|use_| use_.store != key),
            "a dropped scene is forgotten"
        );
    }
}
