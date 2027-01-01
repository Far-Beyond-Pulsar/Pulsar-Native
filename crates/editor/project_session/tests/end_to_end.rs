//! Whole sessions over loopback TCP: real `Session`s with their net and sync
//! threads, each on its own folder and status store.

#![expect(clippy::disallowed_methods)]

use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use collab::share::Message;
use collab::{DocumentId, FieldRef};
use engine_fs::sync_plan::Choice;
use engine_fs::sync_status::{SessionPhase, SyncCommand, SyncStatusStore};
use project_session::{
    Config, Connection, Lane, LevelRole, LinkState, Session, ShareIn, SyncMode, Via,
};
use tempfile::TempDir;

const TOKEN: &str = "join-token-for-tests";

fn write(root: &Path, path: &str, bytes: &[u8]) {
    let full = root.join(path);
    std::fs::create_dir_all(full.parent().unwrap()).unwrap();
    std::fs::write(full, bytes).unwrap();
}

fn read(root: &Path, path: &str) -> Option<Vec<u8>> {
    std::fs::read(root.join(path)).ok()
}

fn project(files: &[(&str, &[u8])]) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, bytes) in files {
        write(dir.path(), path, bytes);
    }
    dir
}

#[track_caller]
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

struct End {
    session: Arc<Session>,
    store: Arc<SyncStatusStore>,
    dir: std::path::PathBuf,
}

impl End {
    fn host_on(dir: &Path, port: u16) -> Self {
        let store = Arc::new(SyncStatusStore::default());
        let session = Session::host(Config {
            root: dir.to_path_buf(),
            via: Via::Direct {
                port,
                address: String::new(),
            },
            token: TOKEN.into(),
            name: "Ann".into(),
            color: 0x3E63DD,
            mode: None,
            store: store.clone(),
        })
        .unwrap();
        until("the host to read its project", || {
            session.status().sync_open
        });
        Self {
            session,
            store,
            dir: dir.to_path_buf(),
        }
    }

    fn host(dir: &Path) -> Self {
        Self::host_on(dir, 0)
    }

    fn port(&self) -> u16 {
        self.session
            .status()
            .endpoint
            .trim_start_matches("port ")
            .parse()
            .unwrap()
    }

    fn join(dir: &Path, port: u16, mode: Option<SyncMode>, name: &str) -> Self {
        let store = Arc::new(SyncStatusStore::default());
        let session = Session::join(Config {
            root: dir.to_path_buf(),
            via: Via::Direct {
                port: 0,
                address: format!("127.0.0.1:{port}"),
            },
            token: TOKEN.into(),
            name: name.into(),
            color: 0x30A46C,
            mode,
            store: store.clone(),
        })
        .unwrap();
        Self {
            session,
            store,
            dir: dir.to_path_buf(),
        }
    }

    fn phase(&self) -> SessionPhase {
        self.store.progress().phase
    }

    #[track_caller]
    fn ready(&self) {
        until("the sync to be ready", || {
            self.phase() == SessionPhase::Ready && self.store.may_edit()
        });
    }

    /// What an editor's save does: write, then the filesystem layer says so.
    #[track_caller]
    fn save(&self, path: &str, bytes: &[u8]) {
        assert!(self.store.may_edit(), "saving while locked");
        write(&self.dir, path, bytes);
        self.store.note_write(path);
    }

    #[track_caller]
    fn sees(&self, path: &str, bytes: &[u8]) {
        until(&format!("{path} to arrive"), || {
            read(&self.dir, path).as_deref() == Some(bytes)
        });
    }

    fn stop(self) -> Arc<SyncStatusStore> {
        self.session.stop_and_wait();
        self.store
    }
}

fn trashed(root: &Path, content: &[u8]) -> bool {
    fn walk(dir: &Path, content: &[u8]) -> bool {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return false;
        };
        entries.flatten().any(|e| {
            let path = e.path();
            if path.is_dir() {
                walk(&path, content)
            } else {
                std::fs::read(&path).is_ok_and(|b| b == content)
            }
        })
    }
    walk(&root.join(".pulsar/trash"), content)
}

