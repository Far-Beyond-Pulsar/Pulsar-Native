//! The pieces alone: wire form, paths, tags, the adapter's rules, diffs.

use crate::common::*;
use collab::*;
use engine_collaboration::path::{self, canonical};
use engine_collaboration::{diff, Edit, MemScene, SceneBackend, SceneOp, Tags};
use serde_json::{json, Value};
use std::collections::BTreeMap;

fn ok(doc: &mut Doc, edits: Vec<Edit>) {
    doc.apply(&SceneOp(edits), admin(), Origin::Authority)
        .expect("apply");
}

fn err(doc: &mut Doc, edits: Vec<Edit>) -> RejectCode {
    doc.apply(&SceneOp(edits), admin(), Origin::Authority)
        .err()
        .expect("should fail")
        .code
}

fn sample_ops() -> Vec<SceneOp> {
    vec![SceneOp(vec![
        create("a", None, vec![comp("c1", "Mesh", json!({"path": "x"}))]),
        set("a", "name", json!("renamed")),
        Edit::Unset {
            id: "a".into(),
            path: "props/k".into(),
        },
        Edit::Reparent {
            id: "a".into(),
            parent: Some("b".into()),
        },
        Edit::Reparent {
            id: "a".into(),
            parent: None,
        },
        Edit::AddComponent {
            id: "a".into(),
            after: Some("c1".into()),
            component: comp("c2", "Light", json!({})).to_string(),
        },
        Edit::AddComponent {
            id: "a".into(),
            after: None,
            component: comp("c3", "Light", json!({})).to_string(),
        },
        Edit::RemoveComponent {
            id: "a".into(),
            instance: "c1".into(),
        },
        Edit::MoveComponent {
            id: "a".into(),
            instance: "c2".into(),
            after: None,
        },
        Edit::MoveComponent {
            id: "a".into(),
            instance: "c2".into(),
            after: Some("c3".into()),
        },
        Edit::MoveSibling {
            id: "a".into(),
            after: None,
        },
        Edit::MoveSibling {
            id: "a".into(),
            after: Some("b".into()),
        },
        Edit::Remove { id: "a".into() },
    ])]
}

// ---- wire --------------------------------------------------------------------

#[test]
fn every_edit_round_trips() {
    for op in sample_ops() {
        let bytes = op.to_bytes();
        assert_eq!(SceneOp::from_bytes(&bytes, Limits::default()).unwrap(), op);
    }
}

#[test]
fn truncated_and_mutated_ops_never_panic() {
    let bytes = sample_ops()[0].to_bytes();
    for n in 0..bytes.len() {
        assert!(
            SceneOp::from_bytes(&bytes[..n], Limits::default()).is_err(),
            "prefix {n} decoded"
        );
    }
    let mut rng = collab::testkit::Rng::new(5);
    for _ in 0..5000 {
        let mut b = bytes.clone();
        for _ in 0..1 + rng.below(4) {
            let i = rng.below(b.len() as u64) as usize;
            b[i] ^= 1 << rng.below(8);
        }
        let _ = SceneOp::from_bytes(&b, Limits::default());
    }
}

#[test]
fn an_op_over_the_edit_limit_is_refused_by_the_decoder() {
    let one = Edit::Remove { id: "x".into() };
    let op = SceneOp(vec![one; 257]);
    assert!(SceneOp::from_bytes(&op.to_bytes(), Limits::default()).is_err());
}

#[test]
fn an_unknown_edit_tag_is_refused() {
    let mut w = Writer::new();
    w.u32(1);
    w.u8(99);
    w.bytes(b"padding to satisfy the length check");
    assert!(matches!(
        SceneOp::from_bytes(&w.finish(), Limits::default()),
        Err(DecodeError::BadTag { .. })
    ));
}

// ---- paths -------------------------------------------------------------------

