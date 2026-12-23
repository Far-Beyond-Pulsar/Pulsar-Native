//! [`StoreBackend`] against the real sync engine: a host and a guest
//! [`Replica`] over temporary folders, their messages carried in memory.

use std::path::Path;

use engine_fs::sync::wire::Message;
use engine_fs::sync::{set_mode, Options, Replica, SyncMode};
use engine_fs::sync_plan::Action;
use engine_fs::virtual_fs;
use tempfile::TempDir;

use super::*;
use crate::utils::summary::Summary;

const HOST: u32 = 0;
const GUEST: u32 = 1;

fn project(files: &[(&str, &str)]) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (path, text) in files {
        virtual_fs::write_file(&dir.path().join(path), text.as_bytes()).unwrap();
    }
    dir
}

fn text(root: &Path, path: &str) -> String {
    virtual_fs::read_to_string(&root.join(path)).unwrap()
}

fn now() -> u64 {
    crate::utils::format::now_ms()
}

/// Runs both replicas on a thread, as the session's transport task will.
struct Session {
    store: Arc<SyncStatusStore>,
    host: TempDir,
    guest: TempDir,
    /// Lose the file contents on the way, so a transfer cannot finish.
    stall: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    driver: Option<std::thread::JoinHandle<()>>,
}

impl Session {
    fn start(host: TempDir, guest: TempDir) -> Self {
        let store = Arc::new(SyncStatusStore::default());
        let stall = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let spec = editor_task_queue::ThreadSpec::new(
            "Session sync test transport",
            editor_task_queue::ThreadRole::Other,
        )
        .owner("ui_session_sync tests");
        let driver = editor_task_queue::spawn_named(spec, {
            let (store, stall, stop) = (store.clone(), stall.clone(), stop.clone());
            let (host, guest) = (host.path().to_path_buf(), guest.path().to_path_buf());
            move || {
                let options = || Options {
                    rescan_ms: 0,
                    retry_ms: 100,
                    ..Options::default()
                };
                let host_store = Arc::new(SyncStatusStore::default());
                let mut a = Replica::open(&host, true, host_store, options(), now()).unwrap();
                let mut b = Replica::open(&guest, false, store, options(), now()).unwrap();
                a.connect(GUEST, false, now());
                b.connect(HOST, true, now());
                while !stop.load(Ordering::Acquire) {
                    for (_, bytes) in a.poll(now()) {
                        let data = matches!(Message::decode(&bytes), Ok(Message::Data { .. }));
                        if !(data && stall.load(Ordering::Acquire)) {
                            b.receive(HOST, &bytes, now()).unwrap();
                        }
                    }
                    for (_, bytes) in b.poll(now()) {
                        a.receive(GUEST, &bytes, now()).unwrap();
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
        });
        Self {
            store,
            host,
            guest,
            stall,
            stop,
            driver: Some(driver),
        }
    }

    fn backend(&self) -> StoreBackend {
        // The guest's replica may not have opened yet.
        let started = Instant::now();
        while !self.store.is_active() {
            assert!(
                started.elapsed() < Duration::from_secs(20),
                "the replica never opened"
            );
            std::thread::sleep(Duration::from_millis(5));
        }
        StoreBackend::new(
            self.store.clone(),
            SessionIdentity::default(),
            self.guest.path().into(),
            || {},
        )
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let joined = self.driver.take().map(|d| d.join());
        if !std::thread::panicking() {
            assert!(
                matches!(joined, Some(Ok(()))),
                "the transport thread panicked"
            );
        }
    }
}

fn unchosen() -> Session {
    let guest = project(&[("a.txt", "from the guest\n"), ("mine.txt", "only here\n")]);
    Session::start(
        project(&[
            ("a.txt", "from the host\n"),
            ("new.txt", "only on the host\n"),
            // Too large to travel inside its announcement.
            ("big.txt", &"x".repeat(1 << 20)),
        ]),
        guest,
    )
}

fn differing_in(mode: SyncMode) -> Session {
    let session = unchosen();
    set_mode(session.guest.path(), mode).unwrap();
    session
}

fn differing() -> Session {
    differing_in(SyncMode::Merge)
}

#[test]
fn authority_is_law_needs_no_review() {
    let session = differing_in(SyncMode::AuthorityLaw);
    let backend = session.backend();
    assert_eq!(backend.mode(), Some(SyncMode::AuthorityLaw));
    let mut plan = SyncPlan::default();
    let done = loop {
        match backend
            .apply(plan, Vec::new(), &|_| {}, &AtomicBool::new(false))
            .unwrap()
        {
            Applied::Replan(next) => plan = next,
            done => break done,
        }
    };
    assert!(matches!(done, Applied::Done));
    assert!(session.store.may_edit());
    assert_eq!(text(session.guest.path(), "a.txt"), "from the host\n");
    assert!(!virtual_fs::is_file(&session.guest.path().join("mine.txt")));
}

fn take_theirs(plan: &SyncPlan) -> Vec<(String, Choice)> {
    plan.conflicts()
        .map(|s| (s.path.clone(), Choice::Theirs))
        .collect()
}

fn accept(backend: &StoreBackend, plan: SyncPlan, cancel: &AtomicBool) -> Result<Applied, String> {
    let choices = take_theirs(&plan);
    backend.apply(plan, choices, &|_| {}, cancel)
}

#[test]
fn a_join_shows_both_sides_and_syncs() {
    let session = differing();
    let backend = session.backend();
    let plan = backend.plan().unwrap();
    assert_eq!(plan.conflicts().count(), 1);
    assert!(!session.store.may_edit());
    assert_eq!(
        backend.read("a.txt", Side::Theirs).unwrap().unwrap(),
        b"from the host\n"
    );
    assert_eq!(
        backend.read("a.txt", Side::Mine).unwrap().unwrap(),
        b"from the guest\n"
    );

    let done = accept(&backend, plan, &AtomicBool::new(false)).unwrap();
    assert!(matches!(done, Applied::Done), "{done:?}");
    assert!(session.store.may_edit());
    assert_eq!(text(session.guest.path(), "a.txt"), "from the host\n");
    assert_eq!(text(session.guest.path(), "new.txt"), "only on the host\n");
    assert_eq!(text(session.host.path(), "a.txt"), "from the host\n");
}

#[test]
fn a_file_changed_before_the_accept_is_reviewed_again() {
    let session = differing();
    let backend = session.backend();
    let plan = backend.plan().unwrap();
    // Another program writes the conflicting file while the person decides.
    virtual_fs::write_file(
        &session.guest.path().join("a.txt"),
        b"changed meanwhile, longer\n",
    )
    .unwrap();
    let started = Instant::now();
    let again = accept(&backend, plan, &AtomicBool::new(false)).unwrap();
    let Applied::Replan(plan) = again else {
        panic!("expected a new review, got {again:?}");
    };
    assert!(started.elapsed() < ACCEPT_TIMEOUT / 2);
    assert!(!session.store.may_edit());
    let done = accept(&backend, plan, &AtomicBool::new(false)).unwrap();
    assert!(matches!(done, Applied::Done), "{done:?}");
    assert_eq!(text(session.guest.path(), "a.txt"), "from the host\n");
}

#[test]
fn a_stopped_sync_returns_to_review_and_can_be_accepted_again() {
    let session = differing();
    let backend = session.backend();
    let plan = backend.plan().unwrap();
    session.stall.store(true, Ordering::Release);
    let cancel = AtomicBool::new(false);
    let stopped = std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(500));
            cancel.store(true, Ordering::Release);
        });
        accept(&backend, plan, &cancel).unwrap()
    });
    let Applied::Replan(plan) = stopped else {
        panic!("expected a new review, got {stopped:?}");
    };
    assert!(!session.store.may_edit());
    assert!(plan.steps.iter().any(|s| s.action == Action::Download));
    session.stall.store(false, Ordering::Release);
    let done = accept(&backend, plan, &AtomicBool::new(false)).unwrap();
    assert!(matches!(done, Applied::Done), "{done:?}");
    assert_eq!(text(session.guest.path(), "new.txt"), "only on the host\n");
}

#[test]
fn leaving_ends_a_wait() {
    let store = Arc::new(SyncStatusStore::default());
    store.begin(Path::new("/p"));
    let backend = StoreBackend::new(store, SessionIdentity::default(), "/p".into(), || {});
    std::thread::scope(|scope| {
        let planning = scope.spawn(|| backend.plan());
        std::thread::sleep(Duration::from_millis(150));
        assert!(!planning.is_finished());
        backend.leave();
        assert_eq!(
            planning.join().unwrap().unwrap_err(),
            "You left the session"
        );
    });
}

#[test]
fn an_unchosen_join_shows_the_damage_and_waits() {
    let session = unchosen();
    let backend = session.backend();
    assert_eq!(backend.mode(), None);
    let summary = Summary::of(&backend.plan().unwrap());
    assert_eq!((summary.replaced.files, summary.removed.files), (1, 1));
    assert_eq!(summary.added.files, 2);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(text(session.guest.path(), "a.txt"), "from the guest\n");

    backend.set_mode(SyncMode::Merge).unwrap();
    let plan = backend.plan().unwrap();
    assert_eq!(plan.conflicts().count(), 1, "{plan:?}");
    assert!(!session.store.may_edit());
}
