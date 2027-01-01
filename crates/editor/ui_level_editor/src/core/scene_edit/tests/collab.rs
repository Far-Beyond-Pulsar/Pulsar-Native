//! Shared editing over real SceneDB worlds: two editors, one level.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use collab::host::ConnId;
use collab::Lane;
use engine_backend::scene::{new_scene, ObjectType, SceneWorldExt};
use engine_fs::sync_status::SyncStatusStore;
use installed_plugins::lights_plugin::lights_component::LightComponent;
use parking_lot::RwLock;
use serde_json::{json, Value};

use super::super::collab::{write_planned, LiveScene};
use super::super::{components, objects, SceneObjectData};
use crate::core::collab::{capture_ids, ClientWire, HostWire, LevelCollab, Pump};

type Q = Arc<Mutex<VecDeque<Vec<u8>>>>;

struct MemClient {
    to_host: Q,
    from_host: Q,
}
struct MemHost {
    to_host: Q,
    from_host: Q,
    fresh: bool,
}

impl ClientWire for MemClient {
    fn send(&mut self, _: Lane, bytes: &[u8]) {
        self.to_host.lock().unwrap().push_back(bytes.to_vec());
    }
    fn recv(&mut self, out: &mut Vec<Vec<u8>>) {
        out.extend(self.from_host.lock().unwrap().drain(..));
    }
    fn is_open(&self) -> bool {
        true
    }
}
impl HostWire for MemHost {
    fn accept(&mut self) -> Vec<ConnId> {
        if std::mem::take(&mut self.fresh) {
            vec![1]
        } else {
            vec![]
        }
    }
    fn recv(&mut self, _: ConnId, out: &mut Vec<Vec<u8>>) {
        out.extend(self.to_host.lock().unwrap().drain(..));
    }
    fn send(&mut self, _: ConnId, _: Lane, bytes: &[u8]) {
        self.from_host.lock().unwrap().push_back(bytes.to_vec());
    }
    fn closed(&mut self) -> Vec<ConnId> {
        vec![]
    }
    fn kick(&mut self, _: ConnId) {}
}

fn live() -> LiveScene {
    LiveScene::new(Arc::new(RwLock::new(new_scene())))
}

fn object(name: &str, parent: Option<&str>) -> SceneObjectData {
    SceneObjectData {
        id: String::new(),
        name: name.to_string(),
        object_type: ObjectType::Empty,
        transform: Default::default(),
        visible: true,
        locked: false,
        parent: parent.map(str::to_string),
        children: Vec::new(),
        scene_path: String::new(),
        props: Default::default(),
        component_instances: None,
    }
}

struct Pair {
    host_scene: LiveScene,
    guest_scene: LiveScene,
    host: LevelCollab,
    guest: LevelCollab,
}

fn pair(populate: impl FnOnce(&mut pulsar_scenedb::World)) -> Pair {
    let verbose = std::env::var("COLLAB_DEBUG").is_ok();
    let host_scene = live();
    host_scene.with_world_mut(populate);
    let guest_scene = live();
    let (a, b): (Q, Q) = Default::default();
    let host = LevelCollab::host(
        host_scene.clone(),
        "maps/a.level",
        "tok",
        Box::new(MemHost {
            to_host: a.clone(),
            from_host: b.clone(),
            fresh: true,
        }),
    );
    let guest = LevelCollab::join(
        guest_scene.clone(),
        "maps/a.level",
        "guest",
        "tok",
        Box::new(MemClient {
            to_host: a,
            from_host: b,
        }),
    );
    let mut p = Pair {
        host_scene,
        guest_scene,
        host,
        guest,
    };
    if verbose {
        for round in 0..6 {
            p.host.pump();
            p.guest.pump();
            eprintln!(
                "round {round}: {}\n          {}",
                p.host.debug_state(),
                p.guest.debug_state()
            );
        }
    }
    p.settle();
    p
}

impl Pair {
    fn settle(&mut self) -> Vec<Pump> {
        let mut pumps = Vec::new();
        for _ in 0..60 {
            pumps.push(self.host.pump());
            let g = self.guest.pump();
            if let Some(e) = &g.error {
                eprintln!("guest: {e}");
            }
            pumps.push(g);
        }
        pumps
    }

    /// Run `edit` on the guest's world as the editor would, recording it.
    fn guest_edit(&mut self, ids: &[&str], edit: impl FnOnce(&mut pulsar_scenedb::World)) {
        let ids: Vec<String> = ids.iter().map(|s| s.to_string()).collect();
        let before = self.guest_scene.with_world(|w| capture_ids(w, &ids));
        self.guest_scene.with_world_mut(edit);
        let after = self.guest_scene.with_world(|w| capture_ids(w, &ids));
        self.guest.record(&before, &after).expect("recorded");
    }

    fn host_edit(&mut self, ids: &[&str], edit: impl FnOnce(&mut pulsar_scenedb::World)) {
        let ids: Vec<String> = ids.iter().map(|s| s.to_string()).collect();
        let before = self.host_scene.with_world(|w| capture_ids(w, &ids));
        self.host_scene.with_world_mut(edit);
        let after = self.host_scene.with_world(|w| capture_ids(w, &ids));
        self.host.record(&before, &after).expect("recorded");
    }

    fn assert_same(&self) {
        let ids = |s: &LiveScene| {
            use engine_collaboration::SceneBackend;
            let mut v = s.ids();
            v.sort();
            v
        };
        let (a, b) = (ids(&self.host_scene), ids(&self.guest_scene));
        assert_eq!(a, b, "the same objects");
        for id in &a {
            use engine_collaboration::SceneBackend;
            assert_eq!(
                self.host_scene.read(id),
                self.guest_scene.read(id),
                "object {id}"
            );
        }
    }
}

fn node(s: &LiveScene, id: &str) -> Value {
    use engine_collaboration::SceneBackend;
    s.read(id).unwrap_or(Value::Null)
}

#[test]
fn a_guest_joins_and_receives_the_level_with_its_components() {
    let mut id = String::new();
    let p = pair(|w| {
        let root = objects::add_object(w, object("root", None), None);
        id = objects::add_object(w, object("lamp", Some(&root)), Some(root.clone()));
        components::add_component(
            w,
            &id,
            "LightComponent".into(),
            serde_json::to_value(LightComponent::default()).unwrap(),
        );
    });
    assert!(p.guest.is_live());
    assert_eq!(node(&p.guest_scene, &id)["name"], json!("lamp"));
    assert_eq!(
        node(&p.guest_scene, &id)["components"][0]["class_name"],
        json!("LightComponent")
    );
    p.assert_same();
}

