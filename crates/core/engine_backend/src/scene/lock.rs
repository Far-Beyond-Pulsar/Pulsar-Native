//! Taking the shared scene's lock where the profiler can see it.
//!
//! The lock stays a plain `parking_lot::RwLock<SceneDb>` ([`SharedScene`]);
//! [`SceneLockExt`] takes it and keeps who did. What is kept:
//!
//! - **Waits** (the lock was not free): counted and timed always, a
//!   `scene read wait at <file:line> (writer <file:line>)` scope on the waiting
//!   thread while a profiler records. Only the contended path reads the clock.
//! - **Exclusive holds**: counted and timed always.
//! - **Every hold** (shared too), while recording: a span on the thread's
//!   "Scene lock" lane.
//! - **Counters**, per frame while recording ([`publish_counters`]).
//!
//! [`totals`] and [`sites`] are what the MCP `show_performance` tool reports.
//!
//! # Turns
//!
//! A frame locks the scene a dozen times between its first look and its
//! upload, and a game's tick, on a thread of its own, holds it exclusively for
//! as long as a crowd takes to animate. Left to the lock alone, the tick gets
//! in between any two of the frame's reads and the frame waits for it more
//! than once. So whoever needs the scene for long takes a turn with it first
//! ([`SceneLockExt::turn`]): the frame for the whole of that stretch
//! (`PreparedFrame` holds it), the tick for each phase that runs over a whole
//! kind ([`SceneLockExt::write_in_turn`]). They wait for each other once a
//! frame, and what the frame does after its upload runs beside the next tick.
//!
//! The frame's stretch begins where it first looks at the scene, before it
//! steps it: a step writes, so a tick that got in ahead of the step made the
//! frame wait there, and again at the read after it.
//!
//! A turn that ends goes to whoever waits for one. The tick has its next phase
//! ready at once, and would otherwise be back before a waiting frame wakes.
//!
//! Whoever holds a turn for long and can stop in between asks now and then
//! whether somebody waits for one ([`SceneTurnWriteGuard::give_way`]): the tick
//! between the pieces of a phase. A frame then waits for a part of it and not
//! for the whole crowd. The holder keeps the scene for as long as it had to wait
//! for it, so frames that follow each other without a pause cannot keep a tick
//! from ending: they get half of the time at most.
//!
//! A turn is taken before the lock, never while holding it, and it excludes
//! nobody who takes only the lock: an editor's panels read and write as ever.
//!
//! A plain `read()`/`write()` still works and is not traced: its waits are not
//! reported, and a traced waiter blocked by it names the last traced holder or
//! none.
//!
//! [`SharedScene`]: super::SharedScene

use crate::clock::Instant;
use std::cell::Cell;
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::ops::{Deref, DerefMut};
use std::panic::Location;
use std::sync::atomic::{AtomicPtr, AtomicU32, AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use parking_lot::{ReentrantMutex, ReentrantMutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};
use pulsar_scenedb::{SceneDb, World};

type Site = &'static Location<'static>;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Access {
    Read,
    Write,
}

impl Access {
    fn word(self) -> &'static str {
        match self {
            Access::Read => "read",
            Access::Write => "write",
        }
    }
}

