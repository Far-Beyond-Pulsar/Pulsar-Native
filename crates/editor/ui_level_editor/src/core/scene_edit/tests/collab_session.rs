//! A level open in a project session is shared without anyone asking: two
//! editors, two real sessions on two folders, driven as the panel drives them.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use engine_backend::scene::ObjectType;
use engine_fs::sync_status::SyncStatusStore;
use project_session::{Config, Session, SyncMode, Via};

use super::super::{objects, SceneObjectData};
use crate::core::collab::session::drive;
use crate::state::LevelEditorState;

fn start(root: &Path, port: Option<u16>) -> Arc<Session> {
    let config = Config {
        root: root.to_path_buf(),
        via: Via::Direct {
            port: 0,
            address: port.map(|p| format!("127.0.0.1:{p}")).unwrap_or_default(),
        },
        token: "tok".into(),
        name: if port.is_some() { "Bea" } else { "Ann" }.into(),
        color: 0x3E63DD,
        mode: port.map(|_| SyncMode::AuthorityLaw),
        store: Arc::new(SyncStatusStore::default()),
    };
    match port {
        None => Session::host(config).unwrap(),
        Some(_) => Session::join(config).unwrap(),
    }
}

struct Editor {
    state: LevelEditorState,
    session: Arc<Session>,
    root: tempfile::TempDir,
}

impl Editor {
    fn new(port: Option<u16>) -> Self {
        let root = tempfile::tempdir().unwrap();
        for level in ["a.level", "b.level"] {
            std::fs::create_dir_all(root.path().join("levels")).unwrap();
            if port.is_none() {
                std::fs::write(root.path().join("levels").join(level), b"{}").unwrap();
            }
        }
        let session = start(root.path(), port);
        Self {
            state: LevelEditorState::new(),
            session,
            root,
        }
    }

    fn open(&mut self, level: &str) {
        let path = self.root.path().join("levels").join(level);
        self.state.scene.set_current_scene(Some(path), false);
    }

    fn tick(&mut self) {
        drive(&mut self.state, Some(self.session.clone()));
        let selection = self.state.scene.selected_objects();
        self.state.scene.pump_collab(&selection);
    }

    fn live(&self) -> bool {
        self.state
            .scene
            .collab
            .as_ref()
            .is_some_and(|c| c.lock().is_live())
    }

    fn names(&self) -> Vec<String> {
        self.state.scene.live_scene().with_world(|w| {
            objects::get_all_objects(w)
                .into_iter()
                .map(|o| o.name)
                .collect()
        })
    }

    fn add(&mut self, name: &str) {
        let object = SceneObjectData {
            id: String::new(),
            name: name.to_string(),
            object_type: ObjectType::Empty,
            transform: Default::default(),
            visible: true,
            locked: false,
            parent: None,
            children: Vec::new(),
            scene_path: String::new(),
            props: Default::default(),
            component_instances: None,
        };
        self.state.scene.live_scene().with_world_mut(|w| {
            objects::add_object(w, object, None);
        });
    }
}

#[track_caller]
fn until(what: &str, a: &mut Editor, b: &mut Editor, done: impl Fn(&Editor, &Editor) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        a.tick();
        b.tick();
        if done(a, b) {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn an_open_level_is_shared_by_itself_and_switching_levels_keeps_working() {
    let mut host = Editor::new(None);
    let port = loop {
        if let Some(port) = host.session.status().endpoint.strip_prefix("port ") {
            break port.parse().unwrap();
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let mut guest = Editor::new(Some(port));
    let store = guest.session.store().clone();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !store.may_edit() || !host.session.status().sync_open {
        assert!(Instant::now() < deadline, "the copy never synced");
        std::thread::sleep(Duration::from_millis(10));
    }

    host.open("a.level");
    guest.open("a.level");
    until("both to share the level", &mut host, &mut guest, |h, g| {
        h.live() && g.live()
    });
    host.add("from the host");
    until("the guest to see it", &mut host, &mut guest, |_, g| {
        g.names().contains(&"from the host".to_string())
    });
    guest.add("from the guest");
    until("the host to see it", &mut host, &mut guest, |h, _| {
        h.names().contains(&"from the guest".to_string())
    });

    // Another level: its own session, without leaving the project session.
    host.open("b.level");
    guest.open("b.level");
    until("the second level", &mut host, &mut guest, |h, g| {
        h.live() && g.live()
    });
    guest.add("on b");
    until(
        "the host to see the edit on b",
        &mut host,
        &mut guest,
        |h, _| h.names().contains(&"on b".to_string()),
    );

    // The holder closes the level: the other takes it over and keeps editing.
    host.state.scene.set_current_scene(None, false);
    until("the guest to take over", &mut host, &mut guest, |h, g| {
        h.state.scene.collab.is_none()
            && g.live()
            && g.state
                .scene
                .collab
                .as_ref()
                .is_some_and(|c| c.lock().is_host())
    });

    host.session.stop_and_wait();
    guest.session.stop_and_wait();
}

#[test]
fn driving_the_session_does_not_read_the_disk_on_the_ui_thread() {
    std::thread::spawn(|| {
        let _ui = editor_task_queue::register_current_thread(editor_task_queue::ThreadSpec::new(
            "drive-ui",
            editor_task_queue::ThreadRole::Main,
        ));
        let mut state = LevelEditorState::new();
        state
            .scene
            .set_current_scene(Some("levels/a.level".into()), false);
        drive(&mut state, None);
        assert!(editor_task_queue::blocking_snapshots()
            .iter()
            .all(|site| !site.location.file().ends_with("session.rs")));
    })
    .join()
    .unwrap();
}
