//! Several users editing one scene through the authority.

use crate::common::*;
use collab::testkit::{Rng, Sim};
use collab::*;
use engine_collaboration::{mint_id, path, Edit, SceneBackend};
use serde_json::{json, Value};

fn world(sim: &mut Sim) {
    // Each user creates something of their own.
    let a = mint_id(pid(sim, 0), 1);
    edit(
        sim,
        0,
        vec![create(
            &a,
            None,
            vec![comp("c0", "Mesh", json!({"path": "a"}))],
        )],
    )
    .unwrap();
    settle(sim);
}

#[test]
fn objects_created_by_different_users_all_arrive_everywhere() {
    let mut sim = session(3, 1, calm());
    for i in 0..3 {
        let id = mint_id(pid(&sim, i), 1);
        edit(&mut sim, i, vec![create(&id, None, vec![])]).unwrap();
    }
    settle(&mut sim);
    for i in 0..3 {
        assert_eq!(replica(&sim, i).doc().backend().len(), 3);
    }
    assert_converged(&sim);
}

#[test]
fn edits_to_different_fields_of_one_object_both_land() {
    let mut sim = session(2, 2, calm());
    world(&mut sim);
    let id = mint_id(pid(&sim, 0), 1);
    // The same instant: one renames, the other moves it.
    edit(&mut sim, 0, vec![set(&id, "name", json!("renamed"))]).unwrap();
    edit(
        &mut sim,
        1,
        vec![set(&id, "transform/position", json!([4.0, 5.0, 6.0]))],
    )
    .unwrap();
    settle(&mut sim);
    for i in 0..2 {
        let n = read(&sim, i, &id).unwrap();
        assert_eq!(n["name"], json!("renamed"), "client {i}");
        assert_eq!(
            n["transform"]["position"],
            json!([4.0, 5.0, 6.0]),
            "client {i}"
        );
    }
    assert_converged(&sim);
}

#[test]
fn edits_to_different_components_of_one_object_both_land() {
    let mut sim = session(2, 3, calm());
    let a = mint_id(pid(&sim, 0), 1);
    edit(
        &mut sim,
        0,
        vec![create(
            &a,
            None,
            vec![
                comp("c1", "A", json!({"v": 0})),
                comp("c2", "B", json!({"v": 0})),
            ],
        )],
    )
    .unwrap();
    settle(&mut sim);
    edit(&mut sim, 0, vec![set(&a, "components/c1/data/v", json!(1))]).unwrap();
    edit(&mut sim, 1, vec![set(&a, "components/c2/data/v", json!(2))]).unwrap();
    settle(&mut sim);
    let n = read(&sim, 1, &a).unwrap();
    assert_eq!(n["components"][0]["data"]["v"], json!(1));
    assert_eq!(n["components"][1]["data"]["v"], json!(2));
    assert_converged(&sim);
}

#[test]
fn the_same_field_edited_at_once_ends_on_one_value() {
    let mut sim = session(3, 4, calm());
    world(&mut sim);
    let id = mint_id(pid(&sim, 0), 1);
    for i in 0..3 {
        edit(
            &mut sim,
            i,
            vec![set(&id, "name", json!(format!("from {i}")))],
        )
        .unwrap();
    }
    settle(&mut sim);
    let name = read(&sim, 0, &id).unwrap()["name"].clone();
    for i in 0..3 {
        assert_eq!(read(&sim, i, &id).unwrap()["name"], name);
    }
    assert_eq!(host_read(&sim, &id).unwrap()["name"], name);
}

#[test]
fn an_edit_to_an_object_someone_just_deleted_is_rolled_back_and_everyone_agrees() {
    let mut sim = session(2, 5, calm());
    world(&mut sim);
    let id = mint_id(pid(&sim, 0), 1);
    edit(&mut sim, 0, vec![Edit::Remove { id: id.clone() }]).unwrap();
    edit(&mut sim, 1, vec![set(&id, "name", json!("too late"))]).unwrap();
    settle(&mut sim);
    for i in 0..2 {
        assert!(read(&sim, i, &id).is_none(), "client {i} still has it");
    }
    assert_converged(&sim);
}