#[test]
fn edits_flow_both_ways_and_the_worlds_agree() {
    let mut id = String::new();
    let mut p = pair(|w| {
        id = objects::add_object(w, object("cube", None), None);
    });
    let i = id.clone();
    p.guest_edit(&[&id], |w| {
        objects::set_name(w, &i, "renamed by guest".into());
    });
    p.settle();
    assert_eq!(node(&p.host_scene, &id)["name"], json!("renamed by guest"));
    let i = id.clone();
    p.host_edit(&[&id], |w| {
        objects::set_transform(w, &i, Some([4.0, 5.0, 6.0]), None, None);
    });
    p.settle();
    assert_eq!(
        node(&p.guest_scene, &id)["transform"]["position"],
        json!([4.0, 5.0, 6.0])
    );
    p.assert_same();
}

#[test]
fn a_component_edit_writes_in_place_and_keeps_the_instance_entity() {
    let mut id = String::new();
    let mut p = pair(|w| {
        id = objects::add_object(w, object("lamp", None), None);
        assert!(!id.is_empty(), "the object was not added");
        components::add_component(
            w,
            &id,
            "LightComponent".into(),
            serde_json::to_value(LightComponent::default()).unwrap(),
        );
    });
    let host_instance = p
        .host_scene
        .with_world(|w| components::instance_at(w, &id, 0).unwrap());
    let i = id.clone();
    p.guest_edit(&[&id], |w| {
        let inst = components::instance_at(w, &i, 0).unwrap();
        w.get_mut::<LightComponent>(inst)
            .unwrap()
            .intensity
            .intensity = 777.0;
    });
    p.settle();
    let (now_instance, intensity) = p.host_scene.with_world(|w| {
        let inst = components::instance_at(w, &id, 0).unwrap();
        (
            inst,
            w.get::<LightComponent>(inst).unwrap().intensity.intensity,
        )
    });
    assert_eq!(intensity, 777.0);
    assert_eq!(
        now_instance, host_instance,
        "the host's component kept its entity"
    );
    p.assert_same();
}

#[test]
fn deleting_a_subtree_replicates_and_my_undo_brings_it_back() {
    let (mut root, mut kid) = (String::new(), String::new());
    let mut p = pair(|w| {
        root = objects::add_object(w, object("root", None), None);
        kid = objects::add_object(w, object("kid", Some(&root)), Some(root.clone()));
    });
    let r = root.clone();
    p.guest_edit(&[&root], |w| {
        objects::remove_object(w, &r);
    });
    p.settle();
    assert!(p
        .host_scene
        .with_world(|w| w.entity_for(&root).is_none() && w.entity_for(&kid).is_none()));
    assert!(p.guest.can_undo());
    assert!(p.guest.undo().unwrap());
    p.settle();
    assert!(
        p.host_scene
            .with_world(|w| w.entity_for(&root).is_some() && w.entity_for(&kid).is_some()),
        "back on the host"
    );
    assert!(
        p.guest_scene.with_world(|w| w.entity_for(&kid).is_some()),
        "and on the guest"
    );
    p.assert_same();
}

#[test]
fn undo_only_takes_back_my_edit_and_leaves_theirs_on_the_same_object() {
    let mut id = String::new();
    let mut p = pair(|w| {
        id = objects::add_object(w, object("cube", None), None);
    });
    let i = id.clone();
    p.guest_edit(&[&id], |w| {
        objects::set_name(w, &i, "guest name".into());
    });
    p.settle();
    let i = id.clone();
    p.host_edit(&[&id], |w| {
        objects::set_transform(w, &i, None, None, Some([2.0, 2.0, 2.0]));
    });
    p.settle();
    assert!(p.guest.undo().unwrap());
    p.settle();
    let n = node(&p.host_scene, &id);
    assert_eq!(n["name"], json!("cube"), "the guest's rename is undone");
    assert_eq!(
        n["transform"]["scale"],
        json!([2.0, 2.0, 2.0]),
        "the host's scale stays"
    );
    p.assert_same();
}

#[test]
fn the_host_can_undo_its_own_edit_too() {
    let mut id = String::new();
    let mut p = pair(|w| {
        id = objects::add_object(w, object("cube", None), None);
    });
    let i = id.clone();
    p.host_edit(&[&id], |w| {
        objects::set_name(w, &i, "host name".into());
    });
    p.settle();
    assert_eq!(node(&p.guest_scene, &id)["name"], json!("host name"));
    assert!(p.host.can_undo());
    assert!(p.host.undo().unwrap());
    p.settle();
    assert_eq!(node(&p.guest_scene, &id)["name"], json!("cube"));
    assert!(p.host.can_redo());
    assert!(p.host.redo().unwrap());
    p.settle();
    assert_eq!(node(&p.guest_scene, &id)["name"], json!("host name"));
    p.assert_same();
}

#[test]
fn simultaneous_edits_to_different_fields_both_land() {
    let mut id = String::new();
    let mut p = pair(|w| {
        id = objects::add_object(w, object("cube", None), None);
    });
    let i = id.clone();
    p.guest_edit(&[&id], |w| {
        objects::set_name(w, &i, "n".into());
    });
    let i = id.clone();
    p.host_edit(&[&id], |w| {
        objects::set_visible(w, &i, false);
    });
    p.settle();
    for s in [&p.host_scene, &p.guest_scene] {
        let n = node(s, &id);
        assert_eq!(n["name"], json!("n"));
        assert_eq!(n["visible"], json!(false));
    }
    p.assert_same();
}

#[test]
fn an_object_a_guest_creates_gets_an_id_in_its_own_namespace() {
    let mut p = pair(|_| {});
    let who = p.guest.participant().expect("joined");
    let mut made = String::new();
    p.guest_edit(&[], |w| {
        made = objects::add_object(w, object("mine", None), None);
    });
    // The new id is only known after the add: record it now.
    let before = Default::default();
    let after = p
        .guest_scene
        .with_world(|w| capture_ids(w, &[made.clone()]));
    p.guest.record(&before, &after).expect("recorded");
    p.settle();
    assert!(made.starts_with(&format!("u{who}-")), "{made}");
    assert!(p.host_scene.with_world(|w| w.entity_for(&made).is_some()));
    p.assert_same();
}