#[test]
fn host_and_join_reject_non_directory_roots_before_transport_setup() {
    let dir = project(&[("file", b"data")]);
    // An occupied port and an empty join address would each give a different error.
    let occupied = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = occupied.local_addr().unwrap().port();
    for root in [dir.path().join("missing"), dir.path().join("file")] {
        let config = || Config {
            root: root.clone(),
            via: Via::Direct {
                port,
                address: String::new(),
            },
            token: TOKEN.into(),
            name: "Ann".into(),
            color: 0,
            mode: None,
            store: Arc::new(SyncStatusStore::default()),
        };
        let expected = format!("'{}' is not a project folder", root.display());
        assert_eq!(Session::host(config()).err(), Some(expected.clone()));
        assert_eq!(Session::join(config()).err(), Some(expected));
    }
}

#[test]
fn authority_law_brings_a_differing_and_a_missing_file_and_keeps_what_it_replaced() {
    let host_dir = project(&[
        ("scripts/a.rs", b"host a"),
        ("assets/missing.bin", b"only on the host"),
    ]);
    let guest_dir = project(&[("scripts/a.rs", b"guest a"), ("local.txt", b"only mine")]);
    let host = End::host(host_dir.path());
    let guest = End::join(
        guest_dir.path(),
        host.port(),
        Some(SyncMode::AuthorityLaw),
        "Bob",
    );
    guest.ready();
    assert_eq!(read(guest_dir.path(), "scripts/a.rs").unwrap(), b"host a");
    assert_eq!(
        read(guest_dir.path(), "assets/missing.bin").unwrap(),
        b"only on the host"
    );
    assert!(read(guest_dir.path(), "local.txt").is_none());
    assert!(trashed(guest_dir.path(), b"guest a") && trashed(guest_dir.path(), b"only mine"));
    assert_eq!(host.session.people().len(), 2);

    // Saves travel both ways.
    guest.save("scripts/a.rs", b"saved by the guest");
    host.sees("scripts/a.rs", b"saved by the guest");
    host.save("assets/new.bin", b"saved by the host");
    guest.sees("assets/new.bin", b"saved by the host");

    // Leaving locks the copy; it cannot be edited until joined again.
    let store = guest.stop();
    assert!(!store.may_edit(), "offline lock");
    assert!(engine_fs::sync::is_participant_copy(guest_dir.path()));
    until("the host to see the guest leave", || {
        host.session.people().len() == 1
    });
    host.stop();
}

#[test]
fn without_a_mode_nothing_changes_until_one_is_chosen() {
    let host_dir = project(&[("a.txt", b"host"), ("new.txt", b"new")]);
    let guest_dir = project(&[("a.txt", b"guest")]);
    let host = End::host(host_dir.path());
    let guest = End::join(guest_dir.path(), host.port(), None, "Bob");
    until("the preview", || {
        guest.phase() == SessionPhase::AwaitingAccept && guest.store.plan().is_some()
    });
    let preview = engine_fs::sync::Preview::of(&guest.store.plan().unwrap());
    assert_eq!(preview.replaced, ["a.txt"]);
    assert_eq!(preview.added, ["new.txt"]);
    guest.store.send(SyncCommand::Accept);
    std::thread::sleep(Duration::from_millis(300));
    assert!(!guest.store.may_edit());
    assert_eq!(read(guest_dir.path(), "a.txt").unwrap(), b"guest");

    engine_fs::sync::set_mode(guest_dir.path(), SyncMode::AuthorityLaw).unwrap();
    guest.ready();
    assert_eq!(read(guest_dir.path(), "a.txt").unwrap(), b"host");
    guest.stop();
    host.stop();
}

