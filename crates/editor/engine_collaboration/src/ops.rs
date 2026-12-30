//! The edits a scene op is made of, and their bounded wire form.

use collab::{DecodeError, Reader, Wire, Writer};

pub const MAX_EDITS: usize = 256;
pub const MAX_ID_LEN: usize = 128;
pub const MAX_JSON_LEN: usize = 256 * 1024;
/// Most bytes one [`Edit::Plugin`] carries. A frame holds 1 MiB, so a change
/// bigger than this is sent as more than one op.
pub const MAX_PLUGIN_DATA: usize = 512 * 1024;

/// One edit. JSON payloads travel as text so the wire form needs no knowledge
/// of any component's shape.
#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    /// A new object: its whole node (fields and components). Children are
    /// separate creates after it in the same op.
    Create {
        id: String,
        node: String,
    },
    /// Remove an object and every descendant.
    Remove {
        id: String,
    },
    /// Set the value at `path`. `value` is JSON.
    Set {
        id: String,
        path: String,
        value: String,
    },
    /// Remove the key at `path`.
    Unset {
        id: String,
        path: String,
    },
    /// Move an object under another (or to the root), refusing a cycle.
    Reparent {
        id: String,
        parent: Option<String>,
    },
    /// Attach a component instance (its JSON carries `data.__instance_id`),
    /// after the instance named `after`, or first when `None`.
    AddComponent {
        id: String,
        after: Option<String>,
        component: String,
    },
    RemoveComponent {
        id: String,
        instance: String,
    },
    /// Reorder: place `instance` after `after`, or first when `None`.
    MoveComponent {
        id: String,
        instance: String,
        after: Option<String>,
    },
    /// Sibling order: place the object right after the sibling `after` (same
    /// parent), or first among its siblings when `None`. Relative on purpose:
    /// concurrent moves compose in the authority's order, and a create
    /// appends, so replicas agree without sharing sibling ordinals.
    MoveSibling {
        id: String,
        after: Option<String>,
    },
    /// A change to what a plugin holds for an object and its node does not
    /// say. `kind` names the plugin's handler and `data` is its own format;
    /// applying it gives the data that takes it back
    /// ([`crate::SceneBackend::plugin_apply`]).
    Plugin {
        id: String,
        kind: String,
        data: Vec<u8>,
    },
}

/// One user action: edits applied together or not at all.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct SceneOp(pub Vec<Edit>);

fn put_opt(w: &mut Writer, v: &Option<String>) {
    match v {
        Some(s) => {
            w.bool(true);
            w.str(s);
        }
        None => w.bool(false),
    }
}

fn get_opt(
    r: &mut Reader<'_>,
    max: usize,
    what: &'static str,
) -> Result<Option<String>, DecodeError> {
    Ok(if r.bool()? {
        Some(r.string(max, what)?)
    } else {
        None
    })
}

impl Wire for Edit {
    fn encode(&self, w: &mut Writer) {
        match self {
            Edit::Create { id, node } => {
                w.u8(0);
                w.str(id);
                w.str(node);
            }
            Edit::Remove { id } => {
                w.u8(1);
                w.str(id);
            }
            Edit::Set { id, path, value } => {
                w.u8(2);
                w.str(id);
                w.str(path);
                w.str(value);
            }
            Edit::Unset { id, path } => {
                w.u8(3);
                w.str(id);
                w.str(path);
            }
            Edit::Reparent { id, parent } => {
                w.u8(4);
                w.str(id);
                put_opt(w, parent);
            }
            Edit::AddComponent {
                id,
                after,
                component,
            } => {
                w.u8(5);
                w.str(id);
                put_opt(w, after);
                w.str(component);
            }
            Edit::RemoveComponent { id, instance } => {
                w.u8(6);
                w.str(id);
                w.str(instance);
            }
            Edit::MoveComponent {
                id,
                instance,
                after,
            } => {
                w.u8(7);
                w.str(id);
                w.str(instance);
                put_opt(w, after);
            }
            Edit::MoveSibling { id, after } => {
                w.u8(8);
                w.str(id);
                put_opt(w, after);
            }
            Edit::Plugin { id, kind, data } => {
                w.u8(9);
                w.str(id);
                w.str(kind);
                w.bytes(data);
            }
        }
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let id = |r: &mut Reader<'_>| r.string(MAX_ID_LEN, "object id");
        let tag = r.u8()?;
        Ok(match tag {
            0 => Edit::Create {
                id: id(r)?,
                node: r.string(MAX_JSON_LEN, "node")?,
            },
            1 => Edit::Remove { id: id(r)? },
            2 => Edit::Set {
                id: id(r)?,
                path: r.string(crate::path::MAX_PATH_LEN, "path")?,
                value: r.string(MAX_JSON_LEN, "value")?,
            },
            3 => Edit::Unset {
                id: id(r)?,
                path: r.string(crate::path::MAX_PATH_LEN, "path")?,
            },
            4 => Edit::Reparent {
                id: id(r)?,
                parent: get_opt(r, MAX_ID_LEN, "object id")?,
            },
            5 => Edit::AddComponent {
                id: id(r)?,
                after: get_opt(r, MAX_ID_LEN, "instance id")?,
                component: r.string(MAX_JSON_LEN, "component")?,
            },
            6 => Edit::RemoveComponent {
                id: id(r)?,
                instance: r.string(MAX_ID_LEN, "instance id")?,
            },
            7 => Edit::MoveComponent {
                id: id(r)?,
                instance: r.string(MAX_ID_LEN, "instance id")?,
                after: get_opt(r, MAX_ID_LEN, "instance id")?,
            },
            8 => Edit::MoveSibling {
                id: id(r)?,
                after: get_opt(r, MAX_ID_LEN, "object id")?,
            },
            9 => Edit::Plugin {
                id: id(r)?,
                kind: r.string(MAX_ID_LEN, "plugin edit kind")?,
                data: r.bytes(MAX_PLUGIN_DATA, "plugin edit")?.to_vec(),
            },
            _ => {
                return Err(DecodeError::BadTag {
                    what: "scene edit",
                    tag,
                })
            }
        })
    }
}

impl Wire for SceneOp {
    fn encode(&self, w: &mut Writer) {
        w.u32(self.0.len() as u32);
        for e in &self.0 {
            e.encode(w);
        }
    }

    fn decode(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        // The smallest edit is a tag and a length-prefixed id: 1 + 4 + 4 bytes.
        let n = r.count(MAX_EDITS, 9, "scene edits")?;
        let mut v = Vec::with_capacity(n);
        for _ in 0..n {
            v.push(Edit::decode(r)?);
        }
        Ok(SceneOp(v))
    }
}

impl SceneOp {
    /// Every object id the op names, once each.
    pub fn object_ids(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for e in &self.0 {
            let id = match e {
                Edit::Create { id, .. }
                | Edit::Remove { id }
                | Edit::Set { id, .. }
                | Edit::Unset { id, .. }
                | Edit::Reparent { id, .. }
                | Edit::AddComponent { id, .. }
                | Edit::RemoveComponent { id, .. }
                | Edit::MoveComponent { id, .. }
                | Edit::MoveSibling { id, .. }
                | Edit::Plugin { id, .. } => id,
            };
            if !out.contains(id) {
                out.push(id.clone());
            }
            if let Edit::MoveSibling { after: Some(a), .. } = e {
                if !out.contains(a) {
                    out.push(a.clone());
                }
            }
            if let Edit::Reparent {
                parent: Some(p), ..
            } = e
            {
                if !out.contains(p) {
                    out.push(p.clone());
                }
            }
        }
        out
    }
}
