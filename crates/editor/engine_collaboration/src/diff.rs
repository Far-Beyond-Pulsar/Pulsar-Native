//! The edits that turn one state of the scene into another: what a local
//! command becomes on the wire, and how an undo is expressed.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::ops::Edit;
use crate::path::{escape, instance_id, INSTANCE_ID};
use crate::tags::Tags;

/// Arrays up to this long are one value (a position, a colour).
const SMALL_ARRAY: usize = 32;
/// A longer array that changed in at most this many places is sent per element.
pub const ARRAY_ELEMENT_EDITS: usize = 64;

fn parent_of(n: &Value) -> Option<&str> {
    n.get("parent").and_then(Value::as_str)
}

fn join(prefix: &str, key: &str) -> String {
    if prefix.is_empty() {
        escape(key)
    } else {
        format!("{prefix}/{}", escape(key))
    }
}

/// Leaf edits between two JSON values under `prefix`: objects recurse, every
/// other value (numbers, strings, arrays such as a position) is one leaf.
fn value_edits(
    id: &str,
    prefix: &str,
    before: &Value,
    after: &Value,
    tags: &Tags,
    out: &mut Vec<Edit>,
) {
    match (before, after) {
        (Value::Object(b), Value::Object(a)) => {
            for (k, av) in a {
                let path = join(prefix, k);
                match b.get(k) {
                    Some(bv) if bv == av => {}
                    Some(bv) => value_edits(id, &path, bv, av, tags, out),
                    None => {
                        if tags.replicates(&path) {
                            out.push(Edit::Set {
                                id: id.into(),
                                path,
                                value: av.to_string(),
                            });
                        }
                    }
                }
            }
            for k in b.keys() {
                if !a.contains_key(k) {
                    let path = join(prefix, k);
                    if tags.replicates(&path) {
                        out.push(Edit::Unset {
                            id: id.into(),
                            path,
                        });
                    }
                }
            }
        }
        (Value::Array(b), Value::Array(a))
            if b.len() == a.len()
                && a.len() > SMALL_ARRAY
                && b.iter().zip(a).filter(|(x, y)| x != y).count() <= ARRAY_ELEMENT_EDITS =>
        {
            // A long array that changed in a few places (a sculpt stroke, a
            // list of weights) is sent as those elements, not whole.
            for (i, (bv, av)) in b.iter().zip(a).enumerate() {
                if bv != av {
                    value_edits(id, &join(prefix, &i.to_string()), bv, av, tags, out);
                }
            }
        }
        _ if before == after => {}
        _ => {
            if tags.replicates(prefix) {
                out.push(Edit::Set {
                    id: id.into(),
                    path: prefix.into(),
                    value: after.to_string(),
                });
            }
        }
    }
}

fn component_ids(n: &Value) -> Vec<String> {
    n.get("components")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|c| instance_id(c).map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

fn component<'a>(n: &'a Value, iid: &str) -> Option<&'a Value> {
    n.get("components")?
        .as_array()?
        .iter()
        .find(|c| instance_id(c) == Some(iid))
}

fn after_of(order: &[String], idx: usize) -> Option<String> {
    idx.checked_sub(1).map(|i| order[i].clone())
}

/// The edits taking object `id` from `before` to `after` (either may be
/// absent: a create or a remove).
pub fn node_edits(
    id: &str,
    before: Option<&Value>,
    after: Option<&Value>,
    tags: &Tags,
) -> Vec<Edit> {
    let mut out = Vec::new();
    match (before, after) {
        (None, None) => {}
        (None, Some(a)) => out.push(Edit::Create {
            id: id.into(),
            node: a.to_string(),
        }),
        (Some(_), None) => out.push(Edit::Remove { id: id.into() }),
        (Some(b), Some(a)) => {
            if parent_of(b) != parent_of(a) {
                out.push(Edit::Reparent {
                    id: id.into(),
                    parent: parent_of(a).map(str::to_string),
                });
            }
            // Fields other than identity, hierarchy and components.
            let skip = [
                "id",
                "children",
                "parent",
                "components",
                crate::adapter::SIBLING_AFTER,
            ];
            if let (Some(bm), Some(am)) = (b.as_object(), a.as_object()) {
                let strip = |m: &serde_json::Map<String, Value>| {
                    Value::Object(
                        m.iter()
                            .filter(|(k, _)| !skip.contains(&k.as_str()))
                            .map(|(k, v)| (k.clone(), v.clone()))
                            .collect(),
                    )
                };
                value_edits(id, "", &strip(bm), &strip(am), tags, &mut out);
            }
            component_edits(id, b, a, tags, &mut out);
            if parent_of(b) == parent_of(a) {
                let key = crate::adapter::SIBLING_AFTER;
                if let (Some(bs), Some(as_)) = (b.get(key), a.get(key)) {
                    if bs != as_ {
                        out.push(Edit::MoveSibling {
                            id: id.into(),
                            after: as_.as_str().map(str::to_string),
                        });
                    }
                }
            }
        }
    }
    out
}