#[test]
fn merge_asks_about_a_conflict_and_edits_nothing_until_it_is_settled() {
    let host_dir = project(&[("pic.bin", b"\0host picture"), ("missing.txt", b"m")]);
    let guest_dir = project(&[("pic.bin", b"\0guest picture")]);
    let host = End::host(host_dir.path());
    let guest = End::join(guest_dir.path(), host.port(), Some(SyncMode::Merge), "Bob");
    until("the join plan", || {
        guest.phase() == SessionPhase::AwaitingAccept && guest.store.progress().conflicts == 1
    });
    assert!(!guest.store.may_edit());
    assert_eq!(
        read(guest_dir.path(), "pic.bin").unwrap(),
        b"\0guest picture"
    );
    guest.store.send(SyncCommand::Choose {
        path: None,
        choice: Choice::Mine,
    });
    guest.store.send(SyncCommand::Accept);
    guest.ready();
    assert_eq!(read(guest_dir.path(), "missing.txt").unwrap(), b"m");
    host.sees("pic.bin", b"\0guest picture");
    guest.stop();
    host.stop();
}

#[test]
fn concurrent_saves_of_one_file_lose_nothing() {
    let host_dir = project(&[("data.bin", b"\0base")]);
    let guest_dir = project(&[]);
    let host = End::host(host_dir.path());
    let guest = End::join(
        guest_dir.path(),
        host.port(),
        Some(SyncMode::AuthorityLaw),
        "Bob",
    );
    guest.ready();
    guest.sees("data.bin", b"\0base");

    guest.save("data.bin", b"\0from the guest");
    host.save("data.bin", b"\0from the host");
    // Both settle: either one version everywhere, or an open conflict in
    // which each side still has its own.
    until("the saves to settle", || {
        let same = read(host_dir.path(), "data.bin") == read(guest_dir.path(), "data.bin");
        let conflict = host.store.progress().conflicts + guest.store.progress().conflicts > 0;
        (same || conflict) && guest.store.progress().pending_uploads <= u32::from(conflict)
    });
    std::thread::sleep(Duration::from_millis(500));
    let kept = |text: &[u8]| {
        [host_dir.path(), guest_dir.path()]
            .iter()
            .any(|root| read(root, "data.bin").as_deref() == Some(text) || trashed(root, text))
    };
    assert!(kept(b"\0from the guest"), "the guest's save is gone");
    assert!(kept(b"\0from the host"), "the host's save is gone");
    guest.stop();
    host.stop();
}

#[test]
fn a_participant_reconnects_to_a_host_that_came_back() {
    let host_dir = project(&[("a.txt", b"one")]);
    let guest_dir = project(&[]);
    let host = End::host(host_dir.path());
    let port = host.port();
    let guest = End::join(guest_dir.path(), port, Some(SyncMode::AuthorityLaw), "Bob");
    guest.ready();

    host.stop();
    until("the guest to notice", || {
        guest.session.status().link == LinkState::Reconnecting
    });
    until("the lock", || !guest.store.may_edit());
    write(host_dir.path(), "a.txt", b"two, changed while down");

    let host = End::host_on(host_dir.path(), port);
    until("the guest to reconnect", || {
        guest.session.status().link == LinkState::Connected
    });
    guest.ready();
    guest.sees("a.txt", b"two, changed while down");
    guest.stop();
    host.stop();
}

#[test]
fn a_wrong_token_is_refused() {
    let host_dir = project(&[]);
    let guest_dir = project(&[]);
    let host = End::host(host_dir.path());
    let session = Session::join(Config {
        root: guest_dir.path().to_path_buf(),
        via: Via::Direct {
            port: 0,
            address: format!("127.0.0.1:{}", host.port()),
        },
        token: "not it".into(),
        name: "Eve".into(),
        color: 0,
        mode: None,
        store: Arc::new(SyncStatusStore::default()),
    })
    .unwrap();
    until("the refusal", || session.status().link == LinkState::Failed);
    assert_eq!(host.session.people().len(), 1);
    session.stop_and_wait();
    host.stop();
}

fn role(lease: &project_session::LevelLease, holds: impl Fn(&LevelRole) -> bool) -> LevelRole {
    let mut found = None;
    until("a level role", || {
        found = lease.role().filter(|r| holds(r));
        found.is_some()
    });
    found.unwrap()
}

