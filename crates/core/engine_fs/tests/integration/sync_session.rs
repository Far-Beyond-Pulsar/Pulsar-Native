//! Whole sessions: replicas over real folders, joined by a simulated pipe
//! that loses, repeats and reorders messages, and by a loopback socket.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use engine_fs::sync::wire::Message;
use engine_fs::sync::{
    forget_participation, frame, is_participant_copy, set_mode, FrameReader, Options, Preview,
    Replica, SyncMode,
};
use engine_fs::sync_plan::{Action, Choice, ConflictKind};
use engine_fs::sync_status::{FileState, SessionPhase, SyncCommand, SyncNotice, SyncStatusStore};
use tempfile::TempDir;

const HOST: u32 = 0;

fn write(root: &Path, path: &str, bytes: &[u8]) {
    let full = root.join(path);
    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
    std::fs::write(full, bytes).unwrap();
}

fn read(root: &Path, path: &str) -> Option<Vec<u8>> {
    std::fs::read(root.join(path)).ok()
}

fn noise(len: usize, mut seed: u64) -> Vec<u8> {
    (0..len)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed as u8
        })
        .collect()
}

fn project(files: &[(&str, &[u8])]) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, bytes) in files {
        write(dir.path(), path, bytes);
    }
    dir
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

struct Node {
    root: PathBuf,
    store: Arc<SyncStatusStore>,
    replica: Replica,
}

impl Node {
    fn open(dir: &Path, authority: bool, at: u64) -> Self {
        let store = Arc::new(SyncStatusStore::default());
        let options = Options {
            rescan_ms: 0,
            retry_ms: 200,
            ..Options::default()
        };
        let replica = Replica::open(dir, authority, store.clone(), options, at).unwrap();
        Self {
            root: dir.to_path_buf(),
            store,
            replica,
        }
    }

    fn ready(&self) -> bool {
        self.store.progress().phase == SessionPhase::Ready
    }

    /// What an editor's save does: write, then the filesystem layer says so.
    fn save(&self, path: &str, bytes: &[u8]) {
        assert!(self.store.may_edit());
        write(&self.root, path, bytes);
        self.store.note_write(path);
    }

    fn delete(&self, path: &str) {
        std::fs::remove_file(self.root.join(path)).unwrap();
        self.store.note_write(path);
    }
}

/// The host is node 0; guest `n` is node `n` and is peer `n` to the host.
struct World {
    nodes: Vec<Node>,
    wire: Vec<(usize, usize, Vec<u8>)>,
    now: u64,
    seed: u64,
    loss: u64,
    duplicates: u64,
    data_bytes: u64,
}

impl World {
    fn new(host: &Path) -> Self {
        let now = now();
        Self {
            nodes: vec![Node::open(host, true, now)],
            wire: Vec::new(),
            now,
            seed: 0x2545_f491,
            loss: 0,
            duplicates: 0,
            data_bytes: 0,
        }
    }

    /// Join in merge mode, which most tests are about.
    fn join(&mut self, dir: &Path) -> usize {
        set_mode(dir, SyncMode::Merge).unwrap();
        self.join_as_chosen(dir)
    }

    fn join_as_chosen(&mut self, dir: &Path) -> usize {
        let node = Node::open(dir, false, self.now);
        self.nodes.push(node);
        let n = self.nodes.len() - 1;
        self.connect(n);
        n
    }

    fn connect(&mut self, n: usize) {
        self.nodes[0].replica.connect(n as u32, false, self.now);
        self.nodes[n].replica.connect(HOST, true, self.now);
    }

    fn disconnect(&mut self, n: usize) {
        self.nodes[0].replica.disconnect(n as u32);
        self.nodes[n].replica.disconnect(HOST);
        self.wire.retain(|(from, to, _)| *from != n && *to != n);
    }

    fn roll(&mut self, percent: u64) -> bool {
        self.seed ^= self.seed << 13;
        self.seed ^= self.seed >> 7;
        self.seed ^= self.seed << 17;
        self.seed % 100 < percent
    }

    fn step(&mut self) {
        self.now += 20;
        for n in 0..self.nodes.len() {
            for (peer, bytes) in self.nodes[n].replica.poll(self.now) {
                let to = if n == 0 { peer as usize } else { 0 };
                self.wire.push((n, to, bytes));
            }
        }
        let mut arriving = std::mem::take(&mut self.wire);
        if self.loss > 0 {
            for i in (1..arriving.len()).rev() {
                self.seed = self
                    .seed
                    .wrapping_mul(6_364_136_223_846_793_005)
                    .wrapping_add(1);
                arriving.swap(i, (self.seed >> 33) as usize % (i + 1));
            }
        }
        for (from, to, bytes) in arriving {
            if self.roll(self.loss) {
                continue;
            }
            match Message::decode(&bytes).unwrap() {
                Message::Data { bytes, .. } => self.data_bytes += bytes.len() as u64,
                Message::Files { files } => {
                    self.data_bytes += files.iter().map(|f| f.2.len() as u64).sum::<u64>()
                }
                _ => {}
            }
            let peer = if to == 0 { from as u32 } else { HOST };
            let times = if self.roll(self.duplicates) { 2 } else { 1 };
            for _ in 0..times {
                self.nodes[to]
                    .replica
                    .receive(peer, &bytes, self.now)
                    .unwrap();
            }
        }
    }

    fn until(&mut self, what: &str, done: impl Fn(&World) -> bool) {
        for _ in 0..20_000 {
            if done(self) {
                return;
            }
            self.step();
        }
        let states: Vec<_> = self
            .nodes
            .iter()
            .map(|n| (n.store.progress(), n.store.plan()))
            .collect();
        panic!("never happened: {what}\n{states:#?}");
    }