#[test]
fn two_reparents_that_would_make_a_cycle_leave_a_tree() {
    let mut sim = session(2, 6, calm());
    let (x, y) = (mint_id(pid(&sim, 0), 1), mint_id(pid(&sim, 0), 2));
    edit(
        &mut sim,
        0,
        vec![create(&x, None, vec![]), create(&y, None, vec![])],
    )
    .unwrap();
    settle(&mut sim);
    edit(
        &mut sim,
        0,
        vec![Edit::Reparent {
            id: x.clone(),
            parent: Some(y.clone()),
        }],
    )
    .unwrap();
    edit(
        &mut sim,
        1,
        vec![Edit::Reparent {
            id: y.clone(),
            parent: Some(x.clone()),
        }],
    )
    .unwrap();
    settle(&mut sim);
    assert_converged(&sim);
    let (nx, ny) = (host_read(&sim, &x).unwrap(), host_read(&sim, &y).unwrap());
    let cyc = nx["parent"] == json!(y) && ny["parent"] == json!(x);
    assert!(!cyc, "a cycle");
    assert!(
        nx["parent"] == json!(y) || ny["parent"] == json!(x),
        "one reparent wins"
    );
}

#[test]
fn components_added_at_once_are_both_kept() {
    let mut sim = session(2, 7, calm());
    world(&mut sim);
    let id = mint_id(pid(&sim, 0), 1);
    let add = |iid: &str| Edit::AddComponent {
        id: id.clone(),
        after: None,
        component: comp(iid, "Light", json!({})).to_string(),
    };
    edit(&mut sim, 0, vec![add("k0")]).unwrap();
    edit(&mut sim, 1, vec![add("k1")]).unwrap();
    settle(&mut sim);
    let n = host_read(&sim, &id).unwrap();
    let ids: Vec<&str> = n["components"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| path::instance_id(c).unwrap())
        .collect();
    assert_eq!(ids.len(), 3, "{ids:?}");
    assert_converged(&sim);
}

#[test]
fn a_late_joiner_receives_the_whole_scene() {
    let mut sim = session(2, 8, calm());
    for i in 0..2 {
        for k in 0..5 {
            let id = mint_id(pid(&sim, i), k);
            edit(
                &mut sim,
                i,
                vec![create(
                    &id,
                    None,
                    vec![comp(&format!("c{i}{k}"), "M", json!({"k": k}))],
                )],
            )
            .unwrap();
        }
    }
    settle(&mut sim);
    let mut c = Client::new("late", vec![], Limits::default());
    c.add_doc(doc_id(), new_doc());
    let i = sim.add_client(c);
    sim.connect(i);
    settle(&mut sim);
    assert_eq!(replica(&sim, i).doc().backend().len(), 10);
    assert_converged(&sim);
}

#[test]
fn a_viewer_cannot_change_the_scene_and_is_told_before_anything_is_sent() {
    let mut sim = Sim::new(host_with(Role::Viewer), 9, calm());
    let mut c = Client::new("v", vec![], Limits::default());
    c.add_doc(doc_id(), new_doc());
    let i = sim.add_client(c);
    sim.connect(i);
    settle(&mut sim);
    let r = edit(&mut sim, i, vec![create("u1-1", None, vec![])]);
    assert!(
        matches!(r, Err(LocalError::Rejected(r)) if r.code == RejectCode::Unauthorized),
        "{r:?}"
    );
    assert_eq!(sim.host.doc::<Doc>(&doc_id()).unwrap().backend().len(), 0);
}

