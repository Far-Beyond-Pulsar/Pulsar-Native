//! Paths into a node: `name`, `transform/position`, `props/<key>`,
//! `components/<instance id>/data/<key>/...`. A segment escapes `/` as `~1`
//! and `~` as `~0`. An array is indexed by number, except `components`, whose
//! members are named by the `__instance_id` in their data.

use collab::{Reject, RejectCode};
use serde_json::Value;

pub const MAX_PATH_LEN: usize = 256;
pub const MAX_DEPTH: usize = 12;
pub const INSTANCE_ID: &str = "__instance_id";

fn bad() -> Reject {
    Reject::new(RejectCode::BadValue)
}

pub fn escape(seg: &str) -> String {
    seg.replace('~', "~0").replace('/', "~1")
}

fn unescape(seg: &str) -> Option<String> {
    let mut out = String::with_capacity(seg.len());
    let mut it = seg.chars();
    while let Some(c) = it.next() {
        if c == '~' {
            match it.next() {
                Some('0') => out.push('~'),
                Some('1') => out.push('/'),
                _ => return None,
            }
        } else {
            out.push(c);
        }
    }
    Some(out)
}

/// Split a path into segments. Fails on an empty path or segment, a bad
/// escape, or a path over the length/depth limits.
pub fn split(path: &str) -> Result<Vec<String>, Reject> {
    if path.is_empty() || path.len() > MAX_PATH_LEN {
        return Err(bad());
    }
    let segs: Vec<String> = path
        .split('/')
        .map(unescape)
        .collect::<Option<_>>()
        .ok_or_else(bad)?;
    if segs.len() > MAX_DEPTH || segs.iter().any(|s| s.is_empty()) {
        return Err(bad());
    }
    Ok(segs)
}

/// The instance id of a component value, if it has one.
pub fn instance_id(component: &Value) -> Option<&str> {
    component.get("data")?.get(INSTANCE_ID)?.as_str()
}

fn component_index(node: &Value, iid: &str) -> Option<usize> {
    node.get("components")?
        .as_array()?
        .iter()
        .position(|c| instance_id(c) == Some(iid))
}

/// Paths an edit may not name: identity, derived data, and structure that has
/// an edit of its own.
pub fn protected(segs: &[String]) -> bool {
    match segs[0].as_str() {
        "id" | "children" | "parent" | "sibling_after" => true,
        "components" => {
            // Only inside one component, and never its identity.
            segs.len() < 3
                || (segs[2] == "data" && segs.get(3).map(String::as_str) == Some(INSTANCE_ID))
                || segs[2] == "class_name"
        }
        _ => false,
    }
}

fn step<'a>(cur: &'a mut Value, seg: &str, top: bool) -> Option<&'a mut Value> {
    match cur {
        Value::Object(m) => m.get_mut(seg),
        Value::Array(a) if !top => seg.parse::<usize>().ok().and_then(|i| a.get_mut(i)),
        _ => None,
    }
}

fn walk<'a>(node: &'a mut Value, segs: &[String]) -> Option<&'a mut Value> {
    let mut cur = node;
    let mut i = 0;
    while i < segs.len() {
        if i == 0 && segs[0] == "components" {
            let idx = component_index(cur, segs.get(1)?)?;
            cur = cur.get_mut("components")?.get_mut(idx)?;
            i += 2;
            continue;
        }
        cur = step(cur, &segs[i], false)?;
        i += 1;
    }
    Some(cur)
}

/// The value at `segs`, or `None` when absent.
pub fn get<'a>(node: &'a Value, segs: &[String]) -> Option<&'a Value> {
    // Walk on a clone of the pointer chain only; reads never mutate.
    let mut cur = node;
    let mut i = 0;
    while i < segs.len() {
        if i == 0 && segs[0] == "components" {
            let idx = component_index(cur, segs.get(1)?)?;
            cur = cur.get("components")?.get(idx)?;
            i += 2;
            continue;
        }
        cur = match cur {
            Value::Object(m) => m.get(&segs[i])?,
            Value::Array(a) => a.get(segs[i].parse::<usize>().ok()?)?,
            _ => return None,
        };
        i += 1;
    }
    Some(cur)
}

/// Set the value at `segs`; every container but the last key must exist. A
/// key may be added to an object; an array element may only be replaced.
/// Returns the old value (`None` when the key was new).
pub fn set(node: &mut Value, segs: &[String], value: Value) -> Result<Option<Value>, Reject> {
    let (last, parent_segs) = segs.split_last().ok_or_else(bad)?;
    // `components/<iid>` as a whole is not a settable leaf.
    if segs[0] == "components" && segs.len() < 3 {
        return Err(bad());
    }
    let parent = if parent_segs.is_empty() {
        Some(&mut *node)
    } else {
        walk(node, parent_segs)
    };
    match parent {
        Some(Value::Object(m)) => Ok(m.insert(last.clone(), value)),
        Some(Value::Array(a)) => {
            let i: usize = last.parse().map_err(|_| bad())?;
            let slot = a
                .get_mut(i)
                .ok_or_else(|| Reject::new(RejectCode::UnknownField))?;
            Ok(Some(std::mem::replace(slot, value)))
        }
        _ => Err(Reject::new(RejectCode::UnknownField)),
    }
}

/// Remove the key at `segs` (an object key only). Returns the old value.
pub fn unset(node: &mut Value, segs: &[String]) -> Result<Option<Value>, Reject> {
    let (last, parent_segs) = segs.split_last().ok_or_else(bad)?;
    let parent = if parent_segs.is_empty() {
        Some(&mut *node)
    } else {
        walk(node, parent_segs)
    };
    match parent {
        Some(Value::Object(m)) => Ok(m.remove(last)),
        _ => Err(Reject::new(RejectCode::UnknownField)),
    }
}

/// Canonical bytes of a value: object keys sorted, no whitespace. Two peers
/// holding equal values produce equal bytes whatever order their maps keep.
pub fn canonical(v: &Value, out: &mut Vec<u8>) {
    match v {
        Value::Object(m) => {
            out.push(b'{');
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            for (i, k) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                out.extend_from_slice(Value::String(k.clone()).to_string().as_bytes());
                out.push(b':');
                canonical(&m[k], out);
            }
            out.push(b'}');
        }
        Value::Array(a) => {
            out.push(b'[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(b',');
                }
                canonical(x, out);
            }
            out.push(b']');
        }
        other => out.extend_from_slice(other.to_string().as_bytes()),
    }
}