#[test]
fn tcp_carries_a_session() {
    let mut id = String::new();
    let host_scene = live();
    host_scene.with_world_mut(|w| id = objects::add_object(w, object("over tcp", None), None));
    let wire = crate::core::collab::listen_tcp("127.0.0.1:0", 4).unwrap();
    let addr = wire.local_addr().unwrap().to_string();
    let mut host = LevelCollab::host(host_scene.clone(), "maps/a.level", "secret", Box::new(wire));
    let guest_scene = live();
    let cw = crate::core::collab::connect_tcp(&addr, std::time::Duration::from_secs(2)).unwrap();
    let mut guest = LevelCollab::join(
        guest_scene.clone(),
        "maps/a.level",
        "g",
        "secret",
        Box::new(cw),
    );
    for _ in 0..400 {
        host.pump();
        guest.pump();
        if guest.is_live() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(guest.is_live());
    assert_eq!(node(&guest_scene, &id)["name"], json!("over tcp"));
    // A wrong token never joins.
    let cw = crate::core::collab::connect_tcp(&addr, std::time::Duration::from_secs(2)).unwrap();
    let stranger_scene = live();
    let mut stranger = LevelCollab::join(
        stranger_scene.clone(),
        "maps/a.level",
        "x",
        "wrong",
        Box::new(cw),
    );
    for _ in 0..100 {
        host.pump();
        stranger.pump();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(!stranger.is_live());
    assert!(stranger_scene.with_world(|w| w.entity_for(&id).is_none()));
}

#[test]
fn an_edit_nobody_recorded_is_found_from_the_journals_and_shared() {
    let mut id = String::new();
    let mut p = pair(|w| {
        id = objects::add_object(w, object("cube", None), None);
    });
    // The host changes its world without telling the session (a tool that
    // writes the world directly): the net thread finds it, no digest involved.
    let i = id.clone();
    p.host_scene.with_world_mut(|w| {
        objects::set_name(w, &i, "sneaky".into());
    });
    assert_eq!(node(&p.guest_scene, &id)["name"], json!("cube"));
    for _ in 0..30 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        p.settle();
    }
    assert_eq!(
        node(&p.guest_scene, &id)["name"],
        json!("sneaky"),
        "the guest caught up"
    );
    p.assert_same();
}

#[test]
fn a_recorded_edit_is_not_detected_a_second_time() {
    let mut id = String::new();
    let mut p = pair(|w| {
        id = objects::add_object(w, object("cube", None), None);
    });
    let i = id.clone();
    p.host_edit(&[&id], |w| {
        objects::set_name(w, &i, "known".into());
    });
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        p.settle();
    }
    assert_eq!(
        p.host.net_stats().detected_edits,
        0,
        "the edit was recorded: the watcher has nothing to add"
    );
    assert_eq!(node(&p.guest_scene, &id)["name"], json!("known"));
}

#[test]
fn everyone_sees_everyone_elses_selection() {
    let mut id = String::new();
    let mut p = pair(|w| {
        id = objects::add_object(w, object("cube", None), None);
    });
    p.guest.set_selection(&[id.clone()]);
    p.host.set_selection(&[id.clone()]);
    // Presence is rate limited by the clock: let it run past the gap.
    std::thread::sleep(std::time::Duration::from_millis(400));
    p.settle();
    let host_sees = p.host.selected_by(&id);
    let guest_sees = p.guest.selected_by(&id);
    assert_eq!(host_sees.len(), 1, "the host sees the guest: {host_sees:?}");
    assert_eq!(
        guest_sees.len(),
        1,
        "the guest sees the host: {guest_sees:?}"
    );
    assert_ne!(host_sees[0].1, guest_sees[0].1, "different colors");
    p.guest.set_selection(&[]);
    std::thread::sleep(std::time::Duration::from_millis(400));
    p.settle();
    assert!(p.host.selected_by(&id).is_empty());
}

// ---- edits nobody recorded: found by the net thread from the journals ----------