#[test]
fn a_local_only_path_is_refused_before_it_leaves() {
    let mut sim = session(2, 10, calm());
    world(&mut sim);
    let id = mint_id(pid(&sim, 0), 1);
    let r = edit(&mut sim, 0, vec![set(&id, "props/__editor/pin", json!(1))]);
    assert!(
        matches!(r, Err(LocalError::Rejected(r)) if r.code == RejectCode::NotReplicated),
        "{r:?}"
    );
}

#[test]
fn a_hostile_op_from_a_client_is_refused_and_changes_nothing() {
    let mut sim = session(2, 11, calm());
    world(&mut sim);
    let id = mint_id(pid(&sim, 0), 1);
    let before = sim.host.doc::<Doc>(&doc_id()).unwrap().digest();
    for e in [
        set(&id, "id", json!("other")),
        set(&id, "parent", json!("x")),
        set(&id, "components/c0/data/__instance_id", json!("x")),
        Edit::Set {
            id: id.clone(),
            path: "name".into(),
            value: "{broken".into(),
        },
        Edit::Remove { id: "u9-9".into() },
        Edit::Create {
            id: id.clone(),
            node: node(&id, None, vec![]).to_string(),
        },
    ] {
        let _ = edit(&mut sim, 1, vec![e]);
        settle(&mut sim);
    }
    assert_eq!(sim.host.doc::<Doc>(&doc_id()).unwrap().digest(), before);
    assert_converged(&sim);
}

#[test]
fn undo_takes_back_only_my_own_edit_and_redo_restores_it() {
    let mut sim = session(2, 12, calm());
    world(&mut sim);
    let id = mint_id(pid(&sim, 0), 1);
    edit(&mut sim, 0, vec![set(&id, "name", json!("mine"))]).unwrap();
    edit(
        &mut sim,
        1,
        vec![set(&id, "transform/scale", json!([2.0, 2.0, 2.0]))],
    )
    .unwrap();
    settle(&mut sim);
    let now = sim.now;
    assert_eq!(
        sim.clients[0]
            .client
            .doc_mut::<Doc>(&doc_id())
            .unwrap()
            .undo(now),
        Ok(true)
    );
    settle(&mut sim);
    let n = host_read(&sim, &id).unwrap();
    assert_eq!(n["name"], json!(id), "the name is back");
    assert_eq!(
        n["transform"]["scale"],
        json!([2.0, 2.0, 2.0]),
        "the other user's edit stays"
    );
    let now = sim.now;
    assert_eq!(
        sim.clients[0]
            .client
            .doc_mut::<Doc>(&doc_id())
            .unwrap()
            .redo(now),
        Ok(true)
    );
    settle(&mut sim);
    assert_eq!(host_read(&sim, &id).unwrap()["name"], json!("mine"));
    assert_converged(&sim);
}

#[test]
fn a_drag_is_sent_as_far_fewer_ops_than_frames() {
    let mut sim = session(2, 13, calm());
    world(&mut sim);
    let id = mint_id(pid(&sim, 0), 1);
    let before = sim.host.metrics().accepted;
    for k in 0..60 {
        edit(
            &mut sim,
            0,
            vec![set(&id, "transform/position", json!([k as f64, 0.0, 0.0]))],
        )
        .unwrap();
        sim.run(8); // 60 frames of ~8 ms
    }
    settle(&mut sim);
    let sent = sim.host.metrics().accepted - before;
    assert!(sent < 40, "sent {sent} ops for 60 frames");
    assert_eq!(
        read(&sim, 1, &id).unwrap()["transform"]["position"],
        json!([59.0, 0.0, 0.0])
    );
}

// ---- soak --------------------------------------------------------------------

fn ids_of(sim: &Sim, i: usize) -> Vec<String> {
    replica(sim, i).doc().backend().ids()
}