    /// Accept the plan of guest `n` and wait until it may edit.
    fn sync(&mut self, n: usize) {
        self.until("a plan or ready", |w| {
            matches!(
                w.nodes[n].store.progress().phase,
                SessionPhase::AwaitingAccept | SessionPhase::Ready
            )
        });
        if !self.nodes[n].ready() {
            assert!(!self.nodes[n].store.may_edit());
            self.nodes[n].store.send(SyncCommand::Accept);
        }
        self.until("ready", |w| w.nodes[n].ready());
        assert!(self.nodes[n].store.may_edit());
    }

    fn settle(&mut self) {
        for _ in 0..60 {
            self.step();
        }
    }

    fn file(&self, n: usize, path: &str) -> Option<Vec<u8>> {
        read(&self.nodes[n].root, path)
    }

    fn state(&self, n: usize, path: &str) -> Option<FileState> {
        self.nodes[n].store.file(Path::new(path)).map(|f| f.state)
    }
}

fn trashed(root: &Path, name: &str) -> Vec<Vec<u8>> {
    let mut found = Vec::new();
    let mut folders = vec![root.join(".pulsar/trash/sync")];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            if entry.path().is_dir() {
                folders.push(entry.path());
            } else if entry.file_name().to_string_lossy().starts_with(name) {
                found.push(std::fs::read(entry.path()).unwrap());
            }
        }
    }
    found
}

fn joined_over_a_bad_pipe(loss: u64, duplicates: u64) {
    let big = noise(3 << 20, 1);
    let host = project(&[
        ("src/main.rs", b"fn main() {}\n"),
        ("assets/big.bin", &big),
        ("assets/deep/er/small.txt", b"small\n"),
        ("changed.txt", b"the host's\n"),
        ("empty", b""),
        (".env", b"SECRET=1"),
        ("target/out", b"build"),
    ]);
    let guest = project(&[
        ("changed.txt", b"the guest's\n"),
        ("only_mine.txt", b"mine\n"),
    ]);
    let mut world = World::new(host.path());
    (world.loss, world.duplicates) = (loss, duplicates);
    let n = world.join(guest.path());
    world.until("a plan", |w| {
        w.nodes[n].store.progress().phase == SessionPhase::AwaitingAccept
    });

    // Nothing moved yet, and nothing may be edited.
    assert!(!world.nodes[n].store.may_edit());
    assert_eq!(world.file(n, "assets/big.bin"), None);
    let plan = world.nodes[n].store.plan().unwrap();
    let conflicts: Vec<_> = plan
        .conflicts()
        .map(|s| (s.path.as_str(), s.action))
        .collect();
    assert_eq!(
        conflicts,
        [("changed.txt", Action::Conflict(ConflictKind::Unrelated))]
    );

    // With a conflict open, accepting does nothing.
    world.nodes[n].store.send(SyncCommand::Accept);
    world.settle();
    assert_eq!(world.file(n, "assets/big.bin"), None);

    world.nodes[n].store.send(SyncCommand::Choose {
        path: None,
        choice: Choice::Theirs,
    });
    world.sync(n);
    for path in [
        "src/main.rs",
        "assets/big.bin",
        "assets/deep/er/small.txt",
        "changed.txt",
        "empty",
    ] {
        assert_eq!(world.file(n, path), world.file(0, path), "{path}");
    }
    assert_eq!(
        world.file(n, "only_mine.txt").unwrap(),
        b"mine\n",
        "a file only here stays"
    );
    assert_eq!(world.file(0, "only_mine.txt"), None, "and is not sent");
    assert_eq!(world.file(n, ".env"), None);
    assert_eq!(world.file(n, "target/out"), None);
    assert_eq!(
        trashed(guest.path(), "changed.txt"),
        [b"the guest's\n".to_vec()]
    );
    assert_eq!(world.state(n, "assets/big.bin"), Some(FileState::Cached));
    assert_eq!(world.state(0, "assets/big.bin"), Some(FileState::Authority));
}

/// A level edit can name an asset before its file has arrived: the file, once
/// sync puts it in place, is indexed with its id and published as updated.
#[test]
fn a_synced_asset_is_looked_up_again_and_published() {
    let host = project(&[]);
    let guest = TempDir::new().unwrap();
    let mut world = World::new(host.path());
    let g = world.join(guest.path());
    world.sync(g);
    engine_fs::open_project_file_index(guest.path()).unwrap();
    let file = guest.path().join("meshes/new.mesh");
    let updates = Arc::new(std::sync::Mutex::new(Vec::new()));
    let heard = updates.clone();
    let wanted = file.clone();
    let _subscription = pulsar_events::subscribe_asset_updates(None, move |event| {
        if event.path.as_deref() == Some(wanted.as_path()) {
            heard.lock().unwrap().push(event.kind.clone());
        }
    });
    let lookup = || engine_fs::asset_path_for_id(guest.path(), "test", "id-1");
    // The miss is remembered until the asset links change.
    assert_eq!(lookup(), None);

    let manifest = engine_fs::asset_id_manifest([("meshes/new.mesh", "test", "id-1")]);
    world.nodes[0].save(".pulsar/asset_ids.json", &manifest);
    world.settle();
    assert_eq!(lookup(), None);
    world.nodes[0].save("meshes/new.mesh", b"first");
    world.settle();
    assert_eq!(lookup(), Some(file.clone()));
    let mesh = ui_types_common::AssetKind::Mesh;
    assert_eq!(*updates.lock().unwrap(), [mesh.clone()]);

    world.nodes[0].save("meshes/new.mesh", b"second");
    world.settle();
    assert_eq!(read(guest.path(), "meshes/new.mesh").unwrap(), b"second");
    assert_eq!(*updates.lock().unwrap(), [mesh.clone(), mesh]);
}

#[test]
fn a_join_brings_what_is_missing_and_asks_about_what_differs() {
    joined_over_a_bad_pipe(0, 0);
}

