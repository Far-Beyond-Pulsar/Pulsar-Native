//! The live scene as the adapter sees it, and an in-memory one for tests.

use serde_json::Value;
use std::collections::BTreeMap;

/// The scene the adapter reads and writes. A node is the object's JSON
/// (`id`, `name`, `parent`, `transform`, `props`, ..., `components`).
pub trait SceneBackend: Send + 'static {
    /// Every object id, parents before their children.
    fn ids(&self) -> Vec<String>;
    fn read(&self, id: &str) -> Option<Value>;
    /// The direct children of `id`.
    fn children(&self, id: &str) -> Vec<String>;
    /// Create the object, or make it equal `node` (fields and components).
    /// Fails when its parent does not exist.
    fn write(&mut self, id: &str, node: &Value) -> Result<(), String>;
    /// Remove the object alone (callers remove children first).
    fn remove(&mut self, id: &str) -> bool;
    fn clear(&mut self);
    /// The siblings of `id` (same parent, or the roots), in order, `id` included.
    fn siblings(&self, id: &str) -> Vec<String>;
    /// Put `id` right after its sibling `after`, or first when `None`. A write that
    /// creates an object or changes its parent appends it last.
    fn place(&mut self, id: &str, after: Option<&str>) -> Result<(), String>;
    /// A hash of every parent's child order (the digest covers sibling order too).
    fn order_hash(&self) -> u64 {
        0
    }
    fn len(&self) -> usize {
        self.ids().len()
    }
    /// The adapter is about to apply an op (`Some`) or has finished (`None`).
    /// A backend that shows remote changes by easing them in (a viewport that
    /// glides a remotely moved object) needs to tell a change another
    /// participant made from the adapter's own rollbacks and replays.
    fn applying(&mut self, _scope: Option<ApplyScope>) {}
    /// Apply a plugin's change to what it holds for object `id`
    /// ([`crate::Edit::Plugin`]) and give the data that takes it back, empty
    /// when nothing changed. The data must say what is to be true afterwards
    /// (not what to do to what is there), so that two participants who make
    /// the same change, or one who joins halfway, end with the same thing.
    fn plugin_apply(&mut self, _id: &str, kind: &str, _data: &[u8]) -> Result<Vec<u8>, String> {
        Err(format!("nothing here takes '{kind}' edits"))
    }
    /// What plugins hold that no node says, as `(object, kind, data)` changes
    /// that [`Self::plugin_apply`] takes: what someone joining has to be told
    /// besides the nodes. Each data is at most
    /// [`crate::ops::MAX_PLUGIN_DATA`] bytes.
    fn plugin_state(&self) -> Vec<(String, String, Vec<u8>)> {
        Vec::new()
    }
}

/// What an op being applied is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApplyScope {
    /// Made by another participant (or, on the authority, a guest's op).
    pub remote: bool,
    /// Every edit sets a `transform` path and nothing else.
    pub transform_only: bool,
}

/// A scene held in a map.
#[derive(Default, Clone, Debug)]
pub struct MemScene {
    nodes: BTreeMap<String, Value>,
    /// Sibling order: a rising number per object, set when it is created or
    /// changes parent (it appends), rewritten by `place`.
    seq: BTreeMap<String, u64>,
    next: u64,
}

impl MemScene {
    pub fn new() -> Self {
        Self::default()
    }

    fn parent_of(node: &Value) -> Option<&str> {
        node.get("parent").and_then(Value::as_str)
    }

    fn depth(&self, id: &str) -> usize {
        let mut d = 0;
        let mut cur = self.nodes.get(id).and_then(Self::parent_of);
        while let Some(p) = cur {
            d += 1;
            if d > 10_000 {
                break;
            }
            cur = self.nodes.get(p).and_then(Self::parent_of);
        }
        d
    }

    fn ordered_children(&self, parent: Option<&str>) -> Vec<String> {
        let mut v: Vec<(u64, &String)> = self
            .nodes
            .iter()
            .filter(|(_, n)| Self::parent_of(n) == parent)
            .map(|(k, _)| (self.seq.get(k).copied().unwrap_or(0), k))
            .collect();
        v.sort();
        v.into_iter().map(|(_, k)| k.clone()).collect()
    }
}

impl SceneBackend for MemScene {
    fn ids(&self) -> Vec<String> {
        let mut v: Vec<(usize, u64, &String)> = self
            .nodes
            .keys()
            .map(|k| (self.depth(k), self.seq.get(k).copied().unwrap_or(0), k))
            .collect();
        v.sort();
        v.into_iter().map(|(_, _, k)| k.clone()).collect()
    }

    fn read(&self, id: &str) -> Option<Value> {
        self.nodes.get(id).cloned()
    }

    fn children(&self, id: &str) -> Vec<String> {
        self.ordered_children(Some(id))
    }

    fn write(&mut self, id: &str, node: &Value) -> Result<(), String> {
        if let Some(p) = Self::parent_of(node) {
            if !self.nodes.contains_key(p) {
                return Err(format!("parent '{p}' does not exist"));
            }
        }
        let moved = self
            .nodes
            .get(id)
            .is_none_or(|old| Self::parent_of(old) != Self::parent_of(node));
        if moved {
            self.next += 1;
            self.seq.insert(id.to_string(), self.next);
        }
        self.nodes.insert(id.to_string(), node.clone());
        Ok(())
    }

    fn remove(&mut self, id: &str) -> bool {
        self.seq.remove(id);
        self.nodes.remove(id).is_some()
    }

    fn clear(&mut self) {
        self.nodes.clear();
        self.seq.clear();
    }

    fn len(&self) -> usize {
        self.nodes.len()
    }

    fn siblings(&self, id: &str) -> Vec<String> {
        match self.nodes.get(id) {
            Some(n) => self.ordered_children(Self::parent_of(n)),
            None => Vec::new(),
        }
    }

    fn place(&mut self, id: &str, after: Option<&str>) -> Result<(), String> {
        let mut list = self.siblings(id);
        let from = list.iter().position(|s| s == id).ok_or("no such object")?;
        list.remove(from);
        let at = match after {
            None => 0,
            Some(a) => list.iter().position(|s| s == a).ok_or("not a sibling")? + 1,
        };
        list.insert(at, id.to_string());
        // Renumber the siblings so the list is the order.
        for s in list {
            self.next += 1;
            self.seq.insert(s, self.next);
        }
        Ok(())
    }

    fn order_hash(&self) -> u64 {
        let mut buf = Vec::new();
        let mut parents: Vec<Option<&str>> = vec![None];
        parents.extend(self.nodes.keys().map(|k| Some(k.as_str())));
        for p in parents {
            let kids = self.ordered_children(p);
            if kids.len() < 2 {
                continue;
            }
            buf.extend_from_slice(p.unwrap_or("").as_bytes());
            buf.push(1);
            for k in kids {
                buf.extend_from_slice(k.as_bytes());
                buf.push(0);
            }
        }
        collab::codec::fnv64(&buf)
    }
}