fn component_edits(id: &str, b: &Value, a: &Value, tags: &Tags, out: &mut Vec<Edit>) {
    let old = component_ids(b);
    let new = component_ids(a);
    let class = |n: &Value, iid: &str| component(n, iid).and_then(|c| c.get("class_name")).cloned();
    // A class change is a replacement.
    let replaced: BTreeSet<&String> = new
        .iter()
        .filter(|i| old.contains(i) && class(b, i) != class(a, i))
        .collect();
    let mut cur: Vec<String> = Vec::new();
    for iid in &old {
        if !new.contains(iid) || replaced.contains(iid) {
            out.push(Edit::RemoveComponent {
                id: id.into(),
                instance: iid.clone(),
            });
        } else {
            cur.push(iid.clone());
        }
    }
    for (i, iid) in new.iter().enumerate() {
        if let Some(pos) = cur.iter().position(|c| c == iid) {
            if pos != i {
                let c = cur.remove(pos);
                cur.insert(i.min(cur.len()), c);
                out.push(Edit::MoveComponent {
                    id: id.into(),
                    instance: iid.clone(),
                    after: after_of(&new, i),
                });
            }
            // Same component: its enabled flag and data.
            let (bc, ac) = (component(b, iid), component(a, iid));
            if let (Some(bc), Some(ac)) = (bc, ac) {
                let base = format!("components/{}", escape(iid));
                if bc.get("enabled") != ac.get("enabled") {
                    if let Some(v) = ac.get("enabled") {
                        let p = format!("{base}/enabled");
                        if tags.replicates(&p) {
                            out.push(Edit::Set {
                                id: id.into(),
                                path: p,
                                value: v.to_string(),
                            });
                        }
                    }
                }
                if let (Some(bd), Some(ad)) = (bc.get("data"), ac.get("data")) {
                    let strip = |v: &Value| match v {
                        Value::Object(m) => Value::Object(
                            m.iter()
                                .filter(|(k, _)| k.as_str() != INSTANCE_ID)
                                .map(|(k, v)| (k.clone(), v.clone()))
                                .collect(),
                        ),
                        other => other.clone(),
                    };
                    let start = out.len();
                    value_edits(
                        id,
                        &format!("{base}/data"),
                        &strip(bd),
                        &strip(ad),
                        tags,
                        out,
                    );
                    // A whole-value change of `data` itself is one leaf: fine as is.
                    let _ = start;
                }
            }
        } else if let Some(c) = component(a, iid) {
            let at = i.min(cur.len());
            cur.insert(at, iid.clone());
            out.push(Edit::AddComponent {
                id: id.into(),
                after: after_of(&new, i),
                component: c.to_string(),
            });
        }
    }
}

fn depth(map: &BTreeMap<String, Value>, id: &str) -> usize {
    let mut d = 0;
    let mut cur = map.get(id).and_then(parent_of);
    while let Some(p) = cur {
        d += 1;
        if d > 10_000 {
            break;
        }
        cur = map.get(p).and_then(parent_of);
    }
    d
}

