//! A join with canned files and a timed transfer, for tests and previews.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use engine_fs::sync::SyncMode;
use engine_fs::sync_plan::{plan, Choice, Entry, Side, SyncPlan};
use parking_lot::Mutex;

use super::backend::{Applied, JoinBackend, SessionIdentity, SyncProgress};

#[derive(Default)]
pub struct FakeJoinBackend {
    /// Bytes per `(path, side)`; a missing key is a deleted file.
    files: HashMap<(String, bool), Vec<u8>>,
    theirs: Vec<Entry>,
    mine: Vec<Entry>,
    base: Option<Vec<Entry>>,
    /// Time each step of `apply` takes.
    pub step_time: Duration,
    /// Make the next `apply` fail with this message.
    pub fail_next: Mutex<Option<String>>,
    /// The plans `apply` was given.
    pub applied: Mutex<Vec<SyncPlan>>,
    pub left: AtomicBool,
    /// The chosen mode; `None` shows the first-connect choice.
    pub mode: Mutex<Option<SyncMode>>,
    pub identity: Mutex<SessionIdentity>,
}

fn entry(path: &str, bytes: &[u8], modified: u64) -> Entry {
    // Not a real content hash: the plan only compares them.
    let mut hash = [0u8; 32];
    for (i, b) in bytes.iter().enumerate() {
        hash[i % 32] = hash[i % 32].wrapping_mul(31).wrapping_add(*b);
    }
    hash[0] ^= bytes.len() as u8;
    Entry {
        path: path.to_owned(),
        hash,
        size: bytes.len() as u64,
        modified,
    }
}

impl FakeJoinBackend {
    pub fn new() -> Self {
        // A returning participant: no first-connect choice.
        Self {
            mode: Mutex::new(Some(SyncMode::Merge)),
            identity: Mutex::new(SessionIdentity {
                project: "Coin Town".into(),
                host: "Mara Lindqvist".into(),
                you: "Sam Okafor".into(),
                you_color: 0x30a46c,
            }),
            ..Self::default()
        }
    }

    /// Add a file as each side holds it (`None`: not there), with the unix
    /// milliseconds it was written; `base` is what both held at the last sync.
    pub fn file(
        mut self,
        path: &str,
        base: Option<&[u8]>,
        theirs: Option<(&[u8], u64)>,
        mine: Option<(&[u8], u64)>,
    ) -> Self {
        let insert = |list: &mut Vec<Entry>, e: Entry| {
            let at = list.partition_point(|x| x.path < e.path);
            list.insert(at, e);
        };
        if let Some(bytes) = base {
            insert(
                self.base.get_or_insert_with(Vec::new),
                entry(path, bytes, 0),
            );
        }
        if let Some((bytes, at)) = theirs {
            insert(&mut self.theirs, entry(path, bytes, at));
            self.files.insert((path.to_owned(), true), bytes.to_vec());
        }
        if let Some((bytes, at)) = mine {
            insert(&mut self.mine, entry(path, bytes, at));
            self.files.insert((path.to_owned(), false), bytes.to_vec());
        }
        self
    }

    /// A small session with every kind of step, `now` in unix milliseconds.
    pub fn sample(now: u64) -> Self {
        let ago = |minutes: u64| now.saturating_sub(minutes * 60_000);
        let old: &[u8] = b"fn main() {\n    println!(\"hello\");\n}\n";
        let ours: &[u8] =
            b"fn main() {\n    let name = \"Pulsar\";\n    println!(\"hello {name}\");\n}\n";
        let theirs: &[u8] = b"fn main() {\n    println!(\"hello, team\");\n}\n";
        let png_a: &[u8] = &[0x89, b'P', b'N', b'G', 0, 1, 2, 3];
        let png_b: &[u8] = &[0x89, b'P', b'N', b'G', 0, 9, 9, 9, 9, 9];
        let mut fake = Self::new()
            .file(
                "assets/hero.png",
                Some(b"old"),
                Some((png_a, ago(120))),
                Some((png_b, ago(5))),
            )
            .file(
                "assets/level.level",
                Some(b"old"),
                Some((b"{\"v\":2}", ago(3))),
                Some((b"{\"v\":3}", ago(400))),
            )
            .file(
                "assets/old_prop.bin",
                Some(b"old"),
                None,
                Some((b"changed", ago(30))),
            )
            .file(
                "scripts/enemy.lua",
                Some(b"a"),
                Some((b"b", ago(60))),
                Some((b"a", ago(900))),
            )
            .file(
                "scripts/notes.txt",
                Some(b"a"),
                Some((b"a", ago(900))),
                Some((b"mine", ago(10))),
            )
            .file("assets/dawn.hdr", None, Some((b"dawn", ago(1000))), None)
            .file(
                "src/game.rs",
                Some(old),
                Some((theirs, ago(45))),
                Some((ours, ago(12))),
            );
        fake.step_time = Duration::from_millis(300);
        fake
    }
}

impl JoinBackend for FakeJoinBackend {
    fn identity(&self) -> SessionIdentity {
        self.identity.lock().clone()
    }

    fn mode(&self) -> Option<SyncMode> {
        *self.mode.lock()
    }

    fn set_mode(&self, mode: SyncMode) -> Result<(), String> {
        *self.mode.lock() = Some(mode);
        Ok(())
    }

    fn plan(&self) -> Result<SyncPlan, String> {
        // Without a choice the engine shows what the host winning would do.
        if *self.mode.lock() == Some(SyncMode::Merge) {
            return Ok(plan(self.base.as_deref(), &self.theirs, &self.mine, &()));
        }
        Ok(plan(Some(&self.mine), &self.theirs, &self.mine, &()))
    }

    fn read(&self, path: &str, side: Side) -> Result<Option<Vec<u8>>, String> {
        Ok(self
            .files
            .get(&(path.to_owned(), side == Side::Theirs))
            .cloned())
    }

    fn apply(
        &self,
        plan: SyncPlan,
        _choices: Vec<(String, Choice)>,
        progress: &dyn Fn(SyncProgress),
        cancel: &AtomicBool,
    ) -> Result<Applied, String> {
        if let Some(message) = self.fail_next.lock().take() {
            return Err(message);
        }
        let bytes_total: u64 = plan.steps.iter().map(|s| s.bytes).sum();
        let mut state = SyncProgress {
            files_total: plan.steps.len() as u64,
            bytes_total,
            ..SyncProgress::default()
        };
        for step in &plan.steps {
            if cancel.load(Ordering::Acquire) {
                // As the engine does: the plan goes up for review again.
                return Ok(Applied::Replan(plan.clone()));
            }
            state.current = step.path.clone();
            progress(state.clone());
            std::thread::sleep(self.step_time);
            state.files_done += 1;
            state.bytes_done += step.bytes;
        }
        progress(state);
        self.applied.lock().push(plan);
        Ok(Applied::Done)
    }

    fn leave(&self) {
        self.left.store(true, Ordering::Release);
    }
}