/// The traced ways to take a shared scene's lock. Each records the caller's
/// file and line.
pub trait SceneLockExt {
    /// [`RwLock::read`], traced.
    #[track_caller]
    fn read_traced(&self) -> SceneReadGuard<'_>;
    /// [`RwLock::read_recursive`], traced.
    #[track_caller]
    fn read_recursive_traced(&self) -> SceneReadGuard<'_>;
    /// [`RwLock::write`], traced.
    #[track_caller]
    fn write_traced(&self) -> SceneWriteGuard<'_>;
    /// [`RwLock::try_write_for`], traced.
    #[track_caller]
    fn try_write_for_traced(&self, timeout: Duration) -> Option<SceneWriteGuard<'_>>;
    /// [`Self::read_recursive_traced`] for a wrapper that is itself
    /// `#[track_caller]`: `site` is the wrapper's caller.
    fn read_recursive_at(&self, site: &'static Location<'static>) -> SceneReadGuard<'_>;
    /// [`Self::write_traced`] for such a wrapper.
    fn write_at(&self, site: &'static Location<'static>) -> SceneWriteGuard<'_>;
    /// [`Self::read_traced`] for such a wrapper.
    fn read_at(&self, site: &'static Location<'static>) -> SceneReadGuard<'_>;
    /// Take a turn with the scene, to read it many times over a stretch
    /// without a long write in between. Not while holding its lock.
    #[track_caller]
    fn turn(&self) -> SceneTurn;
    /// [`RwLock::write`], traced, in a turn: for a long hold.
    #[track_caller]
    fn write_in_turn(&self) -> SceneTurnWriteGuard<'_>;
}

impl SceneLockExt for RwLock<SceneDb> {
    #[track_caller]
    fn read_traced(&self) -> SceneReadGuard<'_> {
        self.read_at(Location::caller())
    }

    fn read_at(&self, site: Site) -> SceneReadGuard<'_> {
        let guard = match self.try_read() {
            Some(guard) => guard,
            None => wait(address(self), Access::Read, site, || self.read()),
        };
        SceneReadGuard::new(self, guard, site)
    }

    #[track_caller]
    fn read_recursive_traced(&self) -> SceneReadGuard<'_> {
        self.read_recursive_at(Location::caller())
    }

    fn read_recursive_at(&self, site: Site) -> SceneReadGuard<'_> {
        let guard = match self.try_read_recursive() {
            Some(guard) => guard,
            None => wait(address(self), Access::Read, site, || self.read_recursive()),
        };
        SceneReadGuard::new(self, guard, site)
    }

    #[track_caller]
    fn write_traced(&self) -> SceneWriteGuard<'_> {
        self.write_at(Location::caller())
    }

    fn write_at(&self, site: Site) -> SceneWriteGuard<'_> {
        let guard = match self.try_write() {
            Some(guard) => guard,
            None => wait(address(self), Access::Write, site, || self.write()),
        };
        SceneWriteGuard::new(self, guard, site)
    }

    #[track_caller]
    fn try_write_for_traced(&self, timeout: Duration) -> Option<SceneWriteGuard<'_>> {
        let site = Location::caller();
        let guard = match self.try_write() {
            Some(guard) => guard,
            None => wait(address(self), Access::Write, site, || {
                self.try_write_for(timeout)
            })?,
        };
        Some(SceneWriteGuard::new(self, guard, site))
    }

    #[track_caller]
    fn turn(&self) -> SceneTurn {
        take_turn(address(self), Access::Read, Location::caller())
    }

    #[track_caller]
    fn write_in_turn(&self) -> SceneTurnWriteGuard<'_> {
        SceneTurnWriteGuard::take(self, Location::caller())
    }
}

/// A turn with a scene ([`SceneLockExt::turn`]), over when dropped. A thread
/// that has one may take it again.
pub struct SceneTurn {
    /// `None` only while it is dropped.
    guard: Option<ReentrantMutexGuard<'static, ()>>,
}

impl Drop for SceneTurn {
    fn drop(&mut self) {
        if let Some(guard) = self.guard.take() {
            ReentrantMutexGuard::unlock_fair(guard);
        }
    }
}

/// By lock address: two scenes sharing a slot take turns with each other too.
static TURNS: [ReentrantMutex<()>; SLOTS] = [const { ReentrantMutex::new(()) }; SLOTS];

/// How many wait for a turn, by the same slot.
static WAITING: [AtomicU32; SLOTS] = [const { AtomicU32::new(0) }; SLOTS];