#[test]
fn a_join_survives_loss_duplication_and_reordering() {
    joined_over_a_bad_pipe(20, 20);
}

#[test]
fn saves_reach_the_authority_and_every_other_participant() {
    let host = project(&[("a.txt", b"one\n"), ("dir/b.bin", b"two")]);
    let (ana, bo) = (project(&[]), project(&[]));
    let mut world = World::new(host.path());
    let a = world.join(ana.path());
    let b = world.join(bo.path());
    world.sync(a);
    world.sync(b);

    world.nodes[a].save("a.txt", b"ana was here\n");
    assert_eq!(
        world.state(a, "a.txt"),
        Some(FileState::Modified),
        "at once, before anything is sent"
    );
    let big = noise(1 << 20, 2);
    world.nodes[a].save("new/asset.bin", &big);
    world.until("forwarded", |w| {
        w.file(b, "a.txt").as_deref() == Some(b"ana was here\n")
            && w.file(b, "new/asset.bin") == Some(big.clone())
    });
    world.settle();
    assert_eq!(world.file(0, "new/asset.bin"), Some(big));
    assert_eq!(world.state(a, "a.txt"), Some(FileState::Cached));
    assert_eq!(world.state(a, "new/asset.bin"), Some(FileState::Cached));
    assert_eq!(world.nodes[a].store.progress().pending_uploads, 0);

    // The authority's own saves and deletions travel too.
    world.nodes[0].save("a.txt", b"the host's turn\n");
    world.nodes[0].delete("dir/b.bin");
    world.until("to both", |w| {
        [a, b].iter().all(|&n| {
            w.file(n, "a.txt").as_deref() == Some(b"the host's turn\n")
                && w.file(n, "dir/b.bin").is_none()
        })
    });
    assert_eq!(trashed(bo.path(), "b.bin"), [b"two".to_vec()]);
    world.nodes[b].delete("new/asset.bin");
    world.until("deleted everywhere", |w| {
        w.file(0, "new/asset.bin").is_none() && w.file(a, "new/asset.bin").is_none()
    });
}

#[test]
fn changes_at_the_same_time_merge_or_keep_both() {
    let text = b"one\ntwo\nthree\nfour\nfive\n";
    let host = project(&[("s.lua", text), ("t.bin", b"0")]);
    let (ana, bo) = (project(&[]), project(&[]));
    let mut world = World::new(host.path());
    let a = world.join(ana.path());
    let b = world.join(bo.path());
    world.sync(a);
    world.sync(b);

    // Different lines: both kept, nobody asked.
    world.nodes[a].save("s.lua", b"ONE\ntwo\nthree\nfour\nfive\n");
    world.nodes[b].save("s.lua", b"one\ntwo\nthree\nfour\nFIVE\n");
    let merged = b"ONE\ntwo\nthree\nfour\nFIVE\n".to_vec();
    world.until("merged everywhere", |w| {
        (0..3).all(|n| w.file(n, "s.lua") == Some(merged.clone()))
    });

    // A binary file: the first to arrive stays, the other keeps theirs.
    world.nodes[a].save("t.bin", b"ana");
    world.nodes[b].save("t.bin", b"bo!");
    world.until("told", |w| {
        [a, b]
            .iter()
            .any(|&n| w.state(n, "t.bin") == Some(FileState::Conflict))
    });
    world.settle();
    let (winner, loser) = if world.state(a, "t.bin") == Some(FileState::Conflict) {
        (b, a)
    } else {
        (a, b)
    };
    let first = world.file(winner, "t.bin").unwrap();
    let kept = world.file(loser, "t.bin").unwrap();
    assert_ne!(first, kept, "neither save is lost");
    assert_eq!(world.file(0, "t.bin"), Some(first));
    assert_eq!(world.nodes[loser].store.progress().conflicts, 1);
    assert_eq!(
        world.nodes[loser].store.plan().unwrap().conflicts().count(),
        1
    );

    world.nodes[loser].store.send(SyncCommand::Choose {
        path: Some("t.bin".into()),
        choice: Choice::Mine,
    });
    world.until("theirs everywhere", |w| {
        (0..3).all(|n| w.file(n, "t.bin") == Some(kept.clone()))
    });
    assert_eq!(world.nodes[loser].store.progress().conflicts, 0);
}

#[test]
fn a_save_that_could_not_be_sent_survives_a_restart() {
    let host = project(&[("a.txt", b"one\n"), ("b.txt", b"x\ny\nz\n")]);
    let guest = project(&[]);
    let mut world = World::new(host.path());
    let n = world.join(guest.path());
    world.sync(n);

    // The link is dead but not yet known to be.
    world.loss = 100;
    world.nodes[n].save("a.txt", b"saved offline\n");
    world.settle();
    assert_ne!(
        world.state(n, "a.txt"),
        Some(FileState::Cached),
        "not confirmed"
    );
    assert_eq!(world.file(0, "a.txt").unwrap(), b"one\n");

    // The editor closes; the host changes something meanwhile.
    world.disconnect(n);
    assert!(!world.nodes[n].store.may_edit());
    world.nodes.pop();
    world.nodes[0].save("b.txt", b"x\ny\nZ\n");
    world.settle();

    world.loss = 0;
    let n = world.join(guest.path());
    world.until("a plan", |w| {
        w.nodes[n].store.progress().phase == SessionPhase::AwaitingAccept
    });
    let plan = world.nodes[n].store.plan().unwrap();
    let steps: Vec<_> = plan
        .steps
        .iter()
        .map(|s| (s.path.as_str(), s.action))
        .collect();
    assert_eq!(
        steps,
        [("a.txt", Action::Upload), ("b.txt", Action::Download)]
    );
    world.sync(n);
    world.until("uploaded", |w| {
        w.file(0, "a.txt").as_deref() == Some(b"saved offline\n")
    });
    assert_eq!(world.file(n, "b.txt").unwrap(), b"x\ny\nZ\n");
}

