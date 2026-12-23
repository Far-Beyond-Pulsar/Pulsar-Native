//! The segments' versions: one writer, any number of readers, no locks.

use std::sync::atomic::{fence, AtomicI32, AtomicU32, Ordering};
use std::sync::OnceLock;

use super::{Snapshot, HISTORY, MAX_SEGMENTS, SLOTS};

/// Segments allocated at once.
const CHUNK: usize = 64;

/// One segment's ring of versions. A version's stamp is its number, or 0
/// while it is being written.
struct Ring {
    latest: AtomicU32,
    stamps: [AtomicU32; HISTORY as usize],
    ticks: [AtomicU32; HISTORY as usize],
    ids: [[AtomicU32; SLOTS]; HISTORY as usize],
    lanes: Box<[AtomicI32]>,
}

impl Ring {
    fn new(lanes: usize) -> Self {
        let zero = |_| AtomicU32::new(0);
        Self {
            latest: AtomicU32::new(0),
            stamps: std::array::from_fn(zero),
            ticks: std::array::from_fn(zero),
            ids: std::array::from_fn(|_| std::array::from_fn(zero)),
            lanes: (0..HISTORY as usize * SLOTS * lanes)
                .map(|_| AtomicI32::new(0))
                .collect(),
        }
    }

    fn write(&self, version: u32, tick: u32, state: &Snapshot) {
        let at = (version % HISTORY) as usize;
        self.stamps[at].store(0, Ordering::Relaxed);
        // The stamp is seen as 0 before any of the new values is.
        fence(Ordering::Release);
        self.ticks[at].store(tick, Ordering::Relaxed);
        for (to, &id) in self.ids[at].iter().zip(&state.ids) {
            to.store(id, Ordering::Relaxed);
        }
        let size = state.lanes.len();
        for (to, &lane) in self.lanes[at * size..].iter().zip(&state.lanes) {
            to.store(lane, Ordering::Relaxed);
        }
        self.stamps[at].store(version, Ordering::Release);
        self.latest.store(version, Ordering::Release);
    }

    /// Copy `version` into `out` and return its tick; `None` when it was
    /// overwritten, before or during the copy.
    fn read(&self, version: u32, out: &mut Snapshot) -> Option<u32> {
        let at = (version % HISTORY) as usize;
        if version == 0 || self.stamps[at].load(Ordering::Acquire) != version {
            return None;
        }
        let tick = self.ticks[at].load(Ordering::Relaxed);
        for (id, from) in out.ids.iter_mut().zip(&self.ids[at]) {
            *id = from.load(Ordering::Relaxed);
        }
        let size = out.lanes.len();
        for (lane, from) in out.lanes.iter_mut().zip(&self.lanes[at * size..]) {
            *lane = from.load(Ordering::Relaxed);
        }
        // The values are read before the stamp is checked again.
        fence(Ordering::Acquire);
        (self.stamps[at].load(Ordering::Relaxed) == version).then_some(tick)
    }
}

type Chunk = Box<[OnceLock<Ring>]>;

/// Every segment's recent versions, shared by the publisher and its readers.
/// A segment takes memory from its first version on and keeps it for reuse.
pub struct Arena {
    lanes: usize,
    chunks: Box<[OnceLock<Chunk>]>,
}

impl Arena {
    pub(crate) fn new(lanes: usize) -> Self {
        Self {
            lanes,
            chunks: (0..MAX_SEGMENTS / CHUNK).map(|_| OnceLock::new()).collect(),
        }
    }

    pub(crate) fn lanes(&self) -> usize {
        self.lanes
    }

    fn ring(&self, segment: u32) -> Option<&Ring> {
        let segment = segment as usize;
        self.chunks.get(segment / CHUNK)?.get()?[segment % CHUNK].get()
    }

