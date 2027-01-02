//! [`SceneAdapter`]: the scene as a [`DocumentAdapter`].

use std::collections::BTreeSet;

use collab::codec::fnv64;
use collab::statedoc::OBJECT_FIELD;
use collab::{
    Actor, DecodeError, DocumentAdapter, FieldKey, Mode, ObjectId, Origin, Policy, Reader, Reject,
    RejectCode, Role, Touch, Writer,
};
use serde_json::Value;

use crate::backend::{ApplyScope, SceneBackend};
use crate::ops::{Edit, SceneOp, MAX_EDITS, MAX_ID_LEN, MAX_JSON_LEN, MAX_PLUGIN_DATA};
use crate::path::{self, canonical, instance_id};
use crate::tags::Tags;

/// Most plugin state entries a snapshot carries.
const MAX_PLUGIN_STATE: usize = 64 * 1024;

/// Bounds on what an op or a snapshot may make the scene hold.
#[derive(Clone, Copy, Debug)]
pub struct SceneLimits {
    pub max_objects: usize,
    pub max_components: usize,
    /// Most objects one `Remove` may take with it.
    pub max_subtree: usize,
}

impl Default for SceneLimits {
    fn default() -> Self {
        SceneLimits {
            max_objects: 1_000_000,
            max_components: 512,
            max_subtree: 200_000,
        }
    }
}

enum Step {
    Created(String),
    Replaced(String, Value),
    /// Removed objects, parents first.
    Removed(Vec<Gone>),
    /// Moved among its siblings: the sibling it followed before.
    Placed(String, Option<String>),
    /// A plugin's change, with the data that takes it back.
    Plugin(String, String, Vec<u8>),
}

/// What takes an applied op back out.
/// A removed object: its node and the sibling it followed (`None`: not known;
/// `Some(None)`: it was first).
type Gone = (String, Value, Option<Option<String>>);

pub struct SceneUndo(Vec<Step>);

impl SceneUndo {
    /// An undo that takes nothing back: for a change that is shared but is
    /// not a step of anyone's history (a streamed or detected edit).
    pub fn none() -> Self {
        SceneUndo(Vec::new())
    }
}

/// A plugin's change already made to the backend ([`crate::Edit::Plugin`]).
#[derive(Clone, Debug)]
pub struct PluginChange {
    pub id: String,
    pub kind: String,
    /// What was done.
    pub data: Vec<u8>,
    /// What takes it back.
    pub inverse: Vec<u8>,
}

/// `changes` as one op to send and what takes it back.
pub fn plugin_changes(changes: Vec<PluginChange>) -> (SceneOp, SceneUndo) {
    let mut edits = Vec::with_capacity(changes.len());
    let mut steps = Vec::with_capacity(changes.len());
    for change in changes {
        steps.push(Step::Plugin(
            change.id.clone(),
            change.kind.clone(),
            change.inverse,
        ));
        edits.push(Edit::Plugin {
            id: change.id,
            kind: change.kind,
            data: change.data,
        });
    }
    (SceneOp(edits), SceneUndo(steps))
}

pub struct SceneAdapter<B: SceneBackend> {
    backend: B,
    tags: Tags,
    limits: SceneLimits,
}

fn bad() -> Reject {
    Reject::new(RejectCode::BadValue)
}

fn unknown() -> Reject {
    Reject::new(RejectCode::UnknownObject)
}

pub fn obj_key(id: &str) -> ObjectId {
    ObjectId {
        owner: 0,
        n: fnv64(id.as_bytes()),
    }
}

fn field_key(id: &str, path: &str) -> FieldKey {
    FieldKey {
        obj: obj_key(id),
        field: (fnv64(path.as_bytes()) % 0xFFFE) as u16,
    }
}

fn check_id(id: &str) -> Result<(), Reject> {
    if id.is_empty() || id.len() > MAX_ID_LEN || id.chars().any(char::is_control) {
        return Err(bad());
    }
    Ok(())
}

fn parse(s: &str) -> Result<Value, Reject> {
    if s.len() > MAX_JSON_LEN {
        return Err(Reject::new(RejectCode::TooLarge));
    }
    serde_json::from_str(s).map_err(|_| bad())
}

impl<B: SceneBackend> SceneAdapter<B> {
    pub fn new(backend: B, tags: Tags) -> Self {
        SceneAdapter {
            backend,
            tags,
            limits: SceneLimits::default(),
        }
    }