#[test]
fn a_large_file_resumes_and_only_changed_chunks_travel() {
    let big = noise(8 << 20, 3);
    let host = project(&[("big.bin", &big)]);
    let guest = project(&[]);
    let mut world = World::new(host.path());
    let n = world.join(guest.path());
    world.until("a plan", |w| {
        w.nodes[n].store.progress().phase == SessionPhase::AwaitingAccept
    });
    world.nodes[n].store.send(SyncCommand::Accept);
    world.until("half way", |w| {
        w.nodes[n].store.progress().bytes_done > 3 << 20
    });
    world.disconnect(n);
    world.nodes.pop();
    assert_eq!(world.file(0, "big.bin"), Some(big.clone()));
    assert_eq!(
        read(guest.path(), "big.bin"),
        None,
        "nothing partial is put in the project"
    );

    let before = world.data_bytes;
    let n = world.join(guest.path());
    world.sync(n);
    assert_eq!(world.file(n, "big.bin"), Some(big.clone()));
    let resumed = world.data_bytes - before;
    assert!(
        resumed < 6 << 20,
        "resumed with {resumed} of {} bytes",
        big.len()
    );

    let mut edited = big.clone();
    edited.splice(4_000_000..4_000_000, *b"a few inserted bytes");
    let before = world.data_bytes;
    world.nodes[0].save("big.bin", &edited);
    world.until("updated", |w| w.file(n, "big.bin") == Some(edited.clone()));
    let moved = world.data_bytes - before;
    assert!(moved < 300 * 1024, "{moved} bytes for a 20 byte insertion");
}

#[test]
fn a_hostile_peer_cannot_write_outside_or_over_secrets() {
    let host = project(&[("a.txt", b"one\n")]);
    let guest = project(&[(".env", b"MINE"), (".git/config", b"mine")]);
    let mut world = World::new(host.path());
    let n = world.join(guest.path());
    world.sync(n);
    let version = {
        let mut v = engine_fs::sync::version::VersionVector::default();
        v.bump(99, u64::MAX / 2);
        v
    };
    let bytes = b"evil".to_vec();
    let hash: [u8; 32] = {
        use sha2::{Digest, Sha256};
        Sha256::digest(&bytes).into()
    };
    let record = engine_fs::sync::version::Record {
        hash: Some(hash),
        size: 4,
        modified: 1,
        version,
    };
    for path in [
        "../escaped",
        "/abs",
        "C:/abs",
        ".env",
        ".git/config",
        "GIT~1/config",
        "a/../../escaped",
        ".pulsar/x",
    ] {
        let announce = Message::Announce {
            path: path.into(),
            record: record.clone(),
            inline: Some(bytes.clone()),
        };
        world.nodes[n]
            .replica
            .receive(HOST, &announce.encode(), world.now)
            .unwrap();
        world.nodes[0]
            .replica
            .receive(n as u32, &announce.encode(), world.now)
            .unwrap();
        let get = Message::Get {
            path: path.into(),
            hash,
            offset: 0,
            len: 4,
        };
        world.nodes[0]
            .replica
            .receive(n as u32, &get.encode(), world.now)
            .unwrap();
    }
    for (peer, bytes) in world.nodes[0].replica.poll(world.now) {
        assert!(
            !matches!(Message::decode(&bytes).unwrap(), Message::Data { .. }),
            "served to {peer}"
        );
    }
    assert!(!guest.path().parent().unwrap().join("escaped").exists());
    assert_eq!(world.file(n, ".env").unwrap(), b"MINE");
    assert_eq!(world.file(n, ".git/config").unwrap(), b"mine");
    assert!(world.nodes[n]
        .replica
        .receive(HOST, &[200, 1, 2], world.now)
        .is_err());
}

#[test]
fn many_files_in_both_directions_arrive() {
    let host = project(&[]);
    let guest = project(&[]);
    for i in 0..700u32 {
        write(
            host.path(),
            &format!("a/{}/{i}.txt", i % 3),
            format!("h{i}\n").as_bytes(),
        );
        write(host.path(), &format!("same/{i}.txt"), b"same\n");
    }
    write(host.path(), "empty", b"");
    let mut world = World::new(host.path());
    let n = world.join(guest.path());
    world.sync(n);
    assert_eq!(world.file(n, "a/1/697.txt").unwrap(), b"h697\n");
    assert_eq!(world.file(n, "same/699.txt").unwrap(), b"same\n");
    assert_eq!(world.file(n, "empty").unwrap(), b"");
    for i in 0..700u32 {
        world.nodes[n].save(&format!("new/{i}.txt"), format!("g{i}\n").as_bytes());
    }
    world.nodes[n].save("new/empty", b"");
    world.settle();
    assert_eq!(world.nodes[n].store.progress().pending_uploads, 0);
    assert_eq!(world.file(0, "new/699.txt").unwrap(), b"g699\n");
    assert_eq!(world.file(0, "new/empty").unwrap(), b"");
    assert!(world.nodes[n].store.progress().failures.is_empty());
}

/// Two names differing only by case are one file here: neither side's is
/// written over, and both are told.
#[cfg(windows)]
#[test]
fn names_differing_only_by_case_never_overwrite_each_other() {
    let host = project(&[("Docs/a.txt", b"one\n")]);
    let guest = project(&[]);
    let mut world = World::new(host.path());
    let n = world.join(guest.path());
    world.sync(n);
    world.nodes[0].save("Docs/notes.txt", b"host\n");
    world.nodes[n].save("Docs/Notes.txt", b"guest\n");
    world.settle();
    assert_eq!(world.file(0, "Docs/notes.txt").unwrap(), b"host\n");
    assert_eq!(world.file(n, "Docs/Notes.txt").unwrap(), b"guest\n");
    for node in [0, n] {
        let p = world.nodes[node].store.progress();
        assert!(
            !p.failures.is_empty() || p.conflicts > 0,
            "node {node}: {p:?} {:?}",
            world.nodes[node].store.plan()
        );
    }
}