fn random_edit(sim: &mut Sim, i: usize, rng: &mut Rng, counter: &mut u64) {
    let ids = ids_of(sim, i);
    let pick = |rng: &mut Rng| ids[rng.below(ids.len() as u64) as usize].clone();
    let me = pid(sim, i);
    let edits = if ids.is_empty() || rng.chance(0.15) {
        *counter += 1;
        let id = mint_id(me, *counter);
        let parent = if !ids.is_empty() && rng.chance(0.5) {
            Some(pick(rng))
        } else {
            None
        };
        vec![create(
            &id,
            parent.as_deref(),
            vec![comp(&format!("{id}-c"), "M", json!({"v": 0}))],
        )]
    } else {
        let id = pick(rng);
        match rng.below(14) {
            0 => vec![set(&id, "name", json!(format!("n{}", rng.below(9))))],
            1 => vec![set(
                &id,
                "transform/position",
                json!([rng.below(9) as f64, 0.0, 0.0]),
            )],
            2 => vec![set(&id, "visible", json!(rng.chance(0.5)))],
            3 => vec![Edit::Reparent {
                id,
                parent: if rng.chance(0.3) {
                    None
                } else {
                    Some(pick(rng))
                },
            }],
            4 => vec![Edit::Remove { id }],
            5 => {
                *counter += 1;
                vec![Edit::AddComponent {
                    id,
                    after: None,
                    component: comp(&format!("k{me}-{counter}"), "L", json!({})).to_string(),
                }]
            }
            6 => vec![Edit::RemoveComponent {
                id: id.clone(),
                instance: format!("{id}-c"),
            }],
            7 => vec![set(
                &id,
                &format!("components/{id}-c/data/v"),
                json!(rng.below(9)),
            )],
            8 => vec![set(&id, "props/k", json!(rng.below(5)))],
            9..=11 => {
                // Sibling order: first, or after another of its siblings.
                let sibs = replica(sim, i).doc().backend().siblings(&id);
                let after = if rng.chance(0.3) {
                    None
                } else {
                    Some(sibs[rng.below(sibs.len() as u64) as usize].clone())
                };
                vec![Edit::MoveSibling { id, after }]
            }
            _ => {
                // Undo or redo my own last step (concurrent with everyone else's edits).
                let now = sim.now;
                let r = sim.clients[i].client.doc_mut::<Doc>(&doc_id()).unwrap();
                let _ = if rng.chance(0.7) {
                    r.undo(now)
                } else {
                    r.redo(now)
                };
                return;
            }
        }
    };
    let _ = edit(sim, i, edits);
}

fn check_tree(sim: &Sim) {
    let d = sim.host.doc::<Doc>(&doc_id()).unwrap().backend();
    let ids = d.ids();
    for id in &ids {
        let mut cur = d
            .read(id)
            .and_then(|n| n["parent"].as_str().map(str::to_string));
        let mut steps = 0;
        while let Some(p) = cur {
            assert!(d.read(&p).is_some(), "{id} has a missing parent {p}");
            steps += 1;
            assert!(steps <= ids.len(), "a cycle through {id}");
            cur = d
                .read(&p)
                .and_then(|n| n["parent"].as_str().map(str::to_string));
        }
    }
}