    pub fn with_limits(mut self, limits: SceneLimits) -> Self {
        self.limits = limits;
        self
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    /// The backend, for a local edit already made to the live scene.
    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    pub fn tags(&self) -> &Tags {
        &self.tags
    }

    fn node(&self, id: &str) -> Result<Value, Reject> {
        self.backend.read(id).ok_or_else(unknown)
    }

    /// Write `node` over the object, all of it or none: a write that fails may
    /// have done a part, such as taking the components off before it found
    /// that the new ones cannot be put on.
    fn put(&mut self, id: &str, node: &Value) -> Result<(), Reject> {
        let old = self.backend.read(id);
        self.backend.write(id, &stripped(node)).map_err(|_| {
            match old {
                Some(old) => {
                    let _ = self.backend.write(id, &stripped(&old));
                }
                None => {
                    self.backend.remove(id);
                }
            }
            Reject::new(RejectCode::Internal)
        })
    }

    /// Policy checks every edit of a path makes, for local, authority and (to
    /// a lesser extent) remote origin.
    fn check_path(
        &self,
        segs: &[String],
        path_str: &str,
        actor: Actor,
        origin: Origin,
    ) -> Result<(), Reject> {
        if path::protected(segs) {
            return Err(Reject::new(RejectCode::WrongOp));
        }
        let p = self.tags.policy(path_str);
        if matches!(p.mode, Mode::Local | Mode::PresenceOnly) {
            return Err(Reject::new(RejectCode::NotReplicated));
        }
        if origin != Origin::Remote {
            if p.mode == Mode::HostOnly && actor.role < Role::Admin {
                return Err(Reject::new(RejectCode::HostOnly));
            }
            if actor.role < p.min_role {
                return Err(Reject::new(RejectCode::Unauthorized));
            }
        }
        Ok(())
    }

    fn validate_node(&self, id: &str, node: &mut Value) -> Result<(), Reject> {
        let Value::Object(m) = node else {
            return Err(bad());
        };
        match m.get("id").and_then(Value::as_str) {
            Some(n) if n == id => {}
            _ => return Err(bad()),
        }
        m.remove("children");
        m.remove(SIBLING_AFTER);
        if !m.get("components").is_some_and(Value::is_array) {
            m.insert("components".into(), Value::Array(Vec::new()));
        }
        let comps = m["components"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        if comps.len() > self.limits.max_components {
            return Err(Reject::new(RejectCode::TooLarge));
        }
        let mut seen = BTreeSet::new();
        for c in comps {
            match instance_id(c) {
                Some(iid) if !iid.is_empty() && iid.len() <= MAX_ID_LEN && seen.insert(iid) => {}
                _ => return Err(bad()),
            }
            if !c.get("class_name").is_some_and(Value::is_string) {
                return Err(bad());
            }
        }
        match m.get("parent") {
            None | Some(Value::Null) => {
                m.insert("parent".into(), Value::Null);
            }
            Some(Value::String(p)) => {
                if p == id || !self.backend_has(p) {
                    return Err(unknown());
                }
            }
            _ => return Err(bad()),
        }
        Ok(())
    }

    fn backend_has(&self, id: &str) -> bool {
        self.backend.read(id).is_some()
    }

    fn is_descendant(&self, candidate: &str, of: &str) -> bool {
        let mut cur = Some(candidate.to_string());
        for _ in 0..self.limits.max_subtree {
            let Some(c) = cur else { return false };
            if c == of {
                return true;
            }
            cur = self
                .backend
                .read(&c)
                .and_then(|n| n.get("parent").and_then(Value::as_str).map(str::to_string));
        }
        true
    }

    fn apply_edit(
        &mut self,
        edit: &Edit,
        actor: Actor,
        origin: Origin,
        undo: &mut Vec<Step>,
    ) -> Result<(), Reject> {
        match edit {
            Edit::Create { id, node } => {
                check_id(id)?;
                if self.backend_has(id) {
                    return Err(Reject::new(RejectCode::Exists));
                }
                if self.backend.len() >= self.limits.max_objects {
                    return Err(Reject::new(RejectCode::TooLarge));
                }
                let mut n = parse(node)?;
                self.validate_node(id, &mut n)?;
                self.put(id, &n)?;
                undo.push(Step::Created(id.clone()));
            }
            Edit::Remove { id } => {
                let root = self.node(id)?;
                let root_pred = {
                    let sibs = self.backend.siblings(id);
                    sibs.iter()
                        .position(|s| s == id)
                        .map(|p| p.checked_sub(1).map(|q| sibs[q].clone()))
                };
                let mut all: Vec<Gone> = vec![(id.clone(), root, root_pred)];
                let mut i = 0;
                while i < all.len() {
                    if all.len() > self.limits.max_subtree {
                        return Err(Reject::new(RejectCode::TooLarge));
                    }
                    let kids = self.backend.children(&all[i].0);
                    let mut prev: Option<String> = None;
                    for k in kids {
                        if let Some(n) = self.backend.read(&k) {
                            all.push((k.clone(), n, Some(prev.clone())));
                            prev = Some(k);
                        }
                    }
                    i += 1;
                }
                for (k, _, _) in all.iter().rev() {
                    self.backend.remove(k);
                }
                undo.push(Step::Removed(all));
            }
            Edit::Set { id, path: p, value } => {
                let segs = path::split(p)?;
                self.check_path(&segs, p, actor, origin)?;
                let value = parse(value)?;
                let mut n = self.node(id)?;
                let old = n.clone();
                path::set(&mut n, &segs, value)?;
                self.put(id, &n)?;
                undo.push(Step::Replaced(id.clone(), old));
            }
            Edit::Unset { id, path: p } => {
                let segs = path::split(p)?;
                self.check_path(&segs, p, actor, origin)?;
                let mut n = self.node(id)?;
                let old = n.clone();
                if path::unset(&mut n, &segs)?.is_none() {
                    return Err(Reject::new(RejectCode::UnknownField));
                }
                self.put(id, &n)?;
                undo.push(Step::Replaced(id.clone(), old));
            }
            Edit::Reparent { id, parent } => {
                let mut n = self.node(id)?;
                if let Some(p) = parent {
                    if !self.backend_has(p) {
                        return Err(unknown());
                    }
                    if self.is_descendant(p, id) {
                        return Err(bad());
                    }
                }
                let old = n.clone();
                if old.get("parent").and_then(Value::as_str) != parent.as_deref() {
                    // A reparent appends: remember the place it leaves. Pushed first, so a
                    // revert (which runs backwards) puts the parent back and then the place.
                    let sibs = self.backend.siblings(id);
                    if let Some(p) = sibs.iter().position(|s| s == id) {
                        undo.push(Step::Placed(
                            id.clone(),
                            p.checked_sub(1).map(|q| sibs[q].clone()),
                        ));
                    }
                }
                n["parent"] = parent.clone().map_or(Value::Null, Value::String);
                self.put(id, &n)?;
                undo.push(Step::Replaced(id.clone(), old));
            }
            Edit::AddComponent {
                id,
                after,
                component,
            } => {
                let c = parse(component)?;
                let Some(iid) = instance_id(&c).map(str::to_string) else {
                    return Err(bad());
                };
                if iid.is_empty()
                    || iid.len() > MAX_ID_LEN
                    || !c.get("class_name").is_some_and(Value::is_string)
                {
                    return Err(bad());
                }
                let mut n = self.node(id)?;
                let old = n.clone();
                let list = n
                    .get_mut("components")
                    .and_then(Value::as_array_mut)
                    .ok_or_else(bad)?;
                if list.len() >= self.limits.max_components {
                    return Err(Reject::new(RejectCode::TooLarge));
                }
                if list.iter().any(|x| instance_id(x) == Some(&iid)) {
                    return Err(Reject::new(RejectCode::Exists));
                }
                let at = match after {
                    None => 0,
                    Some(a) => {
                        list.iter()
                            .position(|x| instance_id(x) == Some(a))
                            .ok_or_else(|| Reject::new(RejectCode::UnknownField))?
                            + 1
                    }
                };
                list.insert(at, c);
                self.put(id, &n)?;
                undo.push(Step::Replaced(id.clone(), old));
            }
            Edit::RemoveComponent { id, instance } => {
                let mut n = self.node(id)?;
                let old = n.clone();
                let list = n
                    .get_mut("components")
                    .and_then(Value::as_array_mut)
                    .ok_or_else(bad)?;
                let at = list
                    .iter()
                    .position(|x| instance_id(x) == Some(instance))
                    .ok_or_else(|| Reject::new(RejectCode::UnknownField))?;
                list.remove(at);
                self.put(id, &n)?;
                undo.push(Step::Replaced(id.clone(), old));
            }
            Edit::MoveComponent {
                id,
                instance,
                after,
            } => {
                let mut n = self.node(id)?;
                let old = n.clone();
                let list = n
                    .get_mut("components")
                    .and_then(Value::as_array_mut)
                    .ok_or_else(bad)?;
                let at = list
                    .iter()
                    .position(|x| instance_id(x) == Some(instance))
                    .ok_or_else(|| Reject::new(RejectCode::UnknownField))?;
                let c = list.remove(at);
                let to = match after {
                    None => 0,
                    Some(a) => {
                        list.iter()
                            .position(|x| instance_id(x) == Some(a))
                            .ok_or_else(|| Reject::new(RejectCode::UnknownField))?
                            + 1
                    }
                };
                list.insert(to, c);
                self.put(id, &n)?;
                undo.push(Step::Replaced(id.clone(), old));
            }
            Edit::MoveSibling { id, after } => {
                self.check_path(&["order".to_string()], "order", actor, origin)?;
                self.node(id)?;
                let sibs = self.backend.siblings(id);
                let pos = sibs.iter().position(|s| s == id).ok_or_else(unknown)?;
                let old_after = pos.checked_sub(1).map(|p| sibs[p].clone());
                if let Some(a) = after {
                    if a == id || !sibs.contains(a) {
                        return Err(Reject::new(RejectCode::UnknownField));
                    }
                }
                if old_after != *after {
                    self.backend
                        .place(id, after.as_deref())
                        .map_err(|_| Reject::new(RejectCode::Internal))?;
                }
                undo.push(Step::Placed(id.clone(), old_after));
            }
            Edit::Plugin { id, kind, data } => {
                self.node(id)?;
                let inverse = self
                    .backend
                    .plugin_apply(id, kind, data)
                    .map_err(|_| bad())?;
                if !inverse.is_empty() {
                    undo.push(Step::Plugin(id.clone(), kind.clone(), inverse));
                }
            }
        }
        Ok(())
    }

    fn revert_steps(&mut self, steps: Vec<Step>) {
        for step in steps.into_iter().rev() {
            match step {
                Step::Created(id) => {
                    self.backend.remove(&id);
                }
                Step::Replaced(id, node) => {
                    let _ = self.backend.write(&id, &stripped(&node));
                }
                Step::Removed(nodes) => {
                    for (id, node, pred) in nodes {
                        let _ = self.backend.write(&id, &stripped(&node));
                        if let Some(p) = pred {
                            let _ = self.backend.place(&id, p.as_deref());
                        }
                    }
                }
                Step::Placed(id, after) => {
                    let _ = self.backend.place(&id, after.as_deref());
                }
                Step::Plugin(id, kind, inverse) => {
                    let _ = self.backend.plugin_apply(&id, &kind, &inverse);
                }
            }
        }
    }
}

impl<B: SceneBackend> DocumentAdapter for SceneAdapter<B> {
    type Op = SceneOp;
    type Undo = SceneUndo;

    fn touched(&self, op: &SceneOp, out: &mut Vec<Touch>) -> Result<(), Reject> {
        if op.0.is_empty() || op.0.len() > MAX_EDITS {
            return Err(bad());
        }
        let structural = |id: &str| Touch {
            key: FieldKey {
                obj: obj_key(id),
                field: OBJECT_FIELD,
            },
            policy: Policy::SHARED,
            structural: true,
        };
        for e in &op.0 {
            match e {
                Edit::Create { id, .. } => {
                    check_id(id)?;
                    out.push(structural(id));
                    continue;
                }
                Edit::Remove { id }
                | Edit::Reparent { id, .. }
                | Edit::AddComponent { id, .. }
                | Edit::RemoveComponent { id, .. }
                | Edit::MoveComponent { id, .. }
                | Edit::MoveSibling { id, .. }
                | Edit::Set { id, .. }
                | Edit::Unset { id, .. }
                | Edit::Plugin { id, .. } => {
                    // Existence is `apply`'s to check: a local edit is recorded after
                    // it already ran, so a removed object is gone by now.
                    check_id(id)?;
                }
            }
            match e {
                Edit::Set { id, path: p, .. } | Edit::Unset { id, path: p } => {
                    let segs = path::split(p)?;
                    if path::protected(&segs) {
                        return Err(Reject::new(RejectCode::WrongOp));
                    }
                    out.push(Touch {
                        key: field_key(id, p),
                        policy: self.tags.policy(p),
                        structural: false,
                    });
                }
                Edit::Remove { id }
                | Edit::Reparent { id, .. }
                | Edit::AddComponent { id, .. }
                | Edit::RemoveComponent { id, .. }
                | Edit::MoveComponent { id, .. } => out.push(structural(id)),
                Edit::MoveSibling { id, .. } => out.push(Touch {
                    key: field_key(id, "@order"),
                    policy: self.tags.policy("order"),
                    structural: false,
                }),
                Edit::Plugin { id, kind, .. } => out.push(Touch {
                    key: field_key(id, &format!("@{kind}")),
                    policy: Policy::SHARED,
                    structural: false,
                }),
                Edit::Create { .. } => {}
            }
        }
        Ok(())
    }

    fn apply(&mut self, op: &SceneOp, actor: Actor, origin: Origin) -> Result<SceneUndo, Reject> {
        if op.0.is_empty() || op.0.len() > MAX_EDITS {
            return Err(bad());
        }
        let mut steps = Vec::new();
        let scope = ApplyScope {
            remote: matches!(origin, Origin::Remote | Origin::Authority),
            transform_only: op.0.iter().all(|e| matches!(e, Edit::Set { path, .. } if path == "transform" || path.starts_with("transform/"))),
        };
        self.backend.applying(Some(scope));
        for e in &op.0 {
            if let Err(r) = self.apply_edit(e, actor, origin, &mut steps) {
                self.backend.applying(None);
                self.revert_steps(steps);
                return Err(r);
            }
        }
        self.backend.applying(None);
        Ok(SceneUndo(steps))
    }

    fn revert(&mut self, undo: SceneUndo) {
        self.revert_steps(undo.0);
    }

    fn coalesce(prev: &SceneOp, next: &SceneOp) -> Option<SceneOp> {
        match (prev.0.as_slice(), next.0.as_slice()) {
            (
                [Edit::Set {
                    id: a, path: pa, ..
                }],
                [Edit::Set {
                    id: b, path: pb, ..
                }],
            ) if a == b && pa == pb => Some(next.clone()),
            _ => None,
        }
    }

    fn policy_of(&self, _key: &FieldKey) -> Option<Policy> {
        // A key is a hash of (object, path): scene fields have no leases.
        None
    }

    /// The edits that take the scene back to how it was before `op` ran.
    fn inverse(&self, _op: &SceneOp, undo: &SceneUndo) -> Option<SceneOp> {
        let mut edits = Vec::new();
        // Where the recreated objects go among their siblings. Last: one of
        // them may go after another that a later step recreates.
        let mut places = Vec::new();
        for step in undo.0.iter().rev() {
            match step {
                Step::Created(id) => edits.push(Edit::Remove { id: id.clone() }),
                Step::Replaced(id, old) => {
                    let now = self.backend.read(id);
                    edits.extend(crate::diff::node_edits(
                        id,
                        now.as_ref(),
                        Some(old),
                        &self.tags,
                    ));
                }
                Step::Removed(nodes) => {
                    for (id, n, _) in nodes {
                        edits.push(Edit::Create {
                            id: id.clone(),
                            node: n.to_string(),
                        });
                    }
                    for (id, _, pred) in nodes {
                        if let Some(p) = pred {
                            places.push(Edit::MoveSibling {
                                id: id.clone(),
                                after: p.clone(),
                            });
                        }
                    }
                }
                Step::Placed(id, old) => edits.push(Edit::MoveSibling {
                    id: id.clone(),
                    after: old.clone(),
                }),
                Step::Plugin(id, kind, data) => edits.push(Edit::Plugin {
                    id: id.clone(),
                    kind: kind.clone(),
                    data: data.clone(),
                }),
            }
        }
        edits.extend(crate::diff::order_moves(places));
        (!edits.is_empty() && edits.len() <= MAX_EDITS).then_some(SceneOp(edits))
    }

    fn snapshot(&self, w: &mut Writer) {
        let ids = self.backend.ids();
        w.u32(ids.len() as u32);
        for id in ids {
            let node = self.backend.read(&id).unwrap_or(Value::Null);
            let mut buf = Vec::new();
            canonical(&node, &mut buf);
            w.str(&id);
            w.bytes(&buf);
        }
        // What plugins hold that the nodes do not say. Not part of the digest:
        // two participants may hold the same thing written differently.
        let state = self.backend.plugin_state();
        w.u32(state.len() as u32);
        for (id, kind, data) in state {
            w.str(&id);
            w.str(&kind);
            w.bytes(&data);
        }
    }

    fn restore_from(&mut self, r: &mut Reader<'_>) -> Result<(), DecodeError> {
        let n = r.count(self.limits.max_objects, 9, "scene objects")?;
        let mut nodes: Vec<(String, Value)> = Vec::with_capacity(n.min(4096));
        let mut seen: BTreeSet<String> = BTreeSet::new();
        for _ in 0..n {
            let id = r.string(MAX_ID_LEN, "object id")?;
            let raw = r.bytes(crate::ops::MAX_JSON_LEN, "node")?;
            let mut node: Value =
                serde_json::from_slice(raw).map_err(|_| DecodeError::Invalid("scene node"))?;
            check_id(&id).map_err(|_| DecodeError::Invalid("object id"))?;
            // Parents come first and every node names itself.
            if let Some(p) = node.get("parent").and_then(Value::as_str) {
                if !seen.contains(p) {
                    return Err(DecodeError::Invalid("parent order"));
                }
            }
            if !seen.insert(id.clone()) {
                return Err(DecodeError::Invalid("duplicate object"));
            }
            // Validate shape without consulting the live scene.
            let scratch = SceneAdapter {
                backend: crate::backend::MemScene::new(),
                tags: Tags::all_shared(),
                limits: self.limits,
            };
            let mut probe = node.clone();
            if let Some(m) = probe.as_object_mut() {
                m.insert("parent".into(), Value::Null);
            }
            scratch
                .validate_node(&id, &mut probe)
                .map_err(|_| DecodeError::Invalid("scene node"))?;
            if let Value::Object(m) = &mut node {
                m.remove("children");
            }
            nodes.push((id, node));
        }
        // The smallest entry is three length-prefixed fields.
        let n = r.count(MAX_PLUGIN_STATE, 12, "plugin state")?;
        let mut state = Vec::with_capacity(n.min(4096));
        for _ in 0..n {
            let id = r.string(MAX_ID_LEN, "object id")?;
            let kind = r.string(MAX_ID_LEN, "plugin edit kind")?;
            let data = r.bytes(MAX_PLUGIN_DATA, "plugin state")?.to_vec();
            state.push((id, kind, data));
        }
        // What is here now, parents first, in case the snapshot cannot be
        // written.
        let before: Vec<(String, Value)> = self
            .backend
            .ids()
            .into_iter()
            .filter_map(|id| self.backend.read(&id).map(|node| (id, stripped(&node))))
            .collect();
        let held = self.backend.plugin_state();
        self.backend.clear();
        let mut failed = None;
        for (id, node) in &nodes {
            if self.backend.write(id, node).is_err() {
                failed = Some(DecodeError::Invalid("scene write"));
                break;
            }
        }
        let state = match &failed {
            Some(_) => {
                self.backend.clear();
                for (id, node) in &before {
                    let _ = self.backend.write(id, node);
                }
                held
            }
            None => state,
        };
        for (id, kind, data) in &state {
            // One this build cannot take (a plugin it lacks) leaves the rest.
            let _ = self.backend.plugin_apply(id, kind, data);
        }
        failed.map_or(Ok(()), Err)
    }

    fn digest(&self) -> u64 {
        let mut ids = self.backend.ids();
        ids.sort();
        let mut buf = Vec::new();
        for id in ids {
            buf.extend_from_slice(id.as_bytes());
            buf.push(0);
            if let Some(n) = self.backend.read(&id) {
                canonical(&n, &mut buf);
            }
            buf.push(0);
        }
        buf.extend_from_slice(&self.backend.order_hash().to_le_bytes());
        fnv64(&buf)
    }
}

impl<B: SceneBackend> SceneAdapter<B> {
    /// The op and undo for a change already made to the backend, from the
    /// nodes of the objects it touched before and after (id to node; an object
    /// in only one map was created or removed, and `before` must hold a
    /// removed object's whole subtree). `None` when nothing replicable changed.
    ///
    /// This is the local-edit path: the editor applies its command to the live
    /// scene first, and the session only has to learn what it did.
    /// Why a change cannot be shared as one op ([`crate::diff::unsendable`]).
    pub fn unsendable(
        &self,
        before: &std::collections::BTreeMap<String, Value>,
        after: &std::collections::BTreeMap<String, Value>,
    ) -> Option<String> {
        crate::diff::unsendable(&crate::diff::scene_edits(before, after, &self.tags))
    }

    pub fn local_change(
        &self,
        before: &std::collections::BTreeMap<String, Value>,
        after: &std::collections::BTreeMap<String, Value>,
    ) -> Option<(SceneOp, SceneUndo)> {
        let edits = crate::diff::scene_edits(before, after, &self.tags);
        if edits.is_empty() || crate::diff::unsendable(&edits).is_some() {
            return None;
        }
        let parent_of = |n: &Value| n.get("parent").and_then(Value::as_str).map(str::to_string);
        let mut steps = Vec::new();
        let mut created: Vec<&String> = after.keys().filter(|k| !before.contains_key(*k)).collect();
        created.sort_by_key(|k| (depth_in(after, k), (*k).clone()));
        for id in created {
            steps.push(Step::Created(id.clone()));
        }
        // A reparented object leaves a place: pushed before its Replaced, so a revert
        // (backwards) restores the parent first.
        for (id, b) in before {
            if let Some(a) = after.get(id) {
                if parent_of(a) != parent_of(b) {
                    if let Some(old) = b.get(SIBLING_AFTER) {
                        steps.push(Step::Placed(id.clone(), old.as_str().map(str::to_string)));
                    }
                }
            }
        }
        for (id, b) in before {
            if after.get(id).is_some_and(|a| stripped(a) != stripped(b)) {
                steps.push(Step::Replaced(id.clone(), stripped(b)));
            }
        }
        for e in &edits {
            if let Edit::MoveSibling { id, .. } = e {
                let old = before
                    .get(id)
                    .and_then(|n| n.get(SIBLING_AFTER))
                    .and_then(Value::as_str)
                    .map(str::to_string);
                steps.push(Step::Placed(id.clone(), old));
            }
        }
        let removed: BTreeSet<&String> =
            before.keys().filter(|k| !after.contains_key(*k)).collect();
        for id in &removed {
            let mut p = before.get(*id).and_then(parent_of);
            let mut covered = false;
            while let Some(parent) = p {
                if removed.contains(&parent) {
                    covered = true;
                    break;
                }
                p = before.get(&parent).and_then(parent_of);
            }
            if covered {
                continue;
            }
            // The object and everything under it, parents first.
            let mut subtree: Vec<&String> = removed
                .iter()
                .copied()
                .filter(|k| is_under(before, k, id))
                .collect();
            subtree.sort_by_key(|k| (depth_in(before, k), (*k).clone()));
            steps.push(Step::Removed(
                subtree
                    .into_iter()
                    .map(|k| {
                        (
                            k.clone(),
                            stripped(&before[k]),
                            before[k]
                                .get(SIBLING_AFTER)
                                .map(|v| v.as_str().map(str::to_string)),
                        )
                    })
                    .collect(),
            ));
        }
        Some((SceneOp(edits), SceneUndo(steps)))
    }
}

fn depth_in(map: &std::collections::BTreeMap<String, Value>, id: &str) -> usize {
    let mut d = 0;
    let mut cur = map
        .get(id)
        .and_then(|n| n.get("parent"))
        .and_then(Value::as_str);
    while let Some(p) = cur {
        d += 1;
        if d > 10_000 {
            break;
        }
        cur = map
            .get(p)
            .and_then(|n| n.get("parent"))
            .and_then(Value::as_str);
    }
    d
}

/// Whether `id` is `root` or lies under it.
fn is_under(map: &std::collections::BTreeMap<String, Value>, id: &str, root: &str) -> bool {
    let mut cur = Some(id);
    let mut n = 0;
    while let Some(c) = cur {
        if c == root {
            return true;
        }
        n += 1;
        if n > 10_000 {
            return false;
        }
        cur = map
            .get(c)
            .and_then(|x| x.get("parent"))
            .and_then(Value::as_str);
    }
    false
}

/// The node key a local capture adds: the id of the sibling before the object
/// (`null` when first). It is derived, never stored, never replicated.
pub const SIBLING_AFTER: &str = "sibling_after";

/// `node` without the capture-only keys.
pub fn stripped(node: &Value) -> Value {
    match node {
        Value::Object(m) if m.contains_key(SIBLING_AFTER) => {
            let mut m = m.clone();
            m.remove(SIBLING_AFTER);
            Value::Object(m)
        }
        other => other.clone(),
    }
}