/// A junction out of the project is never followed, in either direction.
#[cfg(windows)]
#[test]
fn a_link_out_of_the_project_is_neither_read_nor_written_through() {
    let outside = project(&[("secret.txt", b"outside\n")]);
    let host = project(&[("in/a.txt", b"one\n"), ("linked/b.txt", b"two\n")]);
    let guest = project(&[]);
    let junction = |at: PathBuf| {
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(at)
            .arg(outside.path())
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
    };
    junction(host.path().join("out"));
    junction(guest.path().join("linked"));
    let mut world = World::new(host.path());
    let n = world.join(guest.path());
    world.until("a plan", |w| {
        w.nodes[n].store.progress().phase == SessionPhase::AwaitingAccept
    });
    world.nodes[n].store.send(SyncCommand::Accept);
    world.settle();
    assert!(
        world.file(n, "out/secret.txt").is_none(),
        "the host's link is not listed"
    );
    assert!(
        !outside.path().join("b.txt").exists(),
        "nothing is written through the guest's link"
    );
}

#[cfg(windows)]
#[test]
fn a_file_another_program_holds_is_not_taken_for_deleted() {
    use std::os::windows::fs::OpenOptionsExt;
    let host = project(&[("a.txt", b"one\n")]);
    let guest = project(&[]);
    let mut world = World::new(host.path());
    let n = world.join(guest.path());
    world.sync(n);
    let held = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(guest.path().join("a.txt"))
        .unwrap();
    world.nodes[n].store.note_write("a.txt");
    world.settle();
    assert_eq!(world.file(0, "a.txt").unwrap(), b"one\n");
    assert_eq!(world.nodes[n].store.progress().failures.len(), 1);
    drop(held);
    assert_eq!(world.file(n, "a.txt").unwrap(), b"one\n");
}

#[test]
fn a_stopped_join_waits_for_another_accept() {
    let big: Vec<u8> = (0..4 << 20)
        .map(|i: u32| (i.wrapping_mul(2_654_435_761) >> 13) as u8)
        .collect();
    let host = project(&[("big.bin", &big)]);
    let guest = project(&[]);
    let mut world = World::new(host.path());
    let n = world.join(guest.path());
    let store = world.nodes[n].store.clone();
    while store.progress().phase != SessionPhase::AwaitingAccept {
        world.step();
    }
    let review = store.progress().review;
    store.send(SyncCommand::Accept);
    while store.progress().bytes_done == 0 {
        world.step();
    }
    store.send(SyncCommand::Stop);
    world.settle();
    assert_eq!(store.progress().phase, SessionPhase::AwaitingAccept);
    assert_ne!(store.progress().review, review);
    assert!(!store.may_edit());
    assert!(world.file(n, "big.bin").is_none());
    store.send(SyncCommand::Accept);
    world.settle();
    assert_eq!(world.file(n, "big.bin").unwrap(), big);
}

#[test]
fn authority_is_law_replaces_and_removes_without_asking() {
    let host = project(&[("a.txt", b"session\n"), ("b/c.txt", b"same\n")]);
    let guest = project(&[
        ("a.txt", b"local\n"),
        ("b/c.txt", b"same\n"),
        ("extra.txt", b"mine\n"),
        (".env", b"KEY=1\n"),
    ]);
    let mut world = World::new(host.path());
    set_mode(guest.path(), SyncMode::AuthorityLaw).unwrap();
    let n = world.join_as_chosen(guest.path());
    world.until("ready with no accept", |w| w.nodes[n].ready());
    assert_eq!(world.file(n, "a.txt").unwrap(), b"session\n");
    assert!(world.file(n, "extra.txt").is_none());
    assert_eq!(world.file(n, ".env").unwrap(), b"KEY=1\n");
    assert_eq!(world.file(0, "a.txt").unwrap(), b"session\n");
    assert!(world.file(0, "extra.txt").is_none());
    assert_eq!(trashed(guest.path(), "a.txt"), [b"local\n".to_vec()]);
    assert_eq!(trashed(guest.path(), "extra.txt"), [b"mine\n".to_vec()]);
}

#[test]
fn unconfirmed_saves_go_first_and_offline_the_copy_is_locked() {
    let host = project(&[
        ("kept.txt", b"1\n"),
        ("both.bin", b"1"),
        ("gone.txt", b"1\n"),
    ]);
    let guest = project(&[]);
    set_mode(guest.path(), SyncMode::AuthorityLaw).unwrap();
    let mut world = World::new(host.path());
    let n = world.join_as_chosen(guest.path());
    world.until("ready", |w| w.nodes[n].ready());
    world.settle();

    // Saved while connected, the link lost before anything was sent.
    world.nodes[n].save("kept.txt", b"mine\n");
    world.nodes[n].save("new.txt", b"new\n");
    world.nodes[n].save("both.bin", b"mine");
    world.nodes[n].delete("gone.txt");
    world.disconnect(n);
    assert!(!world.nodes[n].store.may_edit(), "read-only at once");
    world.nodes[0].save("both.bin", b"theirs");
    // Restart: the copy opens locked, and another program changes a file.
    world.nodes.pop();
    let opened = SyncStatusStore::default();
    assert!(is_participant_copy(guest.path()));
    opened.lock_offline(guest.path());
    assert!(!opened.may_edit());
    write(guest.path(), "stray.txt", b"stray\n");
    world.settle();

    let n = world.join_as_chosen(guest.path());
    world.until("ready", |w| w.nodes[n].ready());
    world.settle();
    world.settle();
    assert_eq!(world.file(0, "kept.txt").unwrap(), b"mine\n");
    assert_eq!(world.file(0, "new.txt").unwrap(), b"new\n");
    assert!(world.file(0, "gone.txt").is_none());
    assert!(world.file(n, "stray.txt").is_none() && world.file(0, "stray.txt").is_none());
    // Both changed it: the authority's stays, ours is in the trash.
    assert_eq!(world.file(0, "both.bin").unwrap(), b"theirs");
    assert_eq!(world.file(n, "both.bin").unwrap(), b"theirs");
    assert!(trashed(guest.path(), "both.bin").contains(&b"mine".to_vec()));
    let progress = world.nodes[n].store.progress();
    assert_eq!((progress.conflicts, progress.pending_uploads), (0, 0));

    let node = world.nodes.pop().unwrap();
    let store = node.store.clone();
    node.replica.close();
    assert!(!store.may_edit(), "leaving keeps it read-only");
    forget_participation(guest.path()).unwrap();
    assert!(!is_participant_copy(guest.path()));
}

