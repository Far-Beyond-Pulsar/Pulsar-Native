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
    fn len(&self) -> usize {
        self.ids().len()
    }
    /// The adapter is about to apply an op (`Some`) or has finished (`None`).
    /// A backend that shows remote changes by easing them in (a viewport that
    /// glides a remotely moved object) needs to tell a change another
    /// participant made from the adapter's own rollbacks and replays.
    fn applying(&mut self, _scope: Option<ApplyScope>) {}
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
}

impl SceneBackend for MemScene {
    fn ids(&self) -> Vec<String> {
        let mut v: Vec<(usize, &String)> = self.nodes.keys().map(|k| (self.depth(k), k)).collect();
        v.sort();
        v.into_iter().map(|(_, k)| k.clone()).collect()
    }

    fn read(&self, id: &str) -> Option<Value> {
        self.nodes.get(id).cloned()
    }

    fn children(&self, id: &str) -> Vec<String> {
        self.nodes.iter().filter(|(_, n)| Self::parent_of(n) == Some(id)).map(|(k, _)| k.clone()).collect()
    }

    fn write(&mut self, id: &str, node: &Value) -> Result<(), String> {
        if let Some(p) = Self::parent_of(node) {
            if !self.nodes.contains_key(p) {
                return Err(format!("parent '{p}' does not exist"));
            }
        }
        self.nodes.insert(id.to_string(), node.clone());
        Ok(())
    }

    fn remove(&mut self, id: &str) -> bool {
        self.nodes.remove(id).is_some()
    }

    fn clear(&mut self) {
        self.nodes.clear();
    }

    fn len(&self) -> usize {
        self.nodes.len()
    }
}