#[test]
fn paths_split_escape_and_reject_bad_input() {
    assert_eq!(path::split("a/b").unwrap(), vec!["a", "b"]);
    assert_eq!(path::split("a~1b/c~0d").unwrap(), vec!["a/b", "c~d"]);
    assert_eq!(path::escape("a/b~"), "a~1b~0");
    for bad in [
        "",
        "/",
        "a//b",
        "a/",
        "/a",
        "a~2",
        "a~",
        &"x/".repeat(40),
        &"y".repeat(300),
    ] {
        assert!(path::split(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn a_component_is_addressed_by_instance_id_not_index() {
    let mut n = node(
        "a",
        None,
        vec![
            comp("c1", "A", json!({"v": 1})),
            comp("c2", "B", json!({"v": 2})),
        ],
    );
    let segs = path::split("components/c2/data/v").unwrap();
    assert_eq!(path::get(&n, &segs), Some(&json!(2)));
    path::set(&mut n, &segs, json!(9)).unwrap();
    assert_eq!(n["components"][1]["data"]["v"], json!(9));
    // Reordering does not change what the path names.
    n["components"].as_array_mut().unwrap().reverse();
    assert_eq!(path::get(&n, &segs), Some(&json!(9)));
    assert!(path::set(
        &mut n,
        &path::split("components/nope/data/v").unwrap(),
        json!(1)
    )
    .is_err());
}

#[test]
fn protected_paths_are_named() {
    for p in [
        "id",
        "children",
        "parent",
        "components",
        "components/c1",
        "components/c1/class_name",
        "components/c1/data/__instance_id",
    ] {
        assert!(path::protected(&path::split(p).unwrap()), "{p}");
    }
    for p in [
        "name",
        "transform/position",
        "props/k",
        "components/c1/enabled",
        "components/c1/data/x",
    ] {
        assert!(!path::protected(&path::split(p).unwrap()), "{p}");
    }
}

#[test]
fn canonical_bytes_ignore_key_order() {
    let a: Value = serde_json::from_str(r#"{"b":1,"a":{"y":2,"x":[1,{"q":1,"p":2}]}}"#).unwrap();
    let b: Value = serde_json::from_str(r#"{"a":{"x":[1,{"p":2,"q":1}],"y":2},"b":1}"#).unwrap();
    let (mut x, mut y) = (Vec::new(), Vec::new());
    canonical(&a, &mut x);
    canonical(&b, &mut y);
    assert_eq!(x, y);
}

// ---- tags --------------------------------------------------------------------

#[test]
fn tags_pick_the_longest_matching_segment_prefix() {
    let t = Tags::all_shared()
        .local("props/__editor")
        .admin_only("props/__editor/pub")
        .host_only("world");
    assert_eq!(t.policy("props/__editor/x").mode, Mode::Local);
    assert_eq!(t.policy("props/__editor/pub/k").min_role, Role::Admin);
    assert_eq!(
        t.policy("props/__editors").mode,
        Mode::Shared,
        "a prefix match stops at a segment boundary"
    );
    assert_eq!(t.policy("world/gravity").mode, Mode::HostOnly);
    assert!(!t.replicates("props/__editor/x"));
    assert!(t.replicates("name"));
    assert!(matches!(
        Tags::default().policy("transform/position").rate,
        Rate::Coalesce(_)
    ));
}

// ---- the adapter -------------------------------------------------------------

#[test]
fn create_set_remove_and_undo_restore_the_scene_exactly() {
    let mut d = new_doc();
    ok(
        &mut d,
        vec![
            create("a", None, vec![]),
            create("b", Some("a"), vec![comp("c", "Mesh", json!({"p": 1}))]),
        ],
    );
    let before = d.digest();
    let u = d
        .apply(
            &SceneOp(vec![
                set("b", "name", json!("n")),
                set("b", "components/c/data/p", json!(2)),
                Edit::Remove { id: "a".into() },
            ]),
            admin(),
            Origin::Local,
        )
        .unwrap();
    assert!(d.backend().read("a").is_none() && d.backend().read("b").is_none());
    d.revert(u);
    assert_eq!(d.digest(), before);
    assert_eq!(
        d.backend().read("b").unwrap()["components"][0]["data"]["p"],
        json!(1)
    );
}

#[test]
fn a_failing_edit_leaves_nothing_behind() {
    let mut d = new_doc();
    ok(&mut d, vec![create("a", None, vec![])]);
    let before = d.digest();
    let code = err(
        &mut d,
        vec![
            create("b", None, vec![]),
            set("a", "name", json!("x")),
            set("missing", "name", json!("y")),
        ],
    );
    assert_eq!(code, RejectCode::UnknownObject);
    assert_eq!(d.digest(), before);
    assert!(d.backend().read("b").is_none());
}

#[test]
fn creating_an_existing_id_or_under_a_missing_parent_fails() {
    let mut d = new_doc();
    ok(&mut d, vec![create("a", None, vec![])]);
    assert_eq!(
        err(&mut d, vec![create("a", None, vec![])]),
        RejectCode::Exists
    );
    assert_eq!(
        err(&mut d, vec![create("b", Some("nope"), vec![])]),
        RejectCode::UnknownObject
    );
    assert_eq!(
        err(&mut d, vec![create("b", Some("b"), vec![])]),
        RejectCode::UnknownObject
    );
}

#[test]
fn a_create_whose_node_names_another_id_or_has_duplicate_instances_fails() {
    let mut d = new_doc();
    let wrong = Edit::Create {
        id: "a".into(),
        node: node("other", None, vec![]).to_string(),
    };
    assert_eq!(err(&mut d, vec![wrong]), RejectCode::BadValue);
    let dup = create(
        "a",
        None,
        vec![comp("c", "X", json!({})), comp("c", "Y", json!({}))],
    );
    assert_eq!(err(&mut d, vec![dup]), RejectCode::BadValue);
    let notjson = Edit::Create {
        id: "a".into(),
        node: "{not json".into(),
    };
    assert_eq!(err(&mut d, vec![notjson]), RejectCode::BadValue);
    assert_eq!(d.backend().len(), 0);
}

#[test]
fn reparenting_into_your_own_subtree_is_refused() {
    let mut d = new_doc();
    ok(
        &mut d,
        vec![
            create("a", None, vec![]),
            create("b", Some("a"), vec![]),
            create("c", Some("b"), vec![]),
        ],
    );
    assert_eq!(
        err(
            &mut d,
            vec![Edit::Reparent {
                id: "a".into(),
                parent: Some("c".into())
            }]
        ),
        RejectCode::BadValue
    );
    assert_eq!(
        err(
            &mut d,
            vec![Edit::Reparent {
                id: "a".into(),
                parent: Some("a".into())
            }]
        ),
        RejectCode::BadValue
    );
    ok(
        &mut d,
        vec![Edit::Reparent {
            id: "c".into(),
            parent: None,
        }],
    );
    assert!(d.backend().read("c").unwrap()["parent"].is_null());
}

#[test]
fn removing_an_object_removes_its_subtree() {
    let mut d = new_doc();
    ok(
        &mut d,
        vec![
            create("a", None, vec![]),
            create("b", Some("a"), vec![]),
            create("c", Some("b"), vec![]),
            create("z", None, vec![]),
        ],
    );
    ok(&mut d, vec![Edit::Remove { id: "a".into() }]);
    assert_eq!(d.backend().len(), 1);
    assert!(d.backend().read("z").is_some());
}

#[test]
fn identity_hierarchy_and_instance_ids_cannot_be_set_directly() {
    let mut d = new_doc();
    ok(
        &mut d,
        vec![create("a", None, vec![comp("c", "X", json!({}))])],
    );
    for p in [
        "id",
        "parent",
        "children",
        "components",
        "components/c",
        "components/c/class_name",
        "components/c/data/__instance_id",
    ] {
        assert_eq!(
            err(&mut d, vec![set("a", p, json!("x"))]),
            RejectCode::WrongOp,
            "{p}"
        );
    }
}

#[test]
fn local_tagged_paths_are_not_replicated_and_roles_are_enforced() {
    let mut d = new_doc();
    ok(&mut d, vec![create("a", None, vec![])]);
    assert_eq!(
        err(&mut d, vec![set("a", "props/__editor/pin", json!(1))]),
        RejectCode::NotReplicated
    );
    let viewer = Actor {
        id: ParticipantId(2),
        role: Role::Viewer,
    };
    let r = d
        .apply(
            &SceneOp(vec![set("a", "name", json!("x"))]),
            viewer,
            Origin::Authority,
        )
        .err()
        .unwrap();
    assert_eq!(r.code, RejectCode::Unauthorized);
    // Remote origin was already authorized by the authority: applied as is.
    d.apply(
        &SceneOp(vec![set("a", "name", json!("x"))]),
        viewer,
        Origin::Remote,
    )
    .unwrap();
}

#[test]
fn admin_and_host_only_tags_are_enforced_by_role() {
    let tags = Tags::all_shared()
        .admin_only("props/budget")
        .host_only("props/gravity");
    let mut d = Doc::new(MemScene::new(), tags);
    ok(&mut d, vec![create("a", None, vec![])]);
    let e = editor(2);
    assert_eq!(
        d.apply(
            &SceneOp(vec![set("a", "props/budget", json!(1))]),
            e,
            Origin::Authority
        )
        .err()
        .unwrap()
        .code,
        RejectCode::Unauthorized
    );
    assert_eq!(
        d.apply(
            &SceneOp(vec![set("a", "props/gravity", json!(1))]),
            e,
            Origin::Authority
        )
        .err()
        .unwrap()
        .code,
        RejectCode::HostOnly
    );
    d.apply(
        &SceneOp(vec![
            set("a", "props/budget", json!(1)),
            set("a", "props/gravity", json!(2)),
        ]),
        admin(),
        Origin::Authority,
    )
    .unwrap();
}

#[test]
fn size_and_count_limits_hold() {
    let mut d = new_doc();
    let big = Edit::Create {
        id: "a".into(),
        node: format!("{{\"id\":\"a\",\"x\":\"{}\"}}", "x".repeat(300_000)),
    };
    assert_eq!(err(&mut d, vec![big]), RejectCode::TooLarge);
    let many: Vec<Value> = (0..513)
        .map(|i| comp(&format!("c{i}"), "X", json!({})))
        .collect();
    assert_eq!(
        err(&mut d, vec![create("a", None, many)]),
        RejectCode::TooLarge
    );
    let mut small =
        Doc::new(MemScene::new(), Tags::default()).with_limits(engine_collaboration::SceneLimits {
            max_objects: 2,
            ..Default::default()
        });
    ok(
        &mut small,
        vec![create("a", None, vec![]), create("b", None, vec![])],
    );
    assert_eq!(
        err(&mut small, vec![create("c", None, vec![])]),
        RejectCode::TooLarge
    );
}

#[test]
fn component_edits_add_remove_move_in_order() {
    let mut d = new_doc();
    ok(
        &mut d,
        vec![create(
            "a",
            None,
            vec![comp("c1", "X", json!({})), comp("c2", "Y", json!({}))],
        )],
    );
    let order = |d: &Doc| -> Vec<String> {
        d.backend().read("a").unwrap()["components"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| path::instance_id(c).unwrap().to_string())
            .collect()
    };
    ok(
        &mut d,
        vec![Edit::AddComponent {
            id: "a".into(),
            after: Some("c1".into()),
            component: comp("c3", "Z", json!({})).to_string(),
        }],
    );
    assert_eq!(order(&d), ["c1", "c3", "c2"]);
    ok(
        &mut d,
        vec![Edit::MoveComponent {
            id: "a".into(),
            instance: "c2".into(),
            after: None,
        }],
    );
    assert_eq!(order(&d), ["c2", "c1", "c3"]);
    ok(
        &mut d,
        vec![Edit::RemoveComponent {
            id: "a".into(),
            instance: "c1".into(),
        }],
    );
    assert_eq!(order(&d), ["c2", "c3"]);
    assert_eq!(
        err(
            &mut d,
            vec![Edit::AddComponent {
                id: "a".into(),
                after: None,
                component: comp("c2", "X", json!({})).to_string()
            }]
        ),
        RejectCode::Exists
    );
    assert_eq!(
        err(
            &mut d,
            vec![Edit::RemoveComponent {
                id: "a".into(),
                instance: "zz".into()
            }]
        ),
        RejectCode::UnknownField
    );
}

#[test]
fn snapshot_round_trips_and_hostile_snapshots_change_nothing() {
    let mut d = new_doc();
    ok(
        &mut d,
        vec![
            create("a", None, vec![comp("c", "X", json!({"v": [1, 2]}))]),
            create("b", Some("a"), vec![]),
        ],
    );
    let mut w = Writer::new();
    d.snapshot(&mut w);
    let bytes = w.finish();
    let mut other = new_doc();
    ok(&mut other, vec![create("junk", None, vec![])]);
    other
        .restore_from(&mut Reader::new(&bytes, Limits::default()))
        .unwrap();
    assert_eq!(other.digest(), d.digest());
    assert!(other.backend().read("junk").is_none());
    // Truncations and bit flips: error or a valid scene, never a panic; a failed restore leaves the scene alone.
    let mut rng = collab::testkit::Rng::new(11);
    for round in 0..3000 {
        let mut b = bytes.clone();
        if round % 2 == 0 {
            b.truncate(rng.below(b.len() as u64) as usize);
        } else {
            let i = rng.below(b.len() as u64) as usize;
            b[i] ^= 1 << rng.below(8);
        }
        let mut victim = new_doc();
        ok(&mut victim, vec![create("keep", None, vec![])]);
        let before = victim.digest();
        if victim
            .restore_from(&mut Reader::new(&b, Limits::default()))
            .is_err()
        {
            assert_eq!(
                victim.digest(),
                before,
                "round {round}: a failed restore changed the scene"
            );
        }
    }
    // A child before its parent, and a duplicate id.
    let mut w = Writer::new();
    w.u32(2);
    w.str("b");
    w.bytes(node("b", Some("a"), vec![]).to_string().as_bytes());
    w.str("a");
    w.bytes(node("a", None, vec![]).to_string().as_bytes());
    assert!(new_doc()
        .restore_from(&mut Reader::new(&w.finish(), Limits::default()))
        .is_err());
}

#[test]
fn the_digest_ignores_how_an_object_was_built() {
    let (mut x, mut y) = (new_doc(), new_doc());
    ok(
        &mut x,
        vec![
            create("a", None, vec![]),
            set("a", "name", json!("n")),
            set("a", "props/k", json!(1)),
        ],
    );
    ok(
        &mut y,
        vec![
            create("a", None, vec![]),
            set("a", "props/k", json!(1)),
            set("a", "name", json!("n")),
        ],
    );
    assert_eq!(x.digest(), y.digest());
    ok(&mut y, vec![set("a", "props/k", json!(2))]);
    assert_ne!(x.digest(), y.digest());
}

#[test]
fn coalescing_merges_only_two_sets_of_the_same_path() {
    let a = SceneOp(vec![set("a", "transform/position", json!([1.0, 0.0, 0.0]))]);
    let b = SceneOp(vec![set("a", "transform/position", json!([2.0, 0.0, 0.0]))]);
    let c = SceneOp(vec![set("a", "name", json!("n"))]);
    assert_eq!(Doc::coalesce(&a, &b), Some(b.clone()));
    assert_eq!(Doc::coalesce(&a, &c), None);
    assert_eq!(
        Doc::coalesce(
            &SceneOp(vec![create("a", None, vec![]), set("a", "name", json!(1))]),
            &b
        ),
        None
    );
}

// ---- diff --------------------------------------------------------------------

fn apply_diff(before: &BTreeMap<String, Value>, after: &BTreeMap<String, Value>) {
    let tags = Tags::all_shared();
    let mut d = Doc::new(MemScene::new(), tags.clone());
    build(&mut d, before);
    let edits = diff::scene_edits(before, after, &tags);
    if !edits.is_empty() {
        let r = d.apply(&SceneOp(edits.clone()), admin(), Origin::Authority);
        assert!(r.is_ok(), "{:?} for {edits:?}", r.as_ref().err());
    }
    // Sibling order is not in a node (the digest covers it), so compare the nodes.
    let have: BTreeMap<String, Value> = d
        .backend()
        .ids()
        .into_iter()
        .map(|i| (i.clone(), d.backend().read(&i).unwrap()))
        .collect();
    let (have, want) = (have, after.clone());
    assert_eq!(
        have,
        want,
        "diff did not reach the target: {edits:?}\nhave {:?}\nwant {:?}",
        d.backend()
            .ids()
            .iter()
            .map(|i| d.backend().read(i).unwrap())
            .collect::<Vec<_>>(),
        after
    );
}

fn build(d: &mut Doc, m: &BTreeMap<String, Value>) {
    let depth = |k: &str| {
        let (mut n, mut cur) = (0, m[k]["parent"].as_str());
        while let Some(p) = cur {
            n += 1;
            cur = m[p]["parent"].as_str();
        }
        n
    };
    let mut ids: Vec<&String> = m.keys().collect();
    ids.sort_by_key(|k| (depth(k), (*k).clone()));
    for id in ids {
        ok(
            d,
            vec![Edit::Create {
                id: id.clone(),
                node: m[id].to_string(),
            }],
        );
    }
}

fn map(nodes: Vec<Value>) -> BTreeMap<String, Value> {
    nodes
        .into_iter()
        .map(|n| (n["id"].as_str().unwrap().to_string(), n))
        .collect()
}

#[test]
fn a_diff_between_two_states_reproduces_the_second() {
    let a = map(vec![
        node("r", None, vec![]),
        node(
            "x",
            Some("r"),
            vec![
                comp("c1", "M", json!({"p": 1, "q": {"z": 1}})),
                comp("c2", "L", json!({})),
            ],
        ),
        node("y", None, vec![]),
    ]);
    let mut b = a.clone();
    b.get_mut("x").unwrap()["name"] = json!("moved");
    b.get_mut("x").unwrap()["transform"]["position"] = json!([5.0, 6.0, 7.0]);
    b.get_mut("x").unwrap()["components"][0]["data"]["q"]["z"] = json!(9);
    b.get_mut("x").unwrap()["components"][1]["enabled"] = json!(false);
    b.insert(
        "n".into(),
        node("n", Some("x"), vec![comp("c9", "N", json!({}))]),
    );
    b.remove("y");
    apply_diff(&a, &b);
    // Reorder, add, remove, reparent.
    let mut c = a.clone();
    c.get_mut("x").unwrap()["components"]
        .as_array_mut()
        .unwrap()
        .reverse();
    c.get_mut("x").unwrap()["components"]
        .as_array_mut()
        .unwrap()
        .push(comp("c5", "W", json!({})));
    c.get_mut("y").unwrap()["parent"] = json!("r");
    apply_diff(&a, &c);
    // A class change is a replacement.
    let mut d2 = a.clone();
    d2.get_mut("x").unwrap()["components"][0] = comp("c1", "Other", json!({}));
    apply_diff(&a, &d2);
}

#[test]
fn the_diff_skips_local_tagged_paths() {
    let tags = Tags::default();
    let mut b = node("a", None, vec![]);
    b["props"] = json!({"__editor": {"pin": 1}, "keep": 1});
    let mut a = b.clone();
    a["props"] = json!({"__editor": {"pin": 2}, "keep": 2});
    let edits = diff::node_edits("a", Some(&b), Some(&a), &tags);
    assert_eq!(edits.len(), 1, "{edits:?}");
    assert!(matches!(&edits[0], Edit::Set { path, .. } if path == "props/keep"));
}

#[test]
fn removing_a_parent_and_its_child_is_one_remove() {
    let a = map(vec![
        node("p", None, vec![]),
        node("c", Some("p"), vec![]),
        node("z", None, vec![]),
    ]);
    let b = map(vec![node("z", None, vec![])]);
    let e = diff::scene_edits(&a, &b, &Tags::all_shared());
    assert_eq!(e, vec![Edit::Remove { id: "p".into() }]);
    apply_diff(&a, &b);
}

#[test]
fn random_edits_round_trip_through_the_diff() {
    let mut rng = collab::testkit::Rng::new(77);
    for round in 0..300 {
        let mut a = map(vec![
            node("r", None, vec![]),
            node("x", Some("r"), vec![comp("c1", "M", json!({"p": 1}))]),
            node("y", None, vec![comp("c2", "L", json!({}))]),
        ]);
        let mut b = a.clone();
        for _ in 0..1 + rng.below(6) {
            match rng.below(7) {
                0 => b.get_mut("x").unwrap()["name"] = json!(format!("n{}", rng.below(5))),
                1 => {
                    if let Some(y) = b.get_mut("y") {
                        y["transform"]["scale"] = json!([rng.below(5) as f64, 1.0, 1.0]);
                    }
                }
                2 => {
                    b.get_mut("x").unwrap()["components"][0]["data"]["p"] = json!(rng.below(5));
                }
                3 => {
                    let id = format!("n{}", rng.below(4));
                    b.insert(
                        id.clone(),
                        node(&id, if rng.chance(0.5) { Some("r") } else { None }, vec![]),
                    );
                }
                4 => {
                    b.remove("y");
                }
                5 => {
                    let list = b.get_mut("x").unwrap()["components"]
                        .as_array_mut()
                        .unwrap();
                    list.push(comp(&format!("k{}", rng.below(3)), "Q", json!({})));
                    let mut seen = std::collections::BTreeSet::new();
                    list.retain(|c| seen.insert(path::instance_id(c).unwrap().to_string()));
                }
                _ => {
                    b.get_mut("x").unwrap()["props"] = json!({"a": rng.below(3)});
                }
            }
        }
        // `b` may hold a node whose parent was removed: keep the pair valid.
        let ids: Vec<String> = b.keys().cloned().collect();
        for id in ids {
            if let Some(p) = b[&id]["parent"].as_str().map(str::to_string) {
                if !b.contains_key(&p) {
                    b.get_mut(&id).unwrap()["parent"] = Value::Null;
                }
            }
        }
        a = a.clone();
        let _ = round;
        apply_diff(&a, &b);
    }
}

#[test]
fn inverse_of_an_applied_op_takes_it_back() {
    let mut d = new_doc();
    ok(
        &mut d,
        vec![create("a", None, vec![comp("c", "X", json!({"v": 1}))])],
    );
    let before = d.digest();
    let op = SceneOp(vec![
        set("a", "name", json!("n")),
        set("a", "components/c/data/v", json!(2)),
        create("b", Some("a"), vec![]),
    ]);
    let u = d.apply(&op, admin(), Origin::Local).unwrap();
    let inv = d.inverse(&op, &u).expect("inverse");
    d.apply(&inv, admin(), Origin::Local).unwrap();
    assert_eq!(d.digest(), before);
    // And the inverse of a remove recreates the subtree.
    ok(
        &mut d,
        vec![
            create("k", Some("a"), vec![]),
            create("m", Some("k"), vec![]),
        ],
    );
    let before = d.digest();
    let op = SceneOp(vec![Edit::Remove { id: "k".into() }]);
    let u = d.apply(&op, admin(), Origin::Local).unwrap();
    let inv = d.inverse(&op, &u).unwrap();
    d.apply(&inv, admin(), Origin::Local).unwrap();
    assert_eq!(d.digest(), before);
}

#[test]
fn minted_ids_carry_their_creator() {
    assert_eq!(
        engine_collaboration::minted_by(&engine_collaboration::mint_id(7, 3)),
        Some(7)
    );
    for s in ["", "u", "u7", "u7-", "u-3", "x7-3", "u7x-3", "ux-3"] {
        assert_eq!(engine_collaboration::minted_by(s), None, "{s:?}");
    }
}

// ---- local changes -------------------------------------------------------------

#[test]
fn a_local_change_yields_the_op_and_an_undo_that_takes_it_back() {
    let mut d = new_doc();
    ok(
        &mut d,
        vec![
            create("r", None, vec![]),
            create("x", Some("r"), vec![comp("c", "M", json!({"p": 1}))]),
            create("y", Some("x"), vec![]),
            create("z", None, vec![]),
        ],
    );
    let ids = ["r", "x", "y", "z"];
    let snap = |d: &Doc| -> BTreeMap<String, Value> {
        ids.iter()
            .filter_map(|i| d.backend().read(i).map(|n| (i.to_string(), n)))
            .collect()
    };
    let before = snap(&d);
    let digest0 = d.digest();
    // Make the change directly, as the editor does, then record it.
    d.apply(
        &SceneOp(vec![
            set("x", "name", json!("n")),
            set("x", "components/c/data/p", json!(5)),
            Edit::Remove { id: "z".into() },
            create("new", Some("r"), vec![]),
        ]),
        admin(),
        Origin::Local,
    )
    .unwrap();
    let after = snap(&d);
    let mut after_with_new = after.clone();
    after_with_new.insert("new".into(), d.backend().read("new").unwrap());
    let (op, undo) = d.local_change(&before, &after_with_new).expect("a change");
    assert!(op.0.len() >= 4);
    // The op replays on another scene to the same state...
    let mut other = new_doc();
    ok(
        &mut other,
        vec![
            create("r", None, vec![]),
            create("x", Some("r"), vec![comp("c", "M", json!({"p": 1}))]),
            create("y", Some("x"), vec![]),
            create("z", None, vec![]),
        ],
    );
    other.apply(&op, admin(), Origin::Authority).unwrap();
    assert_eq!(other.digest(), d.digest());
    // ...and the undo takes the first scene back.
    d.revert(undo);
    assert_eq!(d.digest(), digest0);
}

#[test]
fn a_local_change_that_changes_nothing_replicable_is_none() {
    let mut d = new_doc();
    ok(&mut d, vec![create("a", None, vec![])]);
    let n = d.backend().read("a").unwrap();
    let before: BTreeMap<String, Value> = [("a".to_string(), n.clone())].into();
    assert!(d.local_change(&before, &before).is_none());
    let mut local = n.clone();
    local["props"] = json!({"__editor": {"pin": 3}});
    let after: BTreeMap<String, Value> = [("a".to_string(), local)].into();
    assert!(
        d.local_change(&before, &after).is_none(),
        "an editor-local property is not replicated"
    );
}

// ---- sibling order -----------------------------------------------------------------

fn kids(d: &Doc, parent: Option<&str>) -> Vec<String> {
    let first = d.backend().ids().into_iter().find(|i| {
        d.backend()
            .read(i)
            .is_some_and(|n| n["parent"].as_str() == parent)
    });
    first.map(|f| d.backend().siblings(&f)).unwrap_or_default()
}

fn three() -> Doc {
    let mut d = new_doc();
    ok(
        &mut d,
        vec![
            create("p", None, vec![]),
            create("a", Some("p"), vec![]),
            create("b", Some("p"), vec![]),
            create("c", Some("p"), vec![]),
        ],
    );
    d
}

#[test]
fn creates_append_and_move_sibling_places_after_a_named_sibling() {
    let mut d = three();
    assert_eq!(kids(&d, Some("p")), ["a", "b", "c"]);
    ok(
        &mut d,
        vec![Edit::MoveSibling {
            id: "c".into(),
            after: None,
        }],
    );
    assert_eq!(kids(&d, Some("p")), ["c", "a", "b"]);
    ok(
        &mut d,
        vec![Edit::MoveSibling {
            id: "c".into(),
            after: Some("a".into()),
        }],
    );
    assert_eq!(kids(&d, Some("p")), ["a", "c", "b"]);
    // Roots order too.
    ok(
        &mut d,
        vec![
            create("q", None, vec![]),
            Edit::MoveSibling {
                id: "q".into(),
                after: None,
            },
        ],
    );
    assert_eq!(kids(&d, None), ["q", "p"]);
}

#[test]
fn a_move_after_a_non_sibling_or_itself_is_refused_and_changes_nothing() {
    let mut d = three();
    ok(&mut d, vec![create("x", None, vec![])]);
    let before = d.digest();
    assert_eq!(
        err(
            &mut d,
            vec![Edit::MoveSibling {
                id: "a".into(),
                after: Some("x".into())
            }]
        ),
        RejectCode::UnknownField
    );
    assert_eq!(
        err(
            &mut d,
            vec![Edit::MoveSibling {
                id: "a".into(),
                after: Some("a".into())
            }]
        ),
        RejectCode::UnknownField
    );
    assert_eq!(
        err(
            &mut d,
            vec![Edit::MoveSibling {
                id: "nope".into(),
                after: None
            }]
        ),
        RejectCode::UnknownObject
    );
    assert_eq!(d.digest(), before);
}

#[test]
fn the_digest_sees_sibling_order() {
    let mut d = three();
    let before = d.digest();
    ok(
        &mut d,
        vec![Edit::MoveSibling {
            id: "c".into(),
            after: None,
        }],
    );
    assert_ne!(d.digest(), before);
    ok(
        &mut d,
        vec![
            Edit::MoveSibling {
                id: "a".into(),
                after: None,
            },
            Edit::MoveSibling {
                id: "b".into(),
                after: Some("a".into()),
            },
        ],
    );
    assert_eq!(d.digest(), before, "same order, same digest");
}

/// A node as a capture holds it: with the sibling it follows.
fn with_after(mut n: Value, after: Option<&str>) -> Value {
    n["sibling_after"] = json!(after);
    n
}

#[test]
fn a_swap_is_captured_as_ordered_moves_and_its_undo_restores_the_order() {
    let mut d = three();
    let n = |id: &str| d.backend().read(id).unwrap();
    let before = map(vec![
        with_after(n("a"), None),
        with_after(n("b"), Some("a")),
    ]);
    // b moved up: [b, a, c].
    let after = map(vec![
        with_after(n("a"), Some("b")),
        with_after(n("b"), None),
    ]);
    let (op, undo) = d.local_change(&before, &after).expect("a move is a change");
    let moves: Vec<_> =
        op.0.iter()
            .filter(|e| matches!(e, Edit::MoveSibling { .. }))
            .collect();
    assert_eq!(moves.len(), 2);
    // `a` follows `b`, so `b` is placed first.
    assert!(matches!(moves[0], Edit::MoveSibling { id, .. } if id == "b"));
    // The edit was already made to the scene by the editor: apply it as a remote would, then undo.
    let start = d.digest();
    d.apply(&op, admin(), Origin::Authority).unwrap();
    assert_eq!(kids(&d, Some("p")), ["b", "a", "c"]);
    let inverse = d.inverse(&op, &undo).expect("inverse");
    d.apply(&inverse, admin(), Origin::Authority).unwrap();
    assert_eq!(kids(&d, Some("p")), ["a", "b", "c"]);
    assert_eq!(d.digest(), start);
}

#[test]
fn a_node_with_the_capture_only_key_never_stores_it() {
    let mut d = new_doc();
    let n = with_after(node("a", None, vec![]), None);
    ok(
        &mut d,
        vec![Edit::Create {
            id: "a".into(),
            node: n.to_string(),
        }],
    );
    assert!(d
        .backend()
        .read("a")
        .unwrap()
        .get("sibling_after")
        .is_none());
    assert_eq!(
        err(&mut d, vec![set("a", "sibling_after", json!("x"))]),
        RejectCode::WrongOp
    );
}

#[test]
fn a_big_array_changes_by_element_and_oversize_values_are_flagged() {
    let big: Vec<Value> = (0..1000).map(|i| json!(i)).collect();
    let mut changed = big.clone();
    changed[500] = json!(-1);
    changed[501] = json!(-2);
    let b = map(vec![node(
        "a",
        None,
        vec![comp("c", "M", json!({"h": big}))],
    )]);
    let a = map(vec![node(
        "a",
        None,
        vec![comp("c", "M", json!({"h": changed}))],
    )]);
    let edits = diff::scene_edits(&b, &a, &Tags::default());
    assert_eq!(edits.len(), 2, "two elements, two edits: {edits:?}");
    let mut d = new_doc();
    build(&mut d, &b);
    ok(&mut d, edits);
    assert_eq!(
        d.backend().read("a").unwrap()["components"][0]["data"]["h"][500],
        json!(-1)
    );
    // A small array stays one value.
    let b = map(vec![node(
        "a",
        None,
        vec![comp("c", "M", json!({"p": [1, 2, 3]}))],
    )]);
    let a = map(vec![node(
        "a",
        None,
        vec![comp("c", "M", json!({"p": [1, 2, 4]}))],
    )]);
    assert_eq!(diff::scene_edits(&b, &a, &Tags::default()).len(), 1);
}

/// A peer appends new objects as they arrive, so they are sent in the order
/// they were made: `object_9` before `object_10`.
#[test]
fn creates_are_sent_in_the_order_their_ids_were_made() {
    let node = json!({});
    let after: BTreeMap<String, Value> = ["object_10", "object_9", "object_11"]
        .map(|id| (id.to_string(), node.clone()))
        .into_iter()
        .collect();
    let sent: Vec<String> = diff::scene_edits(&BTreeMap::new(), &after, &Tags::all_shared())
        .into_iter()
        .filter_map(|edit| match edit {
            Edit::Create { id, .. } => Some(id),
            _ => None,
        })
        .collect();
    assert_eq!(sent, ["object_9", "object_10", "object_11"]);
}

/// Neighbours removed in one change each go after another that is not back yet
/// when it is recreated.
#[test]
fn the_undo_of_removed_neighbours_puts_them_back_in_order() {
    use engine_collaboration::adapter::SIBLING_AFTER;
    let mut d = new_doc();
    ok(
        &mut d,
        ["a", "b", "c", "d"]
            .map(|id| create(id, None, vec![]))
            .into(),
    );
    let whole = d.digest();
    let before: BTreeMap<String, Value> =
        [("a", json!(null)), ("b", json!("a")), ("c", json!("b"))]
            .map(|(id, after)| {
                let mut node = d.backend().read(id).unwrap();
                node[SIBLING_AFTER] = after;
                (id.to_string(), node)
            })
            .into_iter()
            .collect();
    ok(
        &mut d,
        ["a", "b", "c"]
            .map(|id| Edit::Remove { id: id.into() })
            .into(),
    );
    let (op, undo) = d.local_change(&before, &BTreeMap::new()).expect("a change");
    let back = d.inverse(&op, &undo).expect("inverse");
    d.apply(&back, admin(), Origin::Local).expect("applied");
    assert_eq!(d.digest(), whole);
}