fn take_turn(address: usize, access: Access, site: Site) -> SceneTurn {
    let slot = slot(address);
    let turns = &TURNS[slot];
    let guard = match turns.try_lock() {
        Some(guard) => guard,
        None => {
            WAITING[slot].fetch_add(1, Ordering::Relaxed);
            let guard = wait(address, access, site, || turns.lock());
            WAITING[slot].fetch_sub(1, Ordering::Relaxed);
            guard
        }
    };
    SceneTurn { guard: Some(guard) }
}

/// An exclusive hold of a scene and the turn it was taken in.
pub struct SceneTurnWriteGuard<'a> {
    // Declaration order is drop order: unlock first, then end the turn.
    guard: SceneWriteGuard<'a>,
    _turn: SceneTurn,
    lock: &'a RwLock<SceneDb>,
    /// How long it took to get both.
    waited: Duration,
}

impl<'a> SceneTurnWriteGuard<'a> {
    fn take(lock: &'a RwLock<SceneDb>, site: Site) -> Self {
        let asked = Instant::now();
        let turn = take_turn(address(lock), Access::Write, site);
        Self {
            guard: lock.write_at(site),
            _turn: turn,
            lock,
            waited: asked.elapsed(),
        }
    }

    /// Let whoever waits for a turn have one, and take the next. The scene may
    /// be another afterwards. Nothing happens while nobody waits, or while this
    /// hold is shorter than the wait for it was.
    pub fn give_way(self) -> Self {
        let wanted = WAITING[slot(address(self.lock))].load(Ordering::Relaxed) > 0;
        let held = self.guard.hold.started.map(|started| started.elapsed());
        if !wanted || held.is_some_and(|held| held < self.waited) {
            return self;
        }
        let (lock, site) = (self.lock, self.guard.hold.site);
        drop(self);
        Self::take(lock, site)
    }
}

impl Deref for SceneTurnWriteGuard<'_> {
    type Target = SceneDb;
    #[inline]
    fn deref(&self) -> &SceneDb {
        &self.guard
    }
}

impl DerefMut for SceneTurnWriteGuard<'_> {
    #[inline]
    fn deref_mut(&mut self) -> &mut SceneDb {
        &mut self.guard
    }
}

/// A traced shared hold of a scene.
pub struct SceneReadGuard<'a> {
    // Declaration order is drop order: unlock first, then record.
    guard: RwLockReadGuard<'a, SceneDb>,
    _hold: Hold,
}

impl<'a> SceneReadGuard<'a> {
    fn new(lock: &RwLock<SceneDb>, guard: RwLockReadGuard<'a, SceneDb>, site: Site) -> Self {
        READS.fetch_add(1, Ordering::Relaxed);
        LAST_READER[slot(address(lock))].store(pointer(site), Ordering::Relaxed);
        Self {
            guard,
            _hold: Hold::new(Access::Read, site),
        }
    }
}

impl Deref for SceneReadGuard<'_> {
    type Target = SceneDb;
    #[inline]
    fn deref(&self) -> &SceneDb {
        &self.guard
    }
}

/// A traced exclusive hold of a scene.
pub struct SceneWriteGuard<'a> {
    // Declaration order is drop order: the holder mark goes before the unlock
    // (so it never clears the next writer's), the record after it.
    mark: WriterMark,
    guard: RwLockWriteGuard<'a, SceneDb>,
    hold: Hold,
}

impl<'a> SceneWriteGuard<'a> {
    fn new(lock: &RwLock<SceneDb>, guard: RwLockWriteGuard<'a, SceneDb>, site: Site) -> Self {
        WRITES.fetch_add(1, Ordering::Relaxed);
        let slot = slot(address(lock));
        WRITER[slot].store(pointer(site), Ordering::Relaxed);
        Self {
            mark: WriterMark(slot),
            guard,
            hold: Hold::new(Access::Write, site),
        }
    }

    /// [`RwLockWriteGuard::unlock_fair`]: hand the lock to a waiter.
    pub fn unlock_fair(this: Self) {
        let Self { mark, guard, hold } = this;
        drop(mark);
        RwLockWriteGuard::unlock_fair(guard);
        drop(hold);
    }
}