#[test]
fn with_no_mode_chosen_nothing_changes_until_one_is() {
    for chosen in [SyncMode::AuthorityLaw, SyncMode::Merge] {
        let host = project(&[("a.txt", b"session\n"), ("new.txt", b"n\n")]);
        let guest = project(&[("a.txt", b"local\n"), ("extra.txt", b"mine\n")]);
        let mut world = World::new(host.path());
        let n = world.join_as_chosen(guest.path());
        let store = world.nodes[n].store.clone();
        world.until("a preview", |w| {
            w.nodes[n].store.progress().phase == SessionPhase::AwaitingAccept
        });
        let preview = Preview::of(&store.plan().unwrap());
        assert_eq!(
            (preview.replaced, preview.removed, preview.added),
            (
                vec!["a.txt".into()],
                vec!["extra.txt".into()],
                vec!["new.txt".into()]
            )
        );
        store.send(SyncCommand::Accept);
        world.settle();
        assert_eq!(world.file(n, "a.txt").unwrap(), b"local\n");
        assert!(world.file(n, "extra.txt").is_some() && world.file(n, "new.txt").is_none());
        assert!(!store.may_edit());
        assert!(
            !is_participant_copy(guest.path()),
            "leaving now leaves the project as it was"
        );

        let review = store.progress().review;
        set_mode(guest.path(), chosen).unwrap();
        world.settle();
        if chosen == SyncMode::Merge {
            assert_eq!(store.progress().phase, SessionPhase::AwaitingAccept);
            assert_ne!(store.progress().review, review);
            assert_eq!(world.file(n, "a.txt").unwrap(), b"local\n");
            store.send(SyncCommand::Choose {
                path: None,
                choice: Choice::Theirs,
            });
            store.send(SyncCommand::Accept);
            world.settle();
            assert!(
                world.file(n, "extra.txt").is_some(),
                "merge keeps what only this copy has"
            );
        } else {
            assert!(world.file(n, "extra.txt").is_none());
        }
        assert!(world.nodes[n].ready());
        assert_eq!(world.file(n, "a.txt").unwrap(), b"session\n");
    }
}

#[test]
fn under_authority_law_a_concurrent_save_gives_way_and_says_so() {
    let host = project(&[("t.bin", b"base"), ("u.txt", b"base\n")]);
    let guest = project(&[]);
    let mut world = World::new(host.path());
    set_mode(guest.path(), SyncMode::AuthorityLaw).unwrap();
    let n = world.join_as_chosen(guest.path());
    world.until("ready", |w| w.nodes[n].ready());
    world.settle();
    for (path, theirs, mine) in [("t.bin", "host", "guest"), ("u.txt", "host\n", "guest\n")] {
        world.nodes[0].save(path, theirs.as_bytes());
        world.nodes[n].save(path, mine.as_bytes());
    }
    world.settle();
    world.settle();
    let store = world.nodes[n].store.clone();
    for (path, theirs, mine) in [("t.bin", "host", "guest"), ("u.txt", "host\n", "guest\n")] {
        assert_eq!(world.file(0, path).unwrap(), theirs.as_bytes());
        assert_eq!(world.file(n, path).unwrap(), theirs.as_bytes());
        assert_eq!(world.state(n, path), Some(FileState::Cached));
        assert!(
            trashed(guest.path(), path).contains(&mine.as_bytes().to_vec()),
            "{path}"
        );
    }
    let mut told = store.take_notices();
    told.sort_by_key(|SyncNotice::Overruled { path }| path.clone());
    told.dedup();
    assert_eq!(
        told,
        ["t.bin", "u.txt"].map(|p| SyncNotice::Overruled { path: p.into() })
    );
    assert_eq!(
        (store.progress().conflicts, store.progress().pending_uploads),
        (0, 0)
    );
}

#[cfg(windows)]
#[test]
fn a_rename_by_letter_case_is_carried_both_ways() {
    let host = project(&[("d/readme.txt", b"text\n")]);
    let guest = project(&[]);
    let mut world = World::new(host.path());
    let n = world.join(guest.path());
    world.sync(n);
    world.settle();
    let names = |root: &Path| -> Vec<String> {
        std::fs::read_dir(root.join("d"))
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect()
    };
    for (node, from, to) in [
        (0, "readme.txt", "ReadMe.txt"),
        (n, "ReadMe.txt", "readme.txt"),
    ] {
        let root = world.nodes[node].root.clone();
        std::fs::rename(root.join("d").join(from), root.join("d").join(to)).unwrap();
        world.nodes[node].store.note_write(&format!("d/{from}"));
        world.nodes[node].store.note_write(&format!("d/{to}"));
        world.settle();
        world.settle();
        assert_eq!(
            names(host.path()),
            [to],
            "host after renaming at node {node}"
        );
        assert_eq!(
            names(guest.path()),
            [to],
            "guest after renaming at node {node}"
        );
    }
    assert_eq!(world.file(n, "d/readme.txt").unwrap(), b"text\n");
}