#[test]
fn levels_have_one_holder_that_moves_and_frames_reach_it() {
    let host_dir = project(&[]);
    let (b_dir, c_dir) = (project(&[]), project(&[]));
    let host = End::host(host_dir.path());
    let b = End::join(
        b_dir.path(),
        host.port(),
        Some(SyncMode::AuthorityLaw),
        "Bob",
    );
    b.ready();
    let c = End::join(
        c_dir.path(),
        host.port(),
        Some(SyncMode::AuthorityLaw),
        "Bob",
    );
    c.ready();
    let names: Vec<String> = host.session.people().into_iter().map(|p| p.name).collect();
    assert!(
        names.contains(&"Bob".to_string()) && names.contains(&"Bob 2".to_string()),
        "{names:?}"
    );

    // A colour chosen mid-session reaches everyone.
    c.session.set_color(0x123456);
    until("the new colour", || {
        [&host, &b]
            .iter()
            .all(|end| end.session.people().iter().any(|p| p.color == 0x123456))
    });

    // A participant opens a level the host does not have open: it holds it.
    let b_lease = b.session.level_open("levels/one.level").unwrap();
    let b_role = role(&b_lease, |_| true);
    assert_eq!(b_role.authority, b_role.me);
    let c_lease = c.session.level_open("levels/one.level").unwrap();
    let c_role = role(&c_lease, |_| true);
    assert_eq!(c_role.authority, b_role.me);

    // Member to authority and back, through the host.
    c_role.port.send(c_role.authority, Lane::Reliable, b"hello");
    until("the authority to hear", || {
        b_role
            .port
            .take_frames()
            .iter()
            .any(|(from, f)| *from == c_role.me && f == b"hello")
    });
    b_role.port.send(c_role.me, Lane::Reliable, b"welcome");
    until("the member to hear", || {
        c_role
            .port
            .take_frames()
            .iter()
            .any(|(_, f)| f == b"welcome")
    });

    // The holder closes it: the other takes over.
    let stale = c_role.port.clone();
    drop(b_lease);
    let c_role = role(&c_lease, |r| r.authority == r.me);
    assert!(c_role.generation > b_role.generation);

    // A second level is held apart, and the host can join either.
    let h_one = host.session.level_open("levels/one.level").unwrap();
    let h_two = host.session.level_open("levels/two.level").unwrap();
    assert_eq!(role(&h_two, |_| true).authority, 0);
    let h_role = role(&h_one, |_| true);
    assert_eq!(h_role.authority, c_role.me);
    h_role
        .port
        .send(h_role.authority, Lane::Reliable, b"from the host");
    until("the holder to hear the host", || {
        c_role.port.take_frames().iter().any(|(from, _)| *from == 0)
    });

    // A frame from before the holder moved is dropped. The one sent after it
    // arrives on the same connection, so the stale one would be there by then.
    stale.send(h_role.me, Lane::Reliable, b"stale");
    c_role.port.send(h_role.me, Lane::Reliable, b"current");
    let mut heard = Vec::new();
    until("the host to hear the holder", || {
        heard.extend(h_role.port.take_frames());
        heard.iter().any(|(_, f)| f == b"current")
    });
    assert!(!heard.iter().any(|(_, f)| f == b"stale"), "{heard:?}");

    // Live-field bytes reach the host and come from the host.
    c.session
        .send_share(None, Lane::Reliable, b"caret".to_vec());
    until("the share channel", || {
        host.session
            .take_share()
            .iter()
            .any(|e| matches!(e, ShareIn::Data { bytes, .. } if bytes == b"caret"))
    });
    host.session
        .send_share(None, Lane::Reliable, b"back".to_vec());
    until("the share channel back", || {
        c.session
            .take_share()
            .iter()
            .any(|e| matches!(e, ShareIn::Data { from: 0, bytes } if bytes == b"back"))
    });
    b.stop();
    c.stop();
    host.stop();
}