/// Pump both editors on the real clock for `ms`.
fn run_for(p: &mut Pair, ms: u64) {
    let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
    while std::time::Instant::now() < end {
        p.host.pump();
        p.guest.pump();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

#[test]
fn a_guests_direct_edit_reaches_the_host_and_adds_no_undo_step() {
    let mut id = String::new();
    let mut p = pair(|w| {
        id = objects::add_object(w, object("cube", None), None);
    });
    // A property editor writes the guest's world without telling the session.
    let i = id.clone();
    p.guest_scene.with_world_mut(|w| {
        objects::set_name(w, &i, "typed in a panel".into());
    });
    run_for(&mut p, 400);
    assert_eq!(
        node(&p.host_scene, &id)["name"],
        json!("typed in a panel"),
        "the host got the guest's direct edit"
    );
    p.assert_same();
    assert!(
        !p.guest.can_undo(),
        "a write nobody described is shared, but it is not a step"
    );
    assert!(p.guest.net_stats().detected_edits >= 1);
}

#[test]
fn a_hosts_direct_edit_reaches_the_guest_without_waiting_for_a_digest() {
    let mut id = String::new();
    let mut p = pair(|w| {
        id = objects::add_object(w, object("cube", None), None);
    });
    let i = id.clone();
    p.host_scene.with_world_mut(|w| {
        objects::set_name(w, &i, "direct".into());
    });
    run_for(&mut p, 400);
    assert_eq!(node(&p.guest_scene, &id)["name"], json!("direct"));
    assert!(!p.host.can_undo(), "shared, but not a step of its own");
    p.assert_same();
}

#[test]
fn an_object_created_or_removed_directly_is_found_too() {
    let mut keep = String::new();
    let mut p = pair(|w| {
        keep = objects::add_object(w, object("keep", None), None);
    });
    let mut made = String::new();
    p.guest_scene
        .with_world_mut(|w| made = objects::add_object(w, object("made in a tool", None), None));
    run_for(&mut p, 500);
    assert_eq!(
        node(&p.host_scene, &made)["name"],
        json!("made in a tool"),
        "a created object reaches the host"
    );
    let m = made.clone();
    p.host_scene.with_world_mut(|w| {
        objects::remove_object(w, &m);
    });
    run_for(&mut p, 500);
    assert!(
        p.guest_scene.with_world(|w| w.entity_for(&made).is_none()),
        "a removed object leaves the guest"
    );
    assert!(p.guest_scene.with_world(|w| w.entity_for(&keep).is_some()));
    p.assert_same();
}

#[test]
fn a_guests_transform_edit_reaches_the_host_over_time() {
    let mut id = String::new();
    let mut p = pair(|w| {
        id = objects::add_object(w, object("cube", None), None);
    });
    let i = id.clone();
    p.guest_edit(&[&id], |w| {
        objects::set_transform(w, &i, Some([1.0, 0.0, 0.0]), None, None);
    });
    // A transform streams: it may wait a few tens of milliseconds, then goes.
    for _ in 0..20 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        p.settle();
    }
    assert_eq!(
        node(&p.host_scene, &id)["transform"]["position"],
        json!([1.0, 0.0, 0.0]),
        "the host got the guest's move"
    );
    p.assert_same();
}

#[test]
fn a_drag_streams_while_it_moves_and_ends_as_one_undo_step() {
    let mut id = String::new();
    let mut p = pair(|w| {
        id = objects::add_object(w, object("cube", None), None);
    });
    let (hs, gs) = (p.host_scene.clone(), p.guest_scene.clone());
    let start = [0.0, 0.0, 0.0];
    // The viewport moves the object frame by frame, telling nobody.
    for x in [1.0, 2.0, 3.0] {
        let i = id.clone();
        gs.with_world_mut(|w| {
            objects::set_transform(w, &i, Some([x, 0.0, 0.0]), None, None);
        });
        run_for(&mut p, 500);
        assert_eq!(
            node(&hs, &id)["transform"]["position"],
            json!([x, 0.0, 0.0]),
            "the host watches the drag"
        );
    }
    assert!(!p.guest.can_undo(), "the frames are not steps");
    // The drop: one recorded edit from where the drag began to where it ended.
    {
        let i = id.clone();
        gs.with_world_mut(|w| {
            objects::set_transform(w, &i, Some(start), None, None);
        });
    }
    let before = gs.with_world(|w| capture_ids(w, &[id.clone()]));
    {
        let i = id.clone();
        gs.with_world_mut(|w| {
            objects::set_transform(w, &i, Some([3.0, 0.0, 0.0]), None, None);
        });
    }
    let after = gs.with_world(|w| capture_ids(w, &[id.clone()]));
    p.guest.record(&before, &after).expect("recorded");
    assert!(p.guest.can_undo());
    assert!(p.guest.undo().unwrap());
    run_for(&mut p, 500);
    assert_eq!(
        node(&hs, &id)["transform"]["position"],
        json!(start),
        "one undo takes the whole drag back"
    );
    assert!(!p.guest.can_undo(), "and it was one step");
}

#[test]
fn cameras_and_text_carets_are_seen_by_the_others_in_the_senders_color() {
    let mut id = String::new();
    let mut p = pair(|w| {
        id = objects::add_object(w, object("cube", None), None);
    });
    p.guest.set_view([1.0, 2.0, 3.0], 0.5, -0.25);
    p.guest.set_caret(Some((&id, "name", 3)));
    std::thread::sleep(std::time::Duration::from_millis(400));
    p.settle();
    let seen = p.host.views();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert_eq!(seen[0].2, [1.0, 2.0, 3.0]);
    assert_eq!(seen[0].3, [0.5, -0.25]);
    let carets = p.host.carets_in(&id, "name");
    assert_eq!(carets.len(), 1, "{carets:?}");
    assert_eq!(carets[0].1, 3);
    assert_eq!(carets[0].0, seen[0].1, "the caret has its owner's color");
    assert!(p.host.carets_in(&id, "other field").is_empty());
    p.host.set_view([4.0, 5.0, 6.0], 0.0, 0.0);
    std::thread::sleep(std::time::Duration::from_millis(400));
    p.settle();
    let back = p.guest.views();
    assert_eq!(back.len(), 1, "{back:?}");
    assert_ne!(back[0].1, seen[0].1, "each has their own color");
}

/// Somebody else selecting an object or moving their caret redraws no window:
/// only the level editor and the text fields that show carets.
#[test]
fn another_persons_selection_and_caret_redraw_no_window() {
    let mut id = String::new();
    let mut p = pair(|w| {
        id = objects::add_object(w, object("cube", None), None);
    });
    p.settle();
    p.guest.set_caret(Some((&id, "name", 3)));
    std::thread::sleep(std::time::Duration::from_millis(400));
    let seen: Vec<Pump> = p
        .settle()
        .into_iter()
        .filter(|pump| pump.presence_changed)
        .collect();
    assert!(!seen.is_empty(), "the caret never arrived");
    for pump in seen {
        let redraw = pump.redraw();
        assert!(
            redraw.editor && redraw.text_fields && !redraw.everything,
            "{pump:?}"
        );
    }
}

// ---- a drag, streamed and interpolated ------------------------------------------
//
// Time is stepped by hand (2 ms resolution): the sender's viewport writes the
// world every 16 ms (a 60 fps drag) at a constant 10 m/s, both editors step
// every `pump_every` ms on the injected clock.

const SPEED_PER_MS: f64 = 0.01;

fn read_x(s: &LiveScene, id: &str) -> f64 {
    s.with_world(|w| {
        objects::get_object(w, id)
            .map(|o| o.transform.position[0])
            .unwrap_or(f64::NAN)
    })
}

fn write_x(s: &LiveScene, id: &str, x: f64) {
    s.with_world_mut(|w| {
        objects::set_transform(w, id, Some([x, 0.0, 0.0]), None, None);
    });
}

fn at(p: &mut Pair, t: u64) {
    p.host.set_clock(Some(t));
    p.guest.set_clock(Some(t));
}

struct Drag {
    /// `(time, sender x, receiver x)` at every 16 ms frame.
    frames: Vec<(u64, f64, f64)>,
    t0: u64,
    moving_until: u64,
}

/// Move `id` on the sender for `ms` and watch it on the receiver.
fn drag(p: &mut Pair, host_sends: bool, id: &str, t0: u64, ms: u64, pump_every: u64) -> Drag {
    let (ss, rs) = if host_sends {
        (p.host_scene.clone(), p.guest_scene.clone())
    } else {
        (p.guest_scene.clone(), p.host_scene.clone())
    };
    let start_x = read_x(&ss, id);
    let mut frames = Vec::new();
    let mut t = t0;
    let end = t0 + ms + 500;
    while t <= end {
        at(p, t);
        if t.is_multiple_of(16) && t <= t0 + ms {
            write_x(&ss, id, start_x + SPEED_PER_MS * (t - t0) as f64);
        }
        if t.is_multiple_of(pump_every) {
            p.host.pump();
            p.guest.pump();
        }
        if t.is_multiple_of(16) {
            frames.push((t, read_x(&ss, id), read_x(&rs, id)));
        }
        t += 2;
    }
    Drag {
        frames,
        t0,
        moving_until: t0 + ms,
    }
}

#[derive(Debug)]
struct Look {
    first_move_ms: u64,
    mean_lag_ms: f64,
    max_step: f64,
    mean_step: f64,
    stalls: usize,
    monotone: bool,
}

impl Look {
    /// The receiver's pose each frame while the sender was moving, after it had time to start.
    fn of(d: &Drag, start_x: f64) -> Look {
        let first_move_ms = d
            .frames
            .iter()
            .find(|f| f.2 > start_x + 1e-9)
            .map_or(u64::MAX, |f| f.0 - d.t0);
        let window: Vec<&(u64, f64, f64)> = d
            .frames
            .iter()
            .filter(|f| f.0 >= d.t0 + 300 && f.0 <= d.moving_until)
            .collect();
        let steps: Vec<f64> = window.windows(2).map(|w| w[1].2 - w[0].2).collect();
        let lags: Vec<f64> = window
            .iter()
            .map(|f| f.0 as f64 - (d.t0 as f64 + (f.2 - start_x) / SPEED_PER_MS))
            .collect();
        Look {
            first_move_ms,
            mean_lag_ms: lags.iter().sum::<f64>() / lags.len().max(1) as f64,
            max_step: steps.iter().cloned().fold(0.0, f64::max),
            mean_step: steps.iter().sum::<f64>() / steps.len().max(1) as f64,
            stalls: steps.iter().filter(|s| s.abs() < 1e-9).count(),
            monotone: steps.iter().all(|s| *s >= -1e-9),
        }
    }
    fn ratio(&self) -> f64 {
        self.max_step / self.mean_step.max(1e-12)
    }
}

fn dragging_pair() -> (Pair, String) {
    let mut id = String::new();
    let mut p = pair(|w| {
        id = objects::add_object(w, object("cube", None), None);
    });
    // Both editors are live and quiet before the drag starts.
    for k in 0..20 {
        at(&mut p, 5_000 + k * 8);
        p.host.pump();
        p.guest.pump();
    }
    (p, id)
}

#[test]
fn a_streamed_drag_reaches_the_other_editor_in_a_bounded_time_and_moves_smoothly() {
    let (mut p, id) = dragging_pair();
    let d = drag(&mut p, true, &id, 6_000, 1_000, 8);
    let look = Look::of(&d, 0.0);
    eprintln!(
        "streamed, host -> guest, 8 ms step: {look:?}  max/mean {:.2}",
        look.ratio()
    );
    assert!(
        look.first_move_ms <= 160,
        "the first movement shows within 160 ms, took {}",
        look.first_move_ms
    );
    assert!(look.monotone, "the object never goes backwards");
    assert_eq!(look.stalls, 0, "it moves on every frame");
    assert!(
        look.ratio() < 1.6,
        "no step bigger than 1.6x the mean: {}",
        look.ratio()
    );
    assert!(
        look.mean_lag_ms < 110.0,
        "the lag stays under 110 ms: {}",
        look.mean_lag_ms
    );
    assert_eq!(p.guest.moving(), 0, "and it settled");
    assert_eq!(
        read_x(&p.guest_scene, &id),
        read_x(&p.host_scene, &id),
        "on the exact value"
    );
    // The cost: a pose frame each 16 ms at most, and the structural path carried one commit.
    let stats = p.host.net_stats();
    assert!(
        stats.pose_frames_out <= 1_000 / 16 + 16,
        "pose frames sent: {stats:?}"
    );
    assert!(
        stats.detected_edits <= 2,
        "the drag is not one op per frame: {stats:?}"
    );
}

#[test]
fn a_streamed_drag_by_the_guest_is_just_as_smooth_on_the_host() {
    let (mut p, id) = dragging_pair();
    let d = drag(&mut p, false, &id, 6_000, 1_000, 8);
    let look = Look::of(&d, 0.0);
    eprintln!(
        "streamed, guest -> host, 8 ms step: {look:?}  max/mean {:.2}",
        look.ratio()
    );
    assert!(look.first_move_ms <= 160, "took {}", look.first_move_ms);
    assert!(look.monotone);
    assert_eq!(look.stalls, 0);
    assert!(look.ratio() < 1.6, "{}", look.ratio());
    assert_eq!(read_x(&p.guest_scene, &id), read_x(&p.host_scene, &id));
}

#[test]
fn the_world_ends_on_the_exact_value_and_the_release_is_one_undo_step() {
    let (mut p, id) = dragging_pair();
    let start = read_x(&p.host_scene, &id);
    let d = drag(&mut p, true, &id, 6_000, 600, 8);
    let end_x = d.frames.iter().map(|f| f.1).fold(f64::MIN, f64::max);
    // The release: one recorded edit from where the drag began to where it ended.
    let hs = p.host_scene.clone();
    write_x(&hs, &id, start);
    let before = hs.with_world(|w| capture_ids(w, std::slice::from_ref(&id)));
    write_x(&hs, &id, end_x);
    let after = hs.with_world(|w| capture_ids(w, std::slice::from_ref(&id)));
    assert!(!p.host.can_undo(), "the streamed frames are not steps");
    p.host.record(&before, &after).expect("recorded");
    for k in 0..60 {
        at(&mut p, 8_000 + k * 8);
        p.host.pump();
        p.guest.pump();
    }
    p.assert_same();
    assert_eq!(read_x(&p.guest_scene, &id), end_x);
    assert!(p.host.can_undo());
    assert!(p.host.undo().unwrap());
    assert!(!p.host.can_undo(), "one step took the whole drag back");
    for k in 0..60 {
        at(&mut p, 9_000 + k * 8);
        p.host.pump();
        p.guest.pump();
    }
    assert_eq!(
        read_x(&p.guest_scene, &id),
        start,
        "and the other editor is back too"
    );
    p.assert_same();
}

#[test]
fn a_local_edit_of_an_object_that_is_being_eased_in_wins() {
    let (mut p, id) = dragging_pair();
    let (hs, gs) = (p.host_scene.clone(), p.guest_scene.clone());
    // The host drags for 400 ms ...
    let mut t = 6_000;
    while t <= 6_400 {
        at(&mut p, t);
        if t % 16 == 0 {
            write_x(&hs, &id, SPEED_PER_MS * (t - 6_000) as f64);
        }
        if t % 8 == 0 {
            p.host.pump();
            p.guest.pump();
        }
        t += 2;
    }
    assert_eq!(
        p.guest.moving(),
        1,
        "the guest is still showing the last stretch"
    );
    // ... and the guest, who is still looking at it move, sets it somewhere else.
    at(&mut p, t);
    let i = id.clone();
    p.guest_edit(&[&id], |w| {
        objects::set_transform(w, &i, Some([-5.0, 0.0, 0.0]), None, None);
    });
    // The eased-in samples that are still buffered never overwrite it.
    for k in 0..80 {
        at(&mut p, 6_400 + k * 8);
        p.host.pump();
        p.guest.pump();
        assert_eq!(read_x(&gs, &id), -5.0, "the local edit holds at step {k}");
    }
    assert_eq!(p.guest.moving(), 0);
    assert_eq!(read_x(&hs, &id), -5.0, "and the host has it");
    p.assert_same();
}

#[test]
fn a_selection_of_fifty_objects_streams_as_poses_and_commits_as_one_op() {
    // Was `..._costs_one_op_per_chunk_...`, which counted streamed ops against
    // poses; drags no longer go out as ops, so the cost is stated in what is
    // sent now: pose frames (bounded by rate and by the datagram budget) and
    // one structural op for the whole selection once it rests.
    let mut ids: Vec<String> = Vec::new();
    let mut p = pair(|w| {
        for n in 0..50 {
            ids.push(objects::add_object(
                w,
                object(&format!("cube {n}"), None),
                None,
            ));
        }
    });
    let (hs, gs) = (p.host_scene.clone(), p.guest_scene.clone());
    for k in 0..4 {
        at(&mut p, 5_000 + k * 8);
        p.host.pump();
        p.guest.pump();
    }
    let started = std::time::Instant::now();
    let mut ticks = 0u32;
    for t in (6_000..7_000u64).step_by(8) {
        at(&mut p, t);
        for id in &ids {
            write_x(&hs, id, SPEED_PER_MS * (t - 6_000) as f64);
        }
        p.host.pump();
        p.guest.pump();
        ticks += 1;
    }
    let per_tick = started.elapsed().as_secs_f64() * 1000.0 / ticks as f64;
    for t in (7_000..7_800u64).step_by(8) {
        at(&mut p, t);
        p.host.pump();
        p.guest.pump();
    }
    let stats = p.host.net_stats();
    eprintln!("50 objects, 125 steps/s: {stats:?}, {per_tick:.3} ms per step (both editors, writes included)");
    assert!(
        stats.pose_frames_out <= 1_000 / 16 + 24,
        "pose frames are paced, not one per step: {stats:?}"
    );
    assert!(
        stats.pose_bytes_out / stats.pose_frames_out.max(1) <= 1_180,
        "each frame fits the datagram budget: {stats:?}"
    );
    assert!(
        stats.detected_edits <= 2,
        "the selection that came to rest is one op (50 edits): {stats:?}"
    );
    for id in &ids {
        assert_eq!(read_x(&gs, id), read_x(&hs, id));
    }
}

// ---- sibling order, direct edits that race a digest, oversize values -------------------

fn order(s: &LiveScene, parent: Option<&str>) -> Vec<String> {
    s.with_world(|w| match parent {
        Some(p) => objects::get_children(w, p),
        None => objects::get_root_objects(w)
            .into_iter()
            .map(|o| o.id)
            .collect(),
    })
}

fn folder_of_three(w: &mut pulsar_scenedb::World, ids: &mut Vec<String>) -> String {
    let p = objects::add_object(w, object("folder", None), None);
    for n in ["a", "b", "c"] {
        ids.push(objects::add_object(w, object(n, Some(&p)), Some(p.clone())));
    }
    p
}

#[test]
fn a_recorded_swap_of_siblings_reaches_the_other_editor_and_my_undo_restores_it() {
    let (mut kids, mut folder) = (Vec::new(), String::new());
    let mut p = pair(|w| folder = folder_of_three(w, &mut kids));
    let want = order(&p.host_scene, Some(&folder));
    assert_eq!(
        order(&p.guest_scene, Some(&folder)),
        want,
        "the guest joined with the host's order"
    );
    let (a, b) = (kids[0].clone(), kids[1].clone());
    let (x, y) = (a.clone(), b.clone());
    p.guest_edit(&[&a, &b], |w| {
        assert!(objects::reorder_object_siblings(w, &x, &y));
    });
    p.settle();
    let swapped = vec![kids[1].clone(), kids[0].clone(), kids[2].clone()];
    assert_eq!(order(&p.guest_scene, Some(&folder)), swapped);
    assert_eq!(
        order(&p.host_scene, Some(&folder)),
        swapped,
        "the host got the guest's order"
    );
    assert!(p.guest.can_undo(), "a recorded swap is an undo step");
    assert_eq!(p.guest.undo(), Ok(true));
    p.settle();
    assert_eq!(
        order(&p.host_scene, Some(&folder)),
        want,
        "undo put it back on the host"
    );
    assert_eq!(order(&p.guest_scene, Some(&folder)), want);
    p.assert_same();
}

#[test]
fn a_swap_nobody_recorded_is_found_and_shared_from_either_side() {
    let (mut kids, mut folder) = (Vec::new(), String::new());
    let mut p = pair(|w| folder = folder_of_three(w, &mut kids));
    let k = kids[2].clone();
    p.guest_scene
        .with_world_mut(|w| objects::move_object_up(w, &k));
    run_for(&mut p, 500);
    let want = vec![kids[0].clone(), kids[2].clone(), kids[1].clone()];
    assert_eq!(order(&p.guest_scene, Some(&folder)), want);
    assert_eq!(
        order(&p.host_scene, Some(&folder)),
        want,
        "the guest's direct move reached the host"
    );
    let k = kids[0].clone();
    p.host_scene
        .with_world_mut(|w| objects::move_object_down(w, &k));
    run_for(&mut p, 500);
    let want = vec![kids[2].clone(), kids[0].clone(), kids[1].clone()];
    assert_eq!(
        order(&p.guest_scene, Some(&folder)),
        want,
        "the host's direct move reached the guest"
    );
    assert_eq!(order(&p.host_scene, Some(&folder)), want);
    p.assert_same();
}

#[test]
fn a_guests_direct_edit_is_not_overwritten_by_a_digest_that_arrives_first() {
    let mut id = String::new();
    let mut p = pair(|w| id = objects::add_object(w, object("cube", None), None));
    let i = id.clone();
    // The guest writes its world with nobody recording; at once the host sends its digest,
    // which does not have that edit yet.
    p.guest_scene.with_world_mut(|w| {
        objects::set_name(w, &i, "typed".into());
    });
    p.host.force_digest();
    for _ in 0..6 {
        p.host.pump();
        p.guest.pump();
    }
    assert_eq!(
        node(&p.guest_scene, &id)["name"],
        json!("typed"),
        "the digest did not resync the edit away"
    );
    run_for(&mut p, 500);
    assert_eq!(
        node(&p.host_scene, &id)["name"],
        json!("typed"),
        "and it reached the host"
    );
    p.assert_same();
}

#[test]
fn a_value_too_large_for_the_wire_is_reported_not_silently_lost() {
    let mut id = String::new();
    let mut p = pair(|w| id = objects::add_object(w, object("cube", None), None));
    let i = id.clone();
    let mut told = false;
    p.guest_scene.with_world_mut(|w| {
        let mut o = objects::get_object(w, &i).unwrap();
        o.props.insert("blob".into(), json!("x".repeat(400 * 1024)));
        assert!(objects::update_object(w, o));
    });
    let end = std::time::Instant::now() + std::time::Duration::from_millis(600);
    while std::time::Instant::now() < end {
        p.host.pump();
        told |= p
            .guest
            .pump()
            .error
            .is_some_and(|e| e.contains("too large"));
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(told, "the guest is told the edit was too large to share");
    assert!(
        node(&p.host_scene, &id)["props"].get("blob").is_none(),
        "the host never got it"
    );
}

#[test]
fn a_component_data_change_on_a_long_array_travels_as_its_elements() {
    // The cache turns the second change of an instance's data into the elements that differ.
    let mut cache = crate::core::collab::watch::DataCache::default();
    let long: Vec<i32> = (0..5000).collect();
    let mut changed = long.clone();
    changed[10] = -1;
    let tags = crate::core::collab::tags();
    let mut first = Vec::new();
    engine_collaboration::diff::data_edits(
        "o",
        "components/c/data",
        cache.get("o", "c"),
        &json!({"h": long}),
        &tags,
        &mut first,
    );
    assert_eq!(first.len(), 1, "no baseline: one edit per top-level key");
    cache.put("o", "c", json!({"h": long}));
    let mut second = Vec::new();
    engine_collaboration::diff::data_edits(
        "o",
        "components/c/data",
        cache.get("o", "c"),
        &json!({"h": changed}),
        &tags,
        &mut second,
    );
    assert_eq!(second.len(), 1);
    assert!(
        matches!(&second[0], engine_collaboration::Edit::Set { path, value, .. } if path == "components/c/data/h/10" && value == "-1"),
        "{second:?}"
    );
    cache.forget_object("o");
    assert!(
        cache.get("o", "c").is_none(),
        "a remote write drops the baseline"
    );
}

// ---- LiveScene::read cost (item 19): numbers, printed ------------------------------------

#[test]
fn live_scene_read_and_write_cost_under_a_25_hz_drag() {
    use engine_collaboration::SceneBackend;
    let mut rows = Vec::new();
    for comps in [1usize, 16, 64, 256] {
        let mut id = String::new();
        let scene = live();
        scene.with_world_mut(|w| {
            // A scene around the object, as a level has.
            for n in 0..2_000 {
                objects::add_object(w, object(&format!("filler {n}"), None), None);
            }
            id = objects::add_object(w, object("target", None), None);
            for _ in 0..comps {
                components::add_component(
                    w,
                    &id,
                    "LightComponent".into(),
                    serde_json::to_value(LightComponent::default()).unwrap(),
                );
            }
        });
        let mut s = scene.clone();
        let node = s.read(&id).unwrap();
        let n = 200;
        let t = std::time::Instant::now();
        for _ in 0..n {
            std::hint::black_box(s.read(&id));
        }
        let read_us = t.elapsed().as_secs_f64() * 1e6 / n as f64;
        let t = std::time::Instant::now();
        for _ in 0..n {
            s.write(&id, &node).unwrap();
        }
        let write_us = t.elapsed().as_secs_f64() * 1e6 / n as f64;
        // What one drag tick costs an editor that applies it: a read, then a write.
        rows.push((comps, read_us, write_us));
    }
    for (c, r, w) in &rows {
        eprintln!("LIVESCENE components {c:>4}: read {r:>9.1} us, write(unchanged) {w:>9.1} us, drag tick (read+write) at 25 Hz = {:.3} % of a core", (r + w) * 25.0 / 1e6 * 100.0);
    }
}

// ---- writing a remote node: what holds the write lock ------------------------------

/// A level with one object, and that object's node moved to `x`.
fn one_object_moved(scene: &LiveScene, x: f64) -> (String, Value) {
    let id = scene.with_world_mut(|w| objects::add_object(w, object("crate", None), None));
    let mut moved = node(scene, &id);
    moved["transform"]["position"] = json!([x, x, x]);
    (id, moved)
}

#[test]
fn a_remote_move_journals_the_transform_and_nothing_else() {
    use engine_backend::scene::{Name, RenderProps, Transform, Visibility};
    use engine_collaboration::SceneBackend;

    let mut scene = live();
    let (id, moved) = one_object_moved(&scene, 2.0);
    let (mut transform, mut others) = scene.with_world(|w| {
        (
            w.open_change_cursor::<Transform>(),
            [
                w.open_change_cursor::<Name>(),
                w.open_change_cursor::<Visibility>(),
                w.open_change_cursor::<RenderProps>(),
            ],
        )
    });
    scene.write(&id, &moved).expect("written");
    scene.with_world(|w| {
        let mut out = Vec::new();
        let _ = w.read_changes(&mut transform, &mut out);
        assert_eq!(out.len(), 1, "the move is journaled");
        for cursor in &mut others {
            out.clear();
            let _ = w.read_changes(cursor, &mut out);
            assert!(out.is_empty(), "nothing else was written");
        }
        assert_eq!(
            objects::get_object_transform(w, &id).unwrap().position,
            [2.0; 3]
        );
    });
}

#[test]
fn a_remote_write_is_compared_while_a_frame_holds_the_read_lock() {
    let shared = Arc::new(RwLock::new(new_scene()));
    let scene = LiveScene::new(Arc::clone(&shared));
    let (id, moved) = one_object_moved(&scene, 2.0);

    let frame = shared.read();
    let (done, planned) = std::sync::mpsc::channel();
    let (other, object_id, node) = (scene.clone(), id.clone(), moved.clone());
    let writer = std::thread::spawn(move || {
        done.send(other.plan_write(&object_id, &node)).unwrap();
    });
    let plan = planned
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("comparing does not wait for the frame")
        .expect("planned");
    writer.join().unwrap();
    drop(frame);

    scene
        .with_world_mut(|w| write_planned(w, &id, &moved, plan))
        .expect("written");
    assert_eq!(node_position(&scene, &id), json!([2.0, 2.0, 2.0]));
}

#[test]
fn a_plan_overtaken_by_another_write_is_compared_again() {
    let scene = live();
    let (id, moved) = one_object_moved(&scene, 2.0);
    let plan = scene.plan_write(&id, &moved).expect("planned");
    // A local rename in between: the plan (transform only) no longer holds.
    scene.with_world_mut(|w| objects::set_name(w, &id, "renamed".into()));
    scene
        .with_world_mut(|w| write_planned(w, &id, &moved, plan))
        .expect("written");
    assert_eq!(
        node(&scene, &id),
        moved,
        "the whole node is what was written"
    );
}

#[test]
fn a_writer_and_a_frame_reader_see_whole_transforms() {
    use engine_collaboration::SceneBackend;

    let shared = Arc::new(RwLock::new(new_scene()));
    let mut scene = LiveScene::new(Arc::clone(&shared));
    let (id, moved) = one_object_moved(&scene, 0.0);
    let writer = {
        let id = id.clone();
        std::thread::spawn(move || {
            let mut node = moved;
            for i in 1..=200 {
                let x = f64::from(i);
                node["transform"]["position"] = json!([x, x, x]);
                scene.write(&id, &node).expect("written");
            }
        })
    };
    let mut last = 0.0;
    while !writer.is_finished() {
        let frame = shared.read();
        let p = objects::get_object_transform(&frame.world, &id)
            .unwrap()
            .position;
        assert!(
            p[0] == p[1] && p[1] == p[2] && p[0] >= last,
            "{p:?} after {last}"
        );
        last = p[0];
    }
    writer.join().unwrap();
    let p = objects::get_object_transform(&shared.read().world, &id)
        .unwrap()
        .position;
    assert_eq!(p, [200.0; 3]);
}

fn node_position(scene: &LiveScene, id: &str) -> Value {
    node(scene, id)["transform"]["position"].clone()
}

#[test]
fn a_view_only_member_receives_the_level_and_sends_nothing_of_its_own() {
    let mut id = String::new();
    let mut other = String::new();
    let mut p = pair(|w| {
        id = objects::add_object(w, object("cube", None), None);
        other = objects::add_object(w, object("sphere", None), None);
    });
    let store: &'static SyncStatusStore = Box::leak(Box::default());
    store.begin(std::path::Path::new("/project"));
    store.set_ready(true);
    store.set_view_only(true);
    p.guest.set_edit_gate(store);
    let untouched = node(&p.host_scene, &id);

    // A property edit, recorded and not (as a drag leaves the world).
    let i = id.clone();
    p.guest_edit(&[&id], |w| {
        objects::set_name(w, &i, "guest name".into());
    });
    let i = id.clone();
    p.guest_scene.with_world_mut(|w| {
        objects::set_transform(w, &i, Some([9.0, 0.0, 0.0]), None, None);
    });
    p.settle();
    assert!(!p.guest.undo().unwrap());
    let i = id.clone();
    p.guest_edit(&[&id], |w| {
        objects::remove_object(w, &i);
    });
    p.settle();
    assert_eq!(node(&p.host_scene, &id), untouched);

    let i = other.clone();
    p.host_edit(&[&other], |w| {
        objects::set_name(w, &i, "from the host".into());
    });
    p.settle();
    assert_eq!(
        node(&p.guest_scene, &other)["name"],
        json!("from the host"),
        "what the others do still arrives"
    );
}

/// Each object with the siblings it stands among, in order.
fn order_of(scene: &LiveScene) -> Vec<(String, Vec<String>)> {
    use engine_collaboration::SceneBackend;
    let mut ids = scene.ids();
    ids.sort();
    ids.into_iter()
        .map(|id| {
            let siblings = scene.siblings(&id);
            (id, siblings)
        })
        .collect()
}

/// The bulk commands: one operation and one undo step each, whatever the
/// number of objects.
#[test]
fn a_command_on_several_objects_is_one_shared_operation() {
    use crate::commands::{execute_command, NewObject, NewParent, SceneCommand};
    use crate::state::LevelEditorState;

    let mut state = LevelEditorState::new();
    let (a, b): (Q, Q) = Default::default();
    let host = LevelCollab::host(
        state.scene.live_scene(),
        "maps/a.level",
        "tok",
        Box::new(MemHost {
            to_host: a.clone(),
            from_host: b.clone(),
            fresh: true,
        }),
    );
    let guest_scene = live();
    let mut guest = LevelCollab::join(
        guest_scene.clone(),
        "maps/a.level",
        "guest",
        "tok",
        Box::new(MemClient {
            to_host: a,
            from_host: b,
        }),
    );
    let session = Arc::new(parking_lot::Mutex::new(host));
    state.scene.collab = Some(Arc::clone(&session));
    let mut settle = || {
        for _ in 0..60 {
            session.lock().pump();
            guest.pump();
        }
    };
    settle();
    let sent = || session.lock().net_stats().ops_out;
    let same = |state: &LevelEditorState, count: usize| {
        use engine_collaboration::SceneBackend;
        let host_scene = state.scene.live_scene();
        let mut ids = host_scene.ids();
        assert_eq!(ids.len(), count);
        ids.sort();
        let mut theirs = guest_scene.ids();
        theirs.sort();
        assert_eq!(ids, theirs);
        for id in &ids {
            assert_eq!(host_scene.read(id), guest_scene.read(id), "{id}");
        }
        assert_eq!(order_of(&host_scene), order_of(&guest_scene));
    };

    let mut run = |state: &mut LevelEditorState, command, count| {
        let before = sent();
        let order = order_of(&state.scene.live_scene());
        let result = execute_command(state, command);
        assert!(result.changed, "{}", result.no_op_reason);
        settle();
        assert_eq!(sent(), before + 1, "one operation");
        same(state, count);
        assert!(state.scene.undo());
        settle();
        assert_eq!(order_of(&state.scene.live_scene()), order, "undone");
        assert!(state.scene.redo());
        settle();
        same(state, count);
        result.affected_ids
    };

    let new = |name: &str, parent| NewObject {
        data: object(name, None),
        parent,
        components: Vec::new(),
    };
    let ids = run(
        &mut state,
        SceneCommand::AddObjects {
            objects: vec![
                new("root", None),
                new("child", Some(NewParent::Earlier(0))),
                new("other", None),
                new("last", None),
            ],
        },
        4,
    );
    run(
        &mut state,
        SceneCommand::SetVisibilityOnMany {
            ids: ids.clone(),
            visible: Some(false),
            locked: None,
        },
        4,
    );
    run(
        &mut state,
        SceneCommand::RemoveObjects {
            ids: vec![ids[1].clone(), ids[0].clone(), ids[2].clone()],
        },
        1,
    );
}