#[cfg(windows)]
#[test]
fn a_folder_renamed_by_letter_case_is_carried_both_ways() {
    let host = project(&[("Docs/Sub/a.txt", b"a\n"), ("Docs/b.txt", b"b\n")]);
    let guest = project(&[]);
    let mut world = World::new(host.path());
    let n = world.join(guest.path());
    world.sync(n);
    world.settle();
    // Something of the guest's own keeps the old folder from emptying.
    write(guest.path(), "Docs/.env", b"KEY=1\n");
    let top = |root: &Path| -> String {
        std::fs::read_dir(root)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .find(|n| n.eq_ignore_ascii_case("docs"))
            .unwrap()
    };
    for (node, from, to) in [(0, "Docs", "docs"), (n, "docs", "DOCS")] {
        let root = world.nodes[node].root.clone();
        std::fs::rename(root.join(from), root.join(to)).unwrap();
        world.nodes[node].store.note_write(from);
        world.nodes[node].store.note_write(to);
        for _ in 0..4 {
            world.settle();
        }
        assert_eq!(
            (top(host.path()), top(guest.path())),
            (to.to_owned(), to.to_owned())
        );
    }
    for root in [host.path(), guest.path()] {
        assert_eq!(read(root, "DOCS/Sub/a.txt").unwrap(), b"a\n");
        assert_eq!(read(root, "DOCS/b.txt").unwrap(), b"b\n");
    }
    assert_eq!(world.file(n, "DOCS/.env").unwrap(), b"KEY=1\n");
    for node in [0, n] {
        let progress = world.nodes[node].store.progress();
        assert!(
            progress.failures.is_empty() && progress.pending_uploads == 0,
            "{progress:?}"
        );
    }
}

#[test]
fn nested_ignore_files_keep_files_out_and_safe() {
    let host = project(&[
        ("a/.gitignore", b"*.gen\n"),
        ("a/x.gen", b"host\n"),
        ("a/y.txt", b"y\n"),
    ]);
    let guest = project(&[("a/mine.gen", b"mine\n")]);
    let mut world = World::new(host.path());
    set_mode(guest.path(), SyncMode::AuthorityLaw).unwrap();
    let n = world.join_as_chosen(guest.path());
    world.until("ready", |w| w.nodes[n].ready());
    assert!(
        world.file(n, "a/x.gen").is_none(),
        "ignored by the host, so not sent"
    );
    assert_eq!(
        world.file(n, "a/mine.gen").unwrap(),
        b"mine\n",
        "ignored, so not removed"
    );
    assert_eq!(world.file(n, "a/y.txt").unwrap(), b"y\n");
    world.nodes[n].save("a/new.gen", b"g");
    world.settle();
    assert!(world.file(0, "a/new.gen").is_none());
}

/// Host and guest on two threads, talking through a real socket.
#[test]
fn a_session_runs_over_a_loopback_socket() {
    let big = noise(16 << 20, 4);
    let host = project(&[("big.bin", &big), ("src/a.rs", b"fn a() {}\n")]);
    let guest = project(&[]);
    set_mode(guest.path(), SyncMode::Merge).unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));

    fn run(
        mut node: Node,
        peer: u32,
        authority_peer: bool,
        mut stream: std::net::TcpStream,
        stop: Arc<std::sync::atomic::AtomicBool>,
        stop_when_ready: bool,
    ) {
        stream.set_nodelay(true).unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_millis(2)))
            .unwrap();
        node.replica.connect(peer, authority_peer, now());
        let mut frames = FrameReader::default();
        let mut buffer = vec![0u8; 256 * 1024];
        let started = std::time::Instant::now();
        while !stop.load(std::sync::atomic::Ordering::Relaxed) && started.elapsed().as_secs() < 60 {
            let mut out = Vec::new();
            for (_, message) in node.replica.poll(now()) {
                frame(&message, &mut out);
            }
            if stream.write_all(&out).is_err() {
                return;
            }
            match stream.read(&mut buffer) {
                Ok(0) => return,
                Ok(n) => {
                    frames.push(&buffer[..n]);
                    while let Some(message) = frames.next_message().unwrap() {
                        node.replica.receive(peer, &message, now()).unwrap();
                    }
                }
                Err(_) => {}
            }
            if node.store.progress().phase == SessionPhase::AwaitingAccept {
                node.store.send(SyncCommand::Accept);
            }
            if stop_when_ready && node.ready() {
                stop.store(true, std::sync::atomic::Ordering::Relaxed);
            }
        }
    }

    let host_node = Node::open(host.path(), true, now());
    let serving = stop.clone();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        run(host_node, 1, false, stream, serving, false);
    });
    let guest_node = Node::open(guest.path(), false, now());
    let started = std::time::Instant::now();
    run(
        guest_node,
        HOST,
        true,
        std::net::TcpStream::connect(address).unwrap(),
        stop,
        true,
    );
    println!("joined 16 MiB over loopback in {:?}", started.elapsed());
    server.join().unwrap();
    assert_eq!(read(guest.path(), "big.bin"), Some(big));
    assert_eq!(read(guest.path(), "src/a.rs").unwrap(), b"fn a() {}\n");
}