impl Deref for SceneWriteGuard<'_> {
    type Target = SceneDb;
    #[inline]
    fn deref(&self) -> &SceneDb {
        &self.guard
    }
}

impl DerefMut for SceneWriteGuard<'_> {
    #[inline]
    fn deref_mut(&mut self) -> &mut SceneDb {
        &mut self.guard
    }
}

/// A traced shared hold, seen as the scene's `World`.
pub struct WorldReadGuard<'a>(pub SceneReadGuard<'a>);

impl Deref for WorldReadGuard<'_> {
    type Target = World;
    #[inline]
    fn deref(&self) -> &World {
        &self.0.world
    }
}

/// A traced exclusive hold, seen as the scene's `World`.
pub struct WorldWriteGuard<'a>(pub SceneWriteGuard<'a>);

impl Deref for WorldWriteGuard<'_> {
    type Target = World;
    #[inline]
    fn deref(&self) -> &World {
        &self.0.world
    }
}

impl DerefMut for WorldWriteGuard<'_> {
    #[inline]
    fn deref_mut(&mut self) -> &mut World {
        &mut self.0.world
    }
}

// ── Who holds what ──────────────────────────────────────────────────────────

/// Holder marks are kept by lock address; two scenes sharing a slot only
/// mislabel a wait.
const SLOTS: usize = 16;

type Marks = [AtomicPtr<Location<'static>>; SLOTS];

static WRITER: Marks = [const { AtomicPtr::new(std::ptr::null_mut()) }; SLOTS];
/// A writer waiting for the lock: it keeps new readers out too.
static QUEUED_WRITER: Marks = [const { AtomicPtr::new(std::ptr::null_mut()) }; SLOTS];
static LAST_READER: Marks = [const { AtomicPtr::new(std::ptr::null_mut()) }; SLOTS];

fn address(lock: &RwLock<SceneDb>) -> usize {
    lock as *const RwLock<SceneDb> as usize
}

fn slot(address: usize) -> usize {
    (address >> 4).wrapping_mul(0x9E37_79B9) >> 8 & (SLOTS - 1)
}

fn pointer(site: Site) -> *mut Location<'static> {
    site as *const Location<'static> as *mut Location<'static>
}

fn marked(mark: &AtomicPtr<Location<'static>>) -> Option<Site> {
    // SAFETY: only `'static` locations (or null) are ever stored.
    unsafe { mark.load(Ordering::Relaxed).as_ref() }
}

struct WriterMark(usize);

impl Drop for WriterMark {
    fn drop(&mut self) {
        WRITER[self.0].store(std::ptr::null_mut(), Ordering::Relaxed);
    }
}

// ── Waits and holds ─────────────────────────────────────────────────────────

static READS: AtomicU64 = AtomicU64::new(0);
static WRITES: AtomicU64 = AtomicU64::new(0);
static READ_WAITS: AtomicU64 = AtomicU64::new(0);
static WRITE_WAITS: AtomicU64 = AtomicU64::new(0);
static READ_WAIT_NS: AtomicU64 = AtomicU64::new(0);
static WRITE_WAIT_NS: AtomicU64 = AtomicU64::new(0);
static WRITE_HOLD_NS: AtomicU64 = AtomicU64::new(0);

/// Waits and exclusive holds by call site. Touched only by a contended
/// acquisition and an exclusive release, never by an uncontended read.
static SITES: LazyLock<Mutex<HashMap<(&'static str, u32, Access), SceneLockSite>>> =
    LazyLock::new(Default::default);

/// Scope names, built once per distinct wait while a profiler records.
static NAMES: LazyLock<Mutex<HashMap<String, &'static str>>> = LazyLock::new(Default::default);

fn lock_table<T>(table: &Mutex<T>) -> MutexGuard<'_, T> {
    table.lock().unwrap_or_else(PoisonError::into_inner)
}

