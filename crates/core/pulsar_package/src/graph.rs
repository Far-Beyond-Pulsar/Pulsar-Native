//! Why each level and asset ships: who names it, and where.
//!
//! The cook adds an edge as it follows a reference, so the graph is made from
//! the files themselves on every build, never from what an editor recorded.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::Serialize;

use crate::shipped::write_file;

/// Where the graph of a project's last cook is kept.
pub(crate) const GRAPH_FILE: &str = ".pulsar/build/cook/graph.json";
const GRAPH_FORMAT: u32 = 1;

/// How much depends on a reference.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// What names it needs it to load.
    Hard,
    /// A script or a setting names it, which may use the text for something
    /// else.
    Soft,
}

/// One reference to an item.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Reference {
    /// The level, class, asset or settings file that names it.
    pub from: String,
    pub role: Role,
    /// The field it is named in; empty when the file's cook does not say.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub via: String,
}

/// The references a cook followed, by what they lead to. A file that names an
/// item many times counts once, by the first place, so the graph stays small
/// for a level that places one mesh a thousand times.
#[derive(Debug, Default)]
pub struct ReferenceGraph {
    /// Item -> from -> how.
    used_by: BTreeMap<String, BTreeMap<String, (Role, String)>>,
}

#[derive(Serialize)]
struct Record<'a> {
    format: u32,
    /// What ships, each with what names it.
    items: BTreeMap<&'a str, Vec<Reference>>,
    /// What is named and does not ship.
    missing: Vec<Missing<'a>>,
}

#[derive(Serialize)]
struct Missing<'a> {
    named_by: &'a str,
    value: &'a str,
}

impl ReferenceGraph {
    pub fn add(&mut self, to: &str, from: &str, role: Role, via: &str) {
        let edges = self.used_by.entry(to.to_owned()).or_default();
        let edge = edges
            .entry(from.to_owned())
            .or_insert_with(|| (role, via.to_owned()));
        if role < edge.0 {
            *edge = (role, via.to_owned());
        }
    }

    /// What names `item`.
    pub fn used_by(&self, item: &str) -> Vec<Reference> {
        let edges = self.used_by.get(item).into_iter().flatten();
        edges
            .map(|(from, (role, via))| Reference {
                from: from.clone(),
                role: *role,
                via: via.clone(),
            })
            .collect()
    }

    /// Write why each of `items` ships. A build does not need it, so a failure
    /// is only logged.
    pub fn write<'a>(
        &self,
        project: &Path,
        items: impl Iterator<Item = &'a str>,
        missing: &'a [(String, String)],
    ) {
        let missing: BTreeSet<_> = missing.iter().collect();
        let record = Record {
            format: GRAPH_FORMAT,
            items: items.map(|item| (item, self.used_by(item))).collect(),
            missing: missing
                .into_iter()
                .map(|(named_by, value)| Missing { named_by, value })
                .collect(),
        };
        let path = project.join(GRAPH_FILE);
        let written = serde_json::to_vec_pretty(&record)
            .map_err(|error| error.to_string())
            .and_then(|json| write_file(&path, &json));
        if let Err(error) = written {
            tracing::warn!("{} not written: {error}", path.display());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_item_keeps_one_edge_for_each_file_and_the_strongest_role() {
        let mut graph = ReferenceGraph::default();
        graph.add("assets/a.mesh", "b.level", Role::Hard, "objects[0].mesh");
        graph.add("assets/a.mesh", "b.level", Role::Hard, "objects[1].mesh");
        graph.add("assets/a.mesh", "class Door", Role::Soft, "script");
        graph.add("assets/a.mesh", "class Door", Role::Hard, "prefab");
        let edge = |from: &str, via: &str| Reference {
            from: from.into(),
            role: Role::Hard,
            via: via.into(),
        };
        assert_eq!(
            graph.used_by("assets/a.mesh"),
            [
                edge("b.level", "objects[0].mesh"),
                edge("class Door", "prefab")
            ]
        );
        assert!(graph.used_by("assets/b.mesh").is_empty());
    }
}