/// The edits taking a set of objects from `before` to `after` (maps of id to
/// node): creates parents first, then field edits, then removes of the
/// top-most removed objects (a remove takes its subtree).
pub fn scene_edits(
    before: &BTreeMap<String, Value>,
    after: &BTreeMap<String, Value>,
    tags: &Tags,
) -> Vec<Edit> {
    let mut out = Vec::new();
    let mut created: Vec<&String> = after.keys().filter(|k| !before.contains_key(*k)).collect();
    // A peer appends each new object as it arrives. Ids end in a running
    // number, so by length first they arrive in the order they were made.
    created.sort_by_key(|k| (depth(after, k), k.len(), (*k).clone()));
    for id in created {
        out.extend(node_edits(id, None, after.get(id), tags));
    }
    for (id, b) in before {
        if let Some(a) = after.get(id) {
            out.extend(node_edits(id, Some(b), Some(a), tags));
        }
    }
    out = order_moves(out);
    let removed: BTreeSet<&String> = before.keys().filter(|k| !after.contains_key(*k)).collect();
    for id in &removed {
        // Skip an object whose ancestor is also removed.
        let mut p = before.get(*id).and_then(parent_of);
        let mut covered = false;
        while let Some(parent) = p {
            if removed.contains(&parent.to_string()) {
                covered = true;
                break;
            }
            p = before.get(parent).and_then(parent_of);
        }
        if !covered {
            out.push(Edit::Remove { id: (*id).clone() });
        }
    }
    out
}

/// Sibling moves go after every other edit, each after the move it follows:
/// placing an object right after a sibling that has not reached its place yet
/// would leave it behind when that sibling moves on.
pub fn order_moves(edits: Vec<Edit>) -> Vec<Edit> {
    let (mut moves, mut rest): (Vec<Edit>, Vec<Edit>) = edits
        .into_iter()
        .partition(|e| matches!(e, Edit::MoveSibling { .. }));
    let moved: BTreeSet<String> = moves
        .iter()
        .filter_map(|e| {
            if let Edit::MoveSibling { id, .. } = e {
                Some(id.clone())
            } else {
                None
            }
        })
        .collect();
    let mut placed: BTreeSet<String> = BTreeSet::new();
    while !moves.is_empty() {
        let ready = moves.iter().position(|e| match e {
            Edit::MoveSibling { after: Some(a), .. } => !moved.contains(a) || placed.contains(a),
            _ => true,
        });
        let e = moves.remove(ready.unwrap_or(0));
        if let Edit::MoveSibling { id, .. } = &e {
            placed.insert(id.clone());
        }
        rest.push(e);
    }
    rest
}

/// Why `edits` cannot travel as one op, if they cannot: more edits than an op
/// holds, or a value over the wire bound ([`crate::ops::MAX_JSON_LEN`]). Such a
/// change is not replicated by the log; the host's digest repairs the others
/// (guest to host: nothing does, so the caller reports it).
pub fn unsendable(edits: &[Edit]) -> Option<String> {
    if edits.len() > crate::ops::MAX_EDITS {
        return Some(format!(
            "{} edits in one change (an op holds {})",
            edits.len(),
            crate::ops::MAX_EDITS
        ));
    }
    for e in edits {
        let (what, len) = match e {
            Edit::Create { id, node } => (id.as_str(), node.len()),
            Edit::Set { id, value, .. } => (id.as_str(), value.len()),
            Edit::AddComponent { id, component, .. } => (id.as_str(), component.len()),
            _ => continue,
        };
        if len > crate::ops::MAX_JSON_LEN {
            return Some(format!(
                "a value of {len} bytes on '{what}' (the bound is {})",
                crate::ops::MAX_JSON_LEN
            ));
        }
    }
    None
}

/// The edits taking a component instance's data (without its instance id) from
/// `before` to `after`. With a `before`, the leaves that differ (a long array
/// that changed in a few places is sent per element); without one, one edit
/// per top-level key, so no single value is bigger than it has to be.
pub fn data_edits(
    id: &str,
    base: &str,
    before: Option<&Value>,
    after: &Value,
    tags: &Tags,
    out: &mut Vec<Edit>,
) {
    match (before, after) {
        (Some(b), a) => value_edits(id, base, b, a, tags, out),
        (None, Value::Object(m)) => {
            for (k, v) in m {
                let path = join(base, k);
                if tags.replicates(&path) {
                    out.push(Edit::Set {
                        id: id.into(),
                        path,
                        value: v.to_string(),
                    });
                }
            }
        }
        (None, a) => {
            if tags.replicates(base) {
                out.push(Edit::Set {
                    id: id.into(),
                    path: base.into(),
                    value: a.to_string(),
                });
            }
        }
    }
}