fn with_site(site: Site, access: Access, f: impl FnOnce(&mut SceneLockSite)) {
    let mut sites = lock_table(&SITES);
    f(sites
        .entry((site.file(), site.line(), access))
        .or_insert_with(|| SceneLockSite {
            file: short(site.file()),
            line: site.line(),
            write: access == Access::Write,
            ..Default::default()
        }));
}

/// The last two components of a source path.
fn short(file: &'static str) -> &'static str {
    match file.rmatch_indices(['/', '\\']).nth(1) {
        Some((at, _)) => &file[at + 1..],
        None => file,
    }
}

#[cold]
fn wait<G>(address: usize, access: Access, site: Site, block: impl FnOnce() -> G) -> G {
    let slot = slot(address);
    let blocker = match marked(&WRITER[slot]) {
        Some(writer) => Some(("writer", writer)),
        None if access == Access::Read => {
            marked(&QUEUED_WRITER[slot]).map(|writer| ("queued writer", writer))
        }
        None => marked(&LAST_READER[slot]).map(|reader| ("last reader", reader)),
    };
    if access == Access::Write {
        QUEUED_WRITER[slot].store(pointer(site), Ordering::Relaxed);
    }
    let scope = profiling::is_profiling_enabled()
        .then(|| profiling::ProfileScope::new_static(wait_name(access, site, blocker)));
    let started = Instant::now();
    let guard = block();
    let waited = started.elapsed();
    drop(scope);
    if access == Access::Write {
        let _ = QUEUED_WRITER[slot].compare_exchange(
            pointer(site),
            std::ptr::null_mut(),
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
    }
    let (waits, total) = match access {
        Access::Read => (&READ_WAITS, &READ_WAIT_NS),
        Access::Write => (&WRITE_WAITS, &WRITE_WAIT_NS),
    };
    waits.fetch_add(1, Ordering::Relaxed);
    total.fetch_add(waited.as_nanos() as u64, Ordering::Relaxed);
    with_site(site, access, |stats| {
        stats.waits += 1;
        stats.wait += waited;
        stats.longest_wait = stats.longest_wait.max(waited);
        if let Some((kind, holder)) = blocker {
            stats.blocked_by = Some(format!("{kind} {}:{}", short(holder.file()), holder.line()));
        }
    });
    guard
}

fn wait_name(access: Access, site: Site, blocker: Option<(&str, Site)>) -> &'static str {
    let mut name = format!(
        "scene {} wait at {}:{}",
        access.word(),
        short(site.file()),
        site.line()
    );
    if let Some((kind, holder)) = blocker {
        name.push_str(&format!(
            " ({kind} {}:{})",
            short(holder.file()),
            holder.line()
        ));
    }
    let mut names = lock_table(&NAMES);
    if let Some(known) = names.get(&name) {
        return known;
    }
    let leaked: &'static str = Box::leak(name.clone().into_boxed_str());
    profiling::declare(profiling::Declaration::Scope {
        name: name.clone(),
        category: profiling::ScopeCategory::LockWait,
    });
    names.insert(name, leaked);
    leaked
}

thread_local! {
    /// Traced scene locks this thread holds: the depth of its hold spans.
    static HELD: Cell<u32> = const { Cell::new(0) };
}

struct Hold {
    access: Access,
    site: Site,
    /// `None`: not timed (a shared hold while nothing records).
    started: Option<Instant>,
    /// 0: no span to record.
    start_ns: u64,
    depth: u32,
}

impl Hold {
    fn new(access: Access, site: Site) -> Self {
        let recording = profiling::is_profiling_enabled();
        let depth = HELD
            .try_with(|held| {
                let depth = held.get();
                held.set(depth + 1);
                depth
            })
            .unwrap_or(0);
        Self {
            access,
            site,
            started: (recording || access == Access::Write).then(Instant::now),
            start_ns: if recording { profiling::now_ns() } else { 0 },
            depth,
        }
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        let _ = HELD.try_with(|held| held.set(held.get().saturating_sub(1)));
        let Some(started) = self.started else {
            return;
        };
        let held = started.elapsed();
        if self.access == Access::Write {
            WRITE_HOLD_NS.fetch_add(held.as_nanos() as u64, Ordering::Relaxed);
            with_site(self.site, self.access, |stats| {
                stats.holds += 1;
                stats.hold += held;
                stats.longest_hold = stats.longest_hold.max(held);
            });
        }
        if self.start_ns != 0 && profiling::is_profiling_enabled() {
            record_hold(self, held);
        }
    }
}

/// A hold as a span on the thread's "Scene lock" lane: a lane of its own, since
/// holds overlap scopes instead of nesting in them.
fn record_hold(hold: &Hold, held: Duration) {
    let thread = std::thread::current();
    // The profiler's own thread id (a hash of the std id).
    let mut hasher = DefaultHasher::new();
    thread.id().hash(&mut hasher);
    let profiler = profiling::init_profiler();
    profiler.submit_event(profiling::ProfileEvent {
        scope_id: profiling::allocate_scope_id(),
        parent_scope_id: None,
        name: format!(
            "scene {} held at {}:{}",
            hold.access.word(),
            short(hold.site.file()),
            hold.site.line()
        ),
        thread_id: hasher.finish(),
        thread_name: thread.name().map(str::to_owned),
        process_id: profiler.get_process_id(),
        parent_name: None,
        start_ns: hold.start_ns,
        duration_ns: held.as_nanos() as u64,
        depth: hold.depth,
        location: Some(format!("{}:{}", hold.site.file(), hold.site.line())),
        metadata: None,
        track_name: Some("Scene lock".to_owned()),
    });
}

// ── Reading it back ─────────────────────────────────────────────────────────

/// Traced acquisitions of every shared scene since the process started.
#[derive(Clone, Copy, Debug, Default)]
pub struct SceneLockTotals {
    pub reads: u64,
    pub writes: u64,
    pub read_waits: u64,
    pub write_waits: u64,
    pub read_wait: Duration,
    pub write_wait: Duration,
    /// Time the scenes were held exclusively.
    pub write_hold: Duration,
}

impl SceneLockTotals {
    /// What happened between `earlier` and this reading.
    pub fn since(&self, earlier: &Self) -> Self {
        Self {
            reads: self.reads.saturating_sub(earlier.reads),
            writes: self.writes.saturating_sub(earlier.writes),
            read_waits: self.read_waits.saturating_sub(earlier.read_waits),
            write_waits: self.write_waits.saturating_sub(earlier.write_waits),
            read_wait: self.read_wait.saturating_sub(earlier.read_wait),
            write_wait: self.write_wait.saturating_sub(earlier.write_wait),
            write_hold: self.write_hold.saturating_sub(earlier.write_hold),
        }
    }
}

/// The totals now.
pub fn totals() -> SceneLockTotals {
    SceneLockTotals {
        reads: READS.load(Ordering::Relaxed),
        writes: WRITES.load(Ordering::Relaxed),
        read_waits: READ_WAITS.load(Ordering::Relaxed),
        write_waits: WRITE_WAITS.load(Ordering::Relaxed),
        read_wait: Duration::from_nanos(READ_WAIT_NS.load(Ordering::Relaxed)),
        write_wait: Duration::from_nanos(WRITE_WAIT_NS.load(Ordering::Relaxed)),
        write_hold: Duration::from_nanos(WRITE_HOLD_NS.load(Ordering::Relaxed)),
    }
}

/// One call site's waits, and its exclusive holds.
#[derive(Clone, Debug, Default)]
pub struct SceneLockSite {
    pub file: &'static str,
    pub line: u32,
    pub write: bool,
    pub waits: u64,
    pub wait: Duration,
    /// Since the process started.
    pub longest_wait: Duration,
    /// Exclusive holds (0 for a read site).
    pub holds: u64,
    pub hold: Duration,
    /// Since the process started.
    pub longest_hold: Duration,
    /// Who held or queued for the lock at this site's latest wait.
    pub blocked_by: Option<String>,
}

impl SceneLockSite {
    /// What happened between `earlier` (the same site) and this reading.
    pub fn since(&self, earlier: &Self) -> Self {
        Self {
            waits: self.waits.saturating_sub(earlier.waits),
            wait: self.wait.saturating_sub(earlier.wait),
            holds: self.holds.saturating_sub(earlier.holds),
            hold: self.hold.saturating_sub(earlier.hold),
            ..self.clone()
        }
    }
}

/// Every call site that waited or held a scene exclusively.
pub fn sites() -> Vec<SceneLockSite> {
    lock_table(&SITES).values().cloned().collect()
}

/// A counter lane in the profiler; nothing while none records.
pub fn record_counter(name: &str, value: f64, unit: &str) {
    if !profiling::is_profiling_enabled() {
        return;
    }
    profiling::submit_record(profiling::Record::Counter(
        profiling::records::CounterRecord {
            t_ns: profiling::now_ns(),
            process_id: std::process::id(),
            name: name.to_owned(),
            value,
            unit: unit.to_owned(),
        },
    ));
}

/// What the scene locks did since the last call, as profiler counters. Called
/// once a frame by each renderer; nothing while no profiler records.
pub fn publish_counters() {
    if !profiling::is_profiling_enabled() {
        return;
    }
    static LAST: Mutex<Option<(Instant, SceneLockTotals)>> = Mutex::new(None);
    let now = totals();
    let last = lock_table(&LAST).replace((Instant::now(), now));
    // The first frame of a recording has no interval to report.
    let Some((at, earlier)) = last else {
        return;
    };
    if at.elapsed() > Duration::from_secs(1) {
        return;
    }
    let frame = now.since(&earlier);
    let ms = |duration: Duration| duration.as_secs_f64() * 1000.0;
    record_counter("Scene lock reads", frame.reads as f64, "");
    record_counter("Scene lock writes", frame.writes as f64, "");
    record_counter(
        "Scene lock waits",
        (frame.read_waits + frame.write_waits) as f64,
        "",
    );
    record_counter(
        "Scene lock wait",
        ms(frame.read_wait + frame.write_wait),
        "ms",
    );
    record_counter("Scene exclusive hold", ms(frame.write_hold), "ms");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// A frame reads the scene several times in its turn; a tick that is
    /// waiting to write in turn gets in after the last of them, not between.
    #[test]
    fn a_long_write_waits_for_the_turn_and_a_plain_one_does_not() {
        let scene: super::super::SharedScene = Arc::new(RwLock::new(crate::scene::new_scene()));
        let frame = scene.turn();
        let revision = scene.read_traced().world.revision();
        let written = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let tick = std::thread::spawn({
            let (scene, written) = (scene.clone(), written.clone());
            move || {
                scene.write_in_turn().world.spawn();
                written.store(true, Ordering::SeqCst);
            }
        });
        // Somebody who only takes the lock is not kept out.
        std::thread::spawn({
            let scene = scene.clone();
            move || drop(scene.write_traced())
        })
        .join()
        .expect("a panel's write");
        std::thread::sleep(Duration::from_millis(50));
        // The same thread may take it again.
        drop(scene.turn());
        assert_eq!(scene.read_traced().world.revision(), revision);
        assert!(!written.load(Ordering::SeqCst), "the tick got in between");
        drop(frame);
        tick.join().expect("the tick");
        assert!(written.load(Ordering::SeqCst));
    }

    /// A tick goes from one phase to the next without a pause; a frame that
    /// waits for its turn gets it after the first of them.
    #[test]
    fn a_turn_that_ends_goes_to_who_waits_for_it() {
        let scene: super::super::SharedScene = Arc::new(RwLock::new(crate::scene::new_scene()));
        let has_turn = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (asks, asking) = std::sync::mpsc::channel();
        let phase = scene.turn();
        let frame = std::thread::spawn({
            let (scene, has_turn) = (scene.clone(), has_turn.clone());
            move || {
                asks.send(()).expect("the test waits for it");
                let _turn = scene.turn();
                has_turn.store(true, Ordering::SeqCst);
            }
        });
        asking.recv().expect("the frame started");
        std::thread::sleep(Duration::from_millis(200));
        drop(phase);
        let _next_phase = scene.turn();
        assert!(has_turn.load(Ordering::SeqCst), "the tick was first again");
        frame.join().expect("the frame");
    }

    /// A tick between two pieces of a phase lets a frame draw that waits, and
    /// keeps the scene while none does.
    #[test]
    fn a_long_hold_gives_way_to_who_waits_for_a_turn() {
        let scene: super::super::SharedScene = Arc::new(RwLock::new(crate::scene::new_scene()));
        let mut phase = scene.write_in_turn();
        let revision = phase.world.revision();
        let (tells, told) = std::sync::mpsc::channel();
        let frame = std::thread::spawn({
            let (scene, tells) = (scene.clone(), tells.clone());
            move || {
                let _turn = scene.turn();
                let seen = scene.read_traced().world.revision();
                tells.send(seen).expect("the test waits for it");
            }
        });
        // Another test's scene may have the same slot: this one may have waited
        // for that one's turn, and who waits is only a hint.
        phase.waited = Duration::ZERO;
        let slot = slot(address(&scene));
        while WAITING[slot].load(Ordering::Relaxed) == 0 {
            std::thread::yield_now();
        }
        // Long enough for it to sleep on the turn it asked for.
        std::thread::sleep(Duration::from_millis(50));
        assert!(told.try_recv().is_err(), "the tick has the scene");
        phase = phase.give_way();
        phase.world.spawn();
        assert_eq!(told.try_recv(), Ok(revision), "the frame was not let in");
        frame.join().expect("the frame");

        // It waited long for the scene now: it keeps it as long.
        let phase = SceneTurnWriteGuard {
            waited: Duration::from_secs(3600),
            ..phase
        };
        let frame = std::thread::spawn({
            let scene = scene.clone();
            move || {
                let _turn = scene.turn();
                tells.send(0).expect("the test waits for it");
            }
        });
        while WAITING[slot].load(Ordering::Relaxed) == 0 {
            std::thread::yield_now();
        }
        std::thread::sleep(Duration::from_millis(50));
        let phase = phase.give_way();
        assert!(
            told.try_recv().is_err(),
            "the tick kept the scene too short"
        );
        drop(phase);
        frame.join().expect("the frame");
    }

    #[test]
    fn a_blocked_reader_is_counted_and_names_the_writer() {
        let scene: super::super::SharedScene = Arc::new(RwLock::new(crate::scene::new_scene()));
        let before = totals();
        let writer = scene.write_traced();
        let writer_line = line!() - 1;
        let (started, reading) = std::sync::mpsc::channel();
        let reader = {
            let scene = scene.clone();
            std::thread::spawn(move || {
                started.send(()).expect("the test waits for it");
                let guard = scene.read_traced();
                guard.world.revision()
            })
        };
        // The reader records nothing until it has the lock, and a busy machine
        // may take a while to start its thread.
        reading.recv().expect("the reader started");
        std::thread::sleep(Duration::from_millis(200));
        drop(writer);
        reader.join().expect("reader");
        let done = totals().since(&before);
        assert!(done.writes >= 1 && done.reads >= 1 && done.read_waits >= 1);
        let blocked = sites()
            .into_iter()
            .filter(|site| !site.write && site.file.ends_with("lock.rs"))
            .find_map(|site| site.blocked_by)
            .expect("the read site waited");
        // Another test's scene can share the holder slot, so only the file
        // and the kind are certain; the line is this test's when it is not.
        assert!(
            blocked.contains("writer") && blocked.contains("lock.rs"),
            "{blocked} (expected line {writer_line})"
        );
    }
}
