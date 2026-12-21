#![allow(dead_code)]
use collab::testkit::{NetCfg, Sim};
use collab::*;
use engine_collaboration::*;
use serde_json::{json, Value};

pub type Doc = SceneAdapter<MemScene>;

pub fn doc_id() -> DocumentId {
    DocumentId::new("level", "maps/a.level").unwrap()
}

pub fn new_doc() -> Doc {
    SceneAdapter::new(MemScene::new(), Tags::default())
}

pub fn node(id: &str, parent: Option<&str>, comps: Vec<Value>) -> Value {
    json!({
        "id": id, "name": id, "object_type": "Empty",
        "transform": {"position": [0.0, 0.0, 0.0], "rotation": [0.0, 0.0, 0.0], "scale": [1.0, 1.0, 1.0]},
        "visible": true, "locked": false, "parent": parent, "scene_path": "", "props": {}, "components": comps,
    })
}

pub fn comp(iid: &str, class: &str, data: Value) -> Value {
    let mut d = data;
    d["__instance_id"] = json!(iid);
    json!({"class_name": class, "enabled": true, "data": d})
}

pub fn create(id: &str, parent: Option<&str>, comps: Vec<Value>) -> Edit {
    Edit::Create {
        id: id.into(),
        node: node(id, parent, comps).to_string(),
    }
}

pub fn set(id: &str, path: &str, v: Value) -> Edit {
    Edit::Set {
        id: id.into(),
        path: path.into(),
        value: v.to_string(),
    }
}

pub fn admin() -> Actor {
    Actor {
        id: ParticipantId(1),
        role: Role::Admin,
    }
}

pub fn editor(n: u32) -> Actor {
    Actor {
        id: ParticipantId(n),
        role: Role::Editor,
    }
}

pub fn host_with(role: Role) -> Host {
    let mut h = Host::new(HostConfig::new(vec![]), Box::new(OpenAuth(role)));
    h.add_doc(doc_id(), new_doc()).unwrap();
    h
}

pub fn calm() -> NetCfg {
    NetCfg {
        min_delay: 5,
        max_delay: 30,
        drop_lossy: 0.0,
        dup_lossy: 0.0,
    }
}

pub fn rough() -> NetCfg {
    NetCfg {
        min_delay: 1,
        max_delay: 150,
        drop_lossy: 0.3,
        dup_lossy: 0.2,
    }
}

pub fn session(n: usize, seed: u64, cfg: NetCfg) -> Sim {
    let mut sim = Sim::new(host_with(Role::Editor), seed, cfg);
    for i in 0..n {
        let mut c = Client::new(format!("u{i}"), vec![], Limits::default());
        c.add_doc(doc_id(), new_doc());
        let i = sim.add_client(c);
        sim.connect(i);
    }
    assert!(sim.run_until_quiet(5000), "session did not settle");
    sim
}

pub fn replica(sim: &Sim, i: usize) -> &DocReplica<Doc> {
    sim.clients[i].client.doc::<Doc>(&doc_id()).expect("doc")
}

pub fn edit(sim: &mut Sim, i: usize, edits: Vec<Edit>) -> Result<u64, LocalError> {
    let now = sim.now;
    sim.clients[i]
        .client
        .doc_mut::<Doc>(&doc_id())
        .unwrap()
        .local(SceneOp(edits), now)
}

pub fn read(sim: &Sim, i: usize, id: &str) -> Option<Value> {
    replica(sim, i).doc().backend().read(id)
}

pub fn host_read(sim: &Sim, id: &str) -> Option<Value> {
    sim.host.doc::<Doc>(&doc_id()).unwrap().backend().read(id)
}

pub fn pid(sim: &Sim, i: usize) -> u32 {
    sim.clients[i].client.participant().expect("connected")
}

pub fn settle(sim: &mut Sim) {
    assert!(sim.run_until_quiet(60_000), "did not settle");
}

/// Every client holds the authority's scene.
pub fn assert_converged(sim: &Sim) {
    let want = sim.host.doc::<Doc>(&doc_id()).unwrap().digest();
    for i in 0..sim.clients.len() {
        assert_eq!(
            replica(sim, i).doc().digest(),
            want,
            "client {i} differs from the authority"
        );
    }
}
