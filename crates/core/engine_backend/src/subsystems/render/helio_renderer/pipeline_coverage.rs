//! What a forward-lit pipeline leaves out.
//!
//! A kind draws into the G-buffer by placing a node in that draw phase. A
//! pipeline that lights surfaces while it draws them has no such phase, so
//! those nodes are not in it and what they draw is not in its picture. The
//! editor says so where the pipeline is chosen
//! ([`left_out_of`]).
//!
//! Told from the graph and the node registry alone: it names no kind, and it
//! does not look at what a level holds.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use helio_feature_api::NodeDescriptor;
use helio_frame_api::Phase;
use helio_graph_asset::{GraphAsset, NodeRegistry};

/// Titles in this group name what they draw after the group.
const GENERIC_GROUP: &str = "Geometry";

/// What each registered project graph leaves out, by id.
fn by_id() -> &'static Mutex<HashMap<String, Vec<String>>> {
    // Static, like the pipeline registry it describes.
    static LEFT_OUT: OnceLock<Mutex<HashMap<String, Vec<String>>>> = OnceLock::new();
    LEFT_OUT.get_or_init(Default::default)
}

/// Replaces what the registered graphs leave out.
pub(super) fn set(all: HashMap<String, Vec<String>>) {
    *by_id().lock().unwrap_or_else(PoisonError::into_inner) = all;
}

/// The steps that need a G-buffer which the registered pipeline `id` goes
/// without, by name: what they draw is not in its picture. Empty for a
/// pipeline with a G-buffer.
pub fn left_out_of(id: &str) -> Vec<String> {
    let all = by_id().lock().unwrap_or_else(PoisonError::into_inner);
    all.get(id).cloned().unwrap_or_default()
}

/// The steps of the G-buffer phase `asset` goes without, as short names in
/// alphabetical order. Empty for a graph with a G-buffer, and for one that
/// draws no lit surfaces at all (a 2D canvas).
pub(super) fn left_out(asset: &GraphAsset, nodes: &NodeRegistry) -> Vec<String> {
    let in_sections = asset.sections.iter().flat_map(|section| &section.nodes);
    let used: BTreeSet<&str> = asset
        .nodes
        .iter()
        .chain(in_sections)
        .map(|node| node.kind.as_str())
        .collect();
    let has_any = |placed: &[Arc<NodeDescriptor>]| {
        placed.iter().any(|node| used.contains(node.kind.as_str()))
    };
    let openers = nodes.placed(Phase::GBuffer.open());
    let drawers = nodes.placed(Phase::GBuffer.draw());
    let forward = [Phase::Forward.open(), Phase::Forward.draw()]
        .into_iter()
        .any(|point| has_any(&nodes.placed(point)));
    if !forward || has_any(&openers) || has_any(&drawers) {
        return Vec::new();
    }
    // The forward phase draws what the G-buffer's opener would have.
    let replaced: Vec<&str> = openers.iter().map(|node| name_of(&node.title)).collect();
    let names: BTreeSet<&str> = drawers
        .iter()
        .map(|node| name_of(&node.title))
        .filter(|name| !replaced.iter().any(|whole| is_part_of(name, whole)))
        .collect();
    names
        .iter()
        .filter(|name| {
            !names
                .iter()
                .any(|whole| whole != *name && is_part_of(name, whole))
        })
        .map(|name| (*name).to_owned())
        .collect()
}

/// `Foliage: Draw to GBuffer` is Foliage, `Geometry: Decals` is Decals.
fn name_of(title: &str) -> &str {
    match title.split_once(": ") {
        Some((GENERIC_GROUP, name)) => name,
        Some((group, _)) => group,
        None => title,
    }
}

/// Whether `name` is a further step of `whole`: `Mesh Impostors, Second Batch`
/// of `Mesh Impostors`.
fn is_part_of(name: &str, whole: &str) -> bool {
    name.strip_prefix(whole)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with([' ', ',']))
}

#[cfg(test)]
mod tests {
    use super::*;
    use helio_feature_api::pass_node;
    use helio_frame_api::FrameNode as _;
    use helio_graph_asset::NodeInstance;

    fn node(name: &str, title: &str) -> NodeDescriptor {
        pass_node(name, title, "Passes: Geometry", "", |_| Ok(()))
    }

    fn registry() -> NodeRegistry {
        let mut nodes = NodeRegistry::new();
        nodes.register(node("lit", "Geometry: Forward Lit").opens(Phase::Forward, 0));
        nodes.register(node("base", "Geometry: GBuffer").opens(Phase::GBuffer, 0));
        for (name, title) in [
            ("base_more", "Geometry: GBuffer Through Portals"),
            ("grass", "Foliage: Draw"),
            ("grass_far", "Foliage: Draw Far"),
            ("cards", "Geometry: Cards"),
            ("cards_late", "Geometry: Cards, Second Batch"),
        ] {
            nodes.register(node(name, title).drawer(Phase::GBuffer, 1));
        }
        nodes
    }

    fn graph(names: &[&str]) -> GraphAsset {
        GraphAsset {
            nodes: names
                .iter()
                .map(|name| NodeInstance::new(*name, format!("helio.pass.{name}")))
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn a_forward_graph_leaves_out_each_kind_of_the_gbuffer_phase_once() {
        assert_eq!(
            left_out(&graph(&["lit"]), &registry()),
            ["Cards", "Foliage"]
        );
    }

    #[test]
    fn a_graph_with_a_gbuffer_or_without_surfaces_leaves_nothing_out() {
        let nodes = registry();
        assert!(left_out(&graph(&["base", "grass"]), &nodes).is_empty());
        assert!(left_out(&graph(&[]), &nodes).is_empty());
    }
}