fn soak(seed: u64, cfg: collab::testkit::NetCfg) {
    let mut rng = Rng::new(seed);
    let mut sim = session(3, seed, cfg);
    let mut counter = 0;
    for _ in 0..80 {
        let i = rng.below(3) as usize;
        if !sim.clients[i].is_up() {
            if rng.chance(0.5) {
                sim.connect(i);
            }
        } else if rng.chance(0.06) {
            sim.disconnect(i);
        } else {
            random_edit(&mut sim, i, &mut rng, &mut counter);
        }
        sim.run(rng.below(50));
    }
    for i in 0..3 {
        if !sim.clients[i].is_up() {
            sim.connect(i);
        }
    }
    sim.cfg = calm();
    assert!(sim.run_until_quiet(120_000), "seed {seed}: did not settle");
    check_tree(&sim);
    let want = sim.host.doc::<Doc>(&doc_id()).unwrap().digest();
    for i in 0..3 {
        if replica(&sim, i).doc().digest() != want {
            let h = sim.host.doc::<Doc>(&doc_id()).unwrap().backend();
            let r = replica(&sim, i).doc().backend();
            let (mut hi, mut ri) = (h.ids(), r.ids());
            hi.sort();
            ri.sort();
            assert_eq!(hi, ri, "seed {seed}: client {i} has other objects");
            for id in &hi {
                assert_eq!(h.read(id), r.read(id), "seed {seed}: client {i} node {id}");
                assert_eq!(
                    h.siblings(id),
                    r.siblings(id),
                    "seed {seed}: client {i} sibling order of {id}"
                );
            }
        }
        assert_eq!(
            replica(&sim, i).doc().digest(),
            want,
            "seed {seed}: client {i} diverged"
        );
    }
}

#[test]
fn a_calm_network_converges() {
    for seed in 0..30 {
        soak(seed, calm());
    }
}

#[test]
fn cuts_loss_and_reordering_converge() {
    for seed in 100..160 {
        soak(seed, rough());
    }
}

#[test]
#[ignore = "a long soak over 2000 seeds, run on demand"]
fn scene_soak() {
    for seed in 1000..3000 {
        soak(seed, rough());
    }
}

#[test]
fn values_survive_the_wire_exactly() {
    // Floats and nested data keep their value through create, edit, snapshot.
    let mut sim = session(2, 14, calm());
    let id = mint_id(pid(&sim, 0), 1);
    let data = json!({"f": 0.1f64 + 0.2f64, "big": 9007199254740993u64, "neg": -1.5e-12, "s": "é✓\u{0}", "n": null, "a": [1, [2, {"x": []}]]});
    edit(
        &mut sim,
        0,
        vec![create(&id, None, vec![comp("c", "M", data.clone())])],
    )
    .unwrap();
    settle(&mut sim);
    let mut c = Client::new("late", vec![], Limits::default());
    c.add_doc(doc_id(), new_doc());
    let i = sim.add_client(c);
    sim.connect(i);
    settle(&mut sim);
    for k in [0usize, 1, i] {
        let got: Value = read(&sim, k, &id).unwrap()["components"][0]["data"].clone();
        let mut want = data.clone();
        want["__instance_id"] = json!("c");
        assert_eq!(got, want, "client {k}");
    }
}

// ---- sibling order -----------------------------------------------------------------

fn order_under(sim: &Sim, i: Option<usize>, parent: &str) -> Vec<String> {
    let b = match i {
        Some(i) => replica(sim, i).doc().backend(),
        None => sim.host.doc::<Doc>(&doc_id()).unwrap().backend(),
    };
    b.children(parent)
}

fn folder(sim: &mut Sim) -> String {
    let p = mint_id(pid(sim, 0), 1);
    let mut e = vec![create(&p, None, vec![])];
    for k in 0..4 {
        e.push(create(&format!("{p}-{k}"), Some(&p), vec![]));
    }
    edit(sim, 0, e).unwrap();
    settle(sim);
    p
}

#[test]
fn concurrent_moves_and_creates_leave_every_replica_in_one_order() {
    let mut sim = session(3, 21, calm());
    let p = folder(&mut sim);
    let k = |n: usize| format!("{p}-{n}");
    edit(
        &mut sim,
        0,
        vec![Edit::MoveSibling {
            id: k(3),
            after: None,
        }],
    )
    .unwrap();
    edit(
        &mut sim,
        1,
        vec![Edit::MoveSibling {
            id: k(0),
            after: Some(k(2)),
        }],
    )
    .unwrap();
    let mine = mint_id(pid(&sim, 2), 1);
    edit(&mut sim, 2, vec![create(&mine, Some(&p), vec![])]).unwrap();
    settle(&mut sim);
    assert_converged(&sim);
    let want = order_under(&sim, None, &p);
    assert_eq!(want.len(), 5);
    for i in 0..3 {
        assert_eq!(order_under(&sim, Some(i), &p), want, "replica {i}");
    }
}