    /// Only the publisher may call this, with rising versions from 1.
    pub(crate) fn write(&self, segment: u32, version: u32, tick: u32, state: &Snapshot) {
        let segment = segment as usize;
        let chunk = self.chunks[segment / CHUNK]
            .get_or_init(|| (0..CHUNK).map(|_| OnceLock::new()).collect());
        chunk[segment % CHUNK]
            .get_or_init(|| Ring::new(self.lanes))
            .write(version, tick, state);
    }

    /// Copy one version; `false` when it is no longer (or not yet) there.
    pub(crate) fn read(&self, segment: u32, version: u32, out: &mut Snapshot) -> bool {
        self.ring(segment)
            .is_some_and(|ring| ring.read(version, out).is_some())
    }

    /// Copy the newest version made at `tick` or before, and return its
    /// number. A publisher that is already past `tick` does not disturb it.
    /// `known` is the version the caller has: `None` when that is still it.
    pub(crate) fn read_at(
        &self,
        segment: u32,
        tick: u32,
        known: u32,
        out: &mut Snapshot,
    ) -> Option<u32> {
        let ring = self.ring(segment)?;
        let latest = ring.latest.load(Ordering::Acquire);
        let oldest = latest.saturating_sub(HISTORY - 1).max(1);
        for version in (oldest..=latest).rev() {
            if version == known {
                return None;
            }
            let at = (version % HISTORY) as usize;
            // A newer version is skipped without copying it. Its tick may be
            // torn; the copy below checks.
            if ring.ticks[at].load(Ordering::Relaxed) > tick {
                continue;
            }
            if ring.read(version, out).is_some_and(|made| made <= tick) {
                return Some(version);
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    const LANES: usize = 9;

    fn state(version: u32) -> Snapshot {
        Snapshot {
            ids: std::array::from_fn(|slot| version ^ slot as u32),
            lanes: (0..SLOTS * LANES)
                .map(|i| version.wrapping_mul(31).wrapping_add(i as u32) as i32)
                .collect(),
        }
    }

    #[test]
    fn only_the_last_versions_can_be_read() {
        let arena = Arena::new(LANES);
        for version in 1..=100 {
            arena.write(7, version, version * 2, &state(version));
        }
        let mut out = Snapshot::empty(LANES);
        assert!(!arena.read(7, 100 - HISTORY, &mut out));
        assert!(arena.read(7, 101 - HISTORY, &mut out));
        assert_eq!(out, state(101 - HISTORY));
        assert!(!arena.read(7, 101, &mut out));
        assert!(!arena.read(8, 1, &mut out));
        assert_eq!(arena.read_at(7, 181, 0, &mut out), Some(90));
        assert_eq!(out, state(90));
        assert_eq!(arena.read_at(7, 181, 90, &mut out), None);
    }

    /// A writer at full speed against readers that never wait: what is read
    /// is always one whole version.
    #[test]
    fn a_torn_version_is_never_returned() {
        let arena = Arena::new(LANES);
        let (stop, newest) = (AtomicBool::new(false), AtomicU32::new(0));
        let reads: u64 = std::thread::scope(|scope| {
            let readers: Vec<_> = (0..3u32)
                .map(|reader| {
                    let (arena, stop, newest) = (&arena, &stop, &newest);
                    scope.spawn(move || {
                        let mut out = Snapshot::empty(LANES);
                        let (mut pick, mut reads) = (reader, 0u64);
                        while !stop.load(Ordering::Relaxed) {
                            pick = pick.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                            let back = (pick >> 16) % HISTORY;
                            let version = newest.load(Ordering::Acquire).saturating_sub(back);
                            if arena.read(0, version, &mut out) {
                                assert_eq!(out, state(version));
                                reads += 1;
                            }
                        }
                        reads
                    })
                })
                .collect();
            let end = crate::clock::Instant::now() + std::time::Duration::from_millis(500);
            let mut version = 0;
            while crate::clock::Instant::now() < end {
                version += 1;
                arena.write(0, version, version, &state(version));
                newest.store(version, Ordering::Release);
            }
            stop.store(true, Ordering::Relaxed);
            readers.into_iter().map(|r| r.join().unwrap()).sum()
        });
        assert!(reads > 0);
    }
}