/// How long a live-field message takes from one participant to the other
/// through the real session (TCP on loopback), polled every 100 us.
#[test]
#[ignore = "measures"]
fn measure_share_message_latency() {
    let host_dir = project(&[]);
    let guest_dir = project(&[]);
    let host = End::host(host_dir.path());
    let guest = End::join(
        guest_dir.path(),
        host.port(),
        Some(SyncMode::AuthorityLaw),
        "Bob",
    );
    guest.ready();
    std::thread::sleep(Duration::from_millis(300));
    let _ = (host.session.take_share(), guest.session.take_share());
    for size in [64usize, 1024] {
        let mut times = Vec::new();
        for n in 0..200u32 {
            let mut bytes = vec![0u8; size];
            bytes[..4].copy_from_slice(&n.to_le_bytes());
            let sent = Instant::now();
            guest
                .session
                .send_share(None, Lane::Reliable, bytes.clone());
            loop {
                if host
                    .session
                    .take_share()
                    .iter()
                    .any(|e| matches!(e, ShareIn::Data { bytes: b, .. } if *b == bytes))
                {
                    break;
                }
                assert!(sent.elapsed() < Duration::from_secs(5));
                std::thread::sleep(Duration::from_micros(100));
            }
            times.push(sent.elapsed().as_secs_f64() * 1000.0);
            std::thread::sleep(Duration::from_millis(7));
        }
        times.sort_by(|a, b| a.total_cmp(b));
        eprintln!(
            "SHARE {size} bytes guest -> host: median {:.2} ms, p95 {:.2} ms, max {:.2} ms",
            times[100], times[190], times[199]
        );
    }
}

#[test]
fn a_view_only_participant_receives_everything_and_changes_nothing() {
    let host_dir = project(&[("a.txt", b"one")]);
    let guest_dir = project(&[]);
    let host = End::host(host_dir.path());
    host.session.set_newcomers_view_only(true);
    until("the default", || host.session.status().newcomers_view_only);
    // The engine's store: the one its file system asks before a write.
    let store = engine_fs::sync_status::store_handle();
    let session = Session::join(Config {
        root: guest_dir.path().to_path_buf(),
        via: Via::Direct {
            port: 0,
            address: format!("127.0.0.1:{}", host.port()),
        },
        token: TOKEN.into(),
        name: "Bob".into(),
        color: 0x30A46C,
        mode: Some(SyncMode::AuthorityLaw),
        store: store.clone(),
    })
    .unwrap();
    let guest = End {
        session,
        store,
        dir: guest_dir.path().to_path_buf(),
    };
    let synced = |guest: &End| guest.phase() == SessionPhase::Ready && guest.store.is_synced();
    until("the sync of a viewer", || synced(&guest));
    assert!(guest.store.is_view_only() && !guest.store.may_edit());
    let me = guest.session.status().me;
    let viewer = |end: &End| {
        let people = end.session.people();
        people.iter().any(|p| p.id == me && p.view_only)
    };
    assert!(viewer(&host) && viewer(&guest));

    // What the host saves still arrives.
    host.save("a.txt", b"two");
    guest.sees("a.txt", b"two");

    // Its own write fails.
    let path = guest_dir.path().join("a.txt");
    let refused = engine_fs::virtual_fs::write_file(&path, b"mine").unwrap_err();
    assert!(engine_fs::sync::is_edit_locked(&refused), "{refused:#}");
    // A participant's call changes nothing.
    guest.session.set_view_only(me, false);

    // Its changes to shared fields stop at the host; the rest passes.
    let field = FieldRef::new(DocumentId::new("text", "a.txt").unwrap(), "body");
    let edit = Message::Update {
        field,
        update: vec![1],
    };
    let bye = Message::Bye { who: me }.to_bytes();
    let _ = host.session.take_share();
    guest
        .session
        .send_share(None, Lane::Reliable, edit.to_bytes());
    guest.session.send_share(None, Lane::Reliable, bye.clone());
    let mut heard = Vec::new();
    until("the second message", || {
        let new = host.session.take_share().into_iter();
        heard.extend(new.filter_map(|e| match e {
            ShareIn::Data { bytes, .. } => Some(bytes),
            _ => None,
        }));
        heard.contains(&bye)
    });
    assert_eq!(heard, [bye], "the edit was dropped");

    // A change that reaches the host anyway is not taken: the host's version
    // comes back and the refused one is kept.
    write(guest_dir.path(), "a.txt", b"written past the gate");
    guest.store.note_write("a.txt");
    write(guest_dir.path(), "new.txt", b"a file of its own");
    guest.store.note_write("new.txt");
    guest.sees("a.txt", b"two");
    until("the new file to be taken back", || {
        read(guest_dir.path(), "new.txt").is_none()
    });
    assert!(trashed(guest_dir.path(), b"written past the gate"));
    assert!(trashed(guest_dir.path(), b"a file of its own"));
    assert_eq!(read(host_dir.path(), "a.txt").unwrap(), b"two");
    assert!(read(host_dir.path(), "new.txt").is_none());
    assert!(guest.store.is_view_only());

    // Allowed: it may edit at once.
    host.session.set_view_only(me, false);
    until("editing to be allowed", || guest.store.may_edit());
    guest.save("a.txt", b"three");
    host.sees("a.txt", b"three");

    host.session.set_view_only(me, true);
    until("the lock", || !guest.store.may_edit());
    guest.session.stop_and_wait();
    host.stop();
}