/// `cargo test -p engine_fs --release --test integration sync_session:: -- --ignored --nocapture`
#[test]
#[ignore = "measures; writes tens of thousands of files"]
fn measure_large_projects() {
    let env = |name: &str, default: u32| {
        std::env::var(name)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    };
    let (files, mib) = (env("SYNC_FILES", 50_000), env("SYNC_MIB", 1024));
    println!("{files} small files and {mib} MiB");
    let dir = tempfile::tempdir().unwrap();
    let started = std::time::Instant::now();
    for i in 0..files {
        write(
            dir.path(),
            &format!("assets/{:03}/{i}.txt", i % 500),
            format!("file {i}\n").as_bytes(),
        );
    }
    let huge = noise(1 << 20, 9);
    {
        let mut file = std::fs::File::create(dir.path().join("huge.bin")).unwrap();
        for _ in 0..mib {
            file.write_all(&huge).unwrap();
        }
    }
    println!("(creating the files: {:?})", started.elapsed());
    // Past the window in which a fresh write is hashed again.
    std::thread::sleep(std::time::Duration::from_millis(2100));
    let timed = |label: &str, work: &mut dyn FnMut()| {
        let started = std::time::Instant::now();
        work();
        println!("{label}: {:?}", started.elapsed());
    };
    let mut host = None;
    timed("open and hash", &mut || {
        host = Some(Node::open(dir.path(), true, now()))
    });
    drop(host.take());
    timed("open again, hashes cached", &mut || {
        host = Some(Node::open(dir.path(), true, now()))
    });
    drop(host.take());

    std::io::stdout().flush().unwrap();
    let guest = tempfile::tempdir().unwrap();
    let mut world = World::new(dir.path());
    let n = world.join(guest.path());
    timed(
        "first join into an empty folder (simulated pipe)",
        &mut || {
            world.until("plan", |w| {
                w.nodes[n].store.progress().phase == SessionPhase::AwaitingAccept
            });
        },
    );
    timed("download everything", &mut || {
        world.nodes[n].store.send(SyncCommand::Accept);
        for _ in 0..2_000_000 {
            if world.nodes[n].ready() {
                break;
            }
            world.step();
        }
        assert!(world.nodes[n].ready());
    });
    world.disconnect(n);
    world.nodes.pop();
    std::thread::sleep(std::time::Duration::from_millis(2100));
    let started = std::time::Instant::now();
    let n = world.join(guest.path());
    world.until("rejoin", |w| {
        w.nodes[n].store.progress().phase != SessionPhase::Comparing
            && w.nodes[n].store.progress().phase != SessionPhase::Connecting
    });
    world.until("ready", |w| {
        w.nodes[n].ready() || w.nodes[n].store.progress().phase == SessionPhase::AwaitingAccept
    });
    println!("rejoin an identical copy: {:?}", started.elapsed());
    let started = std::time::Instant::now();
    world.nodes[n].save("assets/001/1.txt", b"edited\n");
    world.until("at the host", |w| {
        w.file(0, "assets/001/1.txt").as_deref() == Some(b"edited\n")
    });
    println!(
        "one save to the authority's disk (no network delay): {:?}",
        started.elapsed()
    );
    let uploads = env("SYNC_UPLOADS", 5_000);
    for i in 0..uploads {
        let path = format!("new/{:03}/{i}.txt", i % 100);
        write(guest.path(), &path, format!("new {i}\n").as_bytes());
        world.nodes[n].store.note_write(&path);
    }
    let started = std::time::Instant::now();
    world.until("uploaded", |w| {
        w.nodes[n].store.progress().pending_uploads == 0
            && w.file(
                0,
                &format!("new/{:03}/{}.txt", (uploads - 1) % 100, uploads - 1),
            )
            .is_some()
    });
    println!("upload {uploads} saves: {:?}", started.elapsed());
}

#[test]
fn empty_folders_travel_both_ways_and_go_when_removed() {
    let host_dir = project(&[("a.txt", b"a")]);
    std::fs::create_dir_all(host_dir.path().join("assets/empty/deeper")).unwrap();
    let guest_dir = project(&[]);
    std::fs::create_dir_all(guest_dir.path().join("only/mine")).unwrap();
    let mut world = World::new(host_dir.path());
    set_mode(guest_dir.path(), SyncMode::AuthorityLaw).unwrap();
    let g = world.join_as_chosen(guest_dir.path());
    world.sync(g);
    let folder = |n: usize, path: &str, w: &World| w.nodes[n].root.join(path).is_dir();
    assert!(
        folder(g, "assets/empty/deeper", &world),
        "the join brings empty folders"
    );
    assert!(
        !folder(g, "only", &world),
        "and removes ones the authority has not"
    );

    // A folder made later, on either side.
    std::fs::create_dir_all(world.nodes[g].root.join("made/by guest")).unwrap();
    world.nodes[g].store.note_write("made");
    world.until("the host has the new folder", |w| {
        folder(0, "made/by guest", w)
    });

    // Filling it keeps it; emptying it again leaves it empty on both.
    world.nodes[g].save("made/by guest/f.txt", b"f");
    world.until("the file arrives", |w| {
        w.file(0, "made/by guest/f.txt").is_some()
    });
    world.settle();
    assert!(folder(0, "made/by guest", &world) && folder(g, "made/by guest", &world));
    world.nodes[g].delete("made/by guest/f.txt");
    world.until("the file is gone", |w| {
        w.file(0, "made/by guest/f.txt").is_none()
    });
    world.settle();
    assert!(folder(0, "made/by guest", &world) && folder(g, "made/by guest", &world));

    // Removing the folder removes it for everyone, and no marker is ever written.
    std::fs::remove_dir(world.nodes[0].root.join("made/by guest")).unwrap();
    std::fs::remove_dir(world.nodes[0].root.join("made")).unwrap();
    world.nodes[0].store.note_write("made");
    world.until("the guest drops the folder", |w| !folder(g, "made", w));
    world.settle();
    assert!(!folder(0, "made", &world) && !folder(g, "made", &world));
    for n in [0, g] {
        assert!(world
            .file(n, "assets/empty/deeper/.pulsar-empty-folder")
            .is_none());
    }
}