#[test]
fn my_undo_of_a_move_puts_it_back_and_leaves_their_move() {
    let mut sim = session(2, 22, calm());
    let p = folder(&mut sim);
    let k = |n: usize| format!("{p}-{n}");
    edit(
        &mut sim,
        0,
        vec![Edit::MoveSibling {
            id: k(3),
            after: None,
        }],
    )
    .unwrap();
    edit(
        &mut sim,
        1,
        vec![Edit::MoveSibling {
            id: k(0),
            after: Some(k(1)),
        }],
    )
    .unwrap();
    settle(&mut sim);
    let now = sim.now;
    assert_eq!(
        sim.clients[0]
            .client
            .doc_mut::<Doc>(&doc_id())
            .unwrap()
            .undo(now),
        Ok(true)
    );
    settle(&mut sim);
    assert_converged(&sim);
    let order = order_under(&sim, None, &p);
    let at = |id: &str| order.iter().position(|x| x == id).unwrap();
    assert!(at(&k(1)) < at(&k(0)), "their move stays: {order:?}");
    assert_eq!(at(&k(3)), 3, "my move is undone: {order:?}");
}

#[test]
fn a_move_after_a_sibling_that_just_left_is_rolled_back_everywhere() {
    let mut sim = session(2, 23, calm());
    let p = folder(&mut sim);
    let k = |n: usize| format!("{p}-{n}");
    edit(&mut sim, 0, vec![Edit::Remove { id: k(1) }]).unwrap();
    edit(
        &mut sim,
        1,
        vec![Edit::MoveSibling {
            id: k(3),
            after: Some(k(1)),
        }],
    )
    .unwrap();
    settle(&mut sim);
    assert_converged(&sim);
    assert_eq!(order_under(&sim, Some(1), &p), order_under(&sim, None, &p));
}

/// The scene holds an asset's id, not the asset, so an edit can outrun the
/// file it names (files travel on another channel). It is kept as it came.
#[test]
fn a_reference_to_an_asset_that_has_not_arrived_is_kept_as_it_came() {
    let mut sim = session(2, 4, rough());
    let id = mint_id(pid(&sim, 0), 1);
    let mesh = "7b0e2a52-52a1-4d0d-9d0e-3f4f7a1c9b11";
    let other = "c1d4e1f0-0a57-4a7e-8f43-2f2b5f0f6a22";
    edit(
        &mut sim,
        0,
        vec![create(
            &id,
            None,
            vec![comp("c0", "Mesh", json!({"mesh": mesh}))],
        )],
    )
    .unwrap();
    settle(&mut sim);
    // Edits elsewhere on the object do not rewrite the reference.
    edit(&mut sim, 1, vec![set(&id, "name", json!("renamed"))]).unwrap();
    settle(&mut sim);
    let assert_holds = |n: Value, mesh: &str| {
        assert_eq!(n["components"][0]["data"]["mesh"], json!(mesh));
    };
    assert_holds(host_read(&sim, &id).unwrap(), mesh);
    for i in 0..2 {
        assert_holds(read(&sim, i, &id).unwrap(), mesh);
    }
    edit(
        &mut sim,
        1,
        vec![set(&id, "components/c0/data/mesh", json!(other))],
    )
    .unwrap();
    settle(&mut sim);
    // One who joins now has none of the files either.
    let mut late = Client::new("late".to_string(), vec![], Limits::default());
    late.add_doc(doc_id(), new_doc());
    let late = sim.add_client(late);
    sim.connect(late);
    settle(&mut sim);
    for i in 0..3 {
        assert_holds(read(&sim, i, &id).unwrap(), other);
    }
    assert_converged(&sim);
}