/// A wire between a participant and the host that can be cut.
struct Proxy {
    port: u16,
    open: Arc<Mutex<Vec<TcpStream>>>,
}

impl Proxy {
    fn to(host: u16) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let open: Arc<Mutex<Vec<TcpStream>>> = Arc::default();
        let held = open.clone();
        std::thread::spawn(move || {
            for near in listener.incoming().flatten() {
                let Ok(far) = TcpStream::connect(("127.0.0.1", host)) else {
                    continue;
                };
                for (from, to) in [(&near, &far), (&far, &near)] {
                    let (mut from, mut to) = (from.try_clone().unwrap(), to.try_clone().unwrap());
                    std::thread::spawn(move || {
                        let _ = std::io::copy(&mut from, &mut to);
                        let _ = to.shutdown(Shutdown::Both);
                    });
                }
                held.lock().unwrap().extend([near, far]);
            }
        });
        Self { port, open }
    }

    fn cut(&self) {
        for stream in self.open.lock().unwrap().drain(..) {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

#[test]
fn what_the_host_chose_for_a_participant_stays_through_a_reconnect() {
    let host_dir = project(&[("a.txt", b"one")]);
    let guest_dir = project(&[]);
    let host = End::host(host_dir.path());
    let proxy = Proxy::to(host.port());
    let guest = End::join(
        guest_dir.path(),
        proxy.port,
        Some(SyncMode::AuthorityLaw),
        "Bob",
    );
    guest.ready();
    let me = guest.session.status().me;
    host.session.set_view_only(me, true);
    until("the lock", || !guest.store.may_edit());

    proxy.cut();
    until("the guest to notice", || {
        guest.session.status().link == LinkState::Reconnecting
    });
    until("the guest to reconnect", || {
        guest.session.status().link == LinkState::Connected && guest.phase() == SessionPhase::Ready
    });
    assert_eq!(guest.session.status().me, me);
    assert!(guest.store.is_view_only() && !guest.store.may_edit());
    assert!(!host.session.status().newcomers_view_only);
    host.save("a.txt", b"two");
    guest.sees("a.txt", b"two");
    guest.stop();
    host.stop();
}

#[test]
fn everyone_sees_how_each_participants_connection_is_doing() {
    let host_dir = project(&[]);
    let (b_dir, c_dir) = (project(&[]), project(&[]));
    let host = End::host(host_dir.path());
    let join = |dir: &TempDir, name| {
        let mode = Some(SyncMode::AuthorityLaw);
        let end = End::join(dir.path(), host.port(), mode, name);
        end.ready();
        end
    };
    let (b, c) = (join(&b_dir, "Bea"), join(&c_dir, "Cy"));
    let measured = |end: &End, name: &str| {
        let people = end.session.people();
        let person = people.iter().find(|p| p.name == name);
        person.is_some_and(|p| p.connection() == Connection::Good)
    };
    until("everyone to see the others' lag", || {
        [&host, &b, &c]
            .iter()
            .all(|end| measured(end, "Bea") && measured(end, "Cy"))
    });
    let people = b.session.people();
    let row = people.iter().find(|p| p.id == 0).expect("the host");
    assert_eq!(row.connection(), Connection::Unmeasured, "{row:?}");
    b.stop();
    c.stop();
    host.stop();
}
