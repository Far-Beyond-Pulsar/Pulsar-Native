//! What a forward-lit pipeline leaves out, and what it draws the slower way.
//!
//! A kind draws into the G-buffer by placing a node in that draw phase. A
//! pipeline that lights surfaces while it draws them runs those nodes in a
//! G-buffer of its own, which a frame has only where one of them draws
//! (`helio_frame_api::surface_route`): a level that uses such a kind pays for
//! it ([`through_gbuffer_of`]). A render graph saved without that part has
//! no such nodes, and what they draw is not in its picture ([`left_out_of`]).
//! The editor says both where the pipeline is chosen.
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

/// What a forward-lit graph does with the steps that need a G-buffer, by name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct Coverage {
    /// Not in its picture.
    left_out: Vec<String>,
    /// Drawn through a G-buffer, in the levels that have them.
    through_gbuffer: Vec<String>,
}

/// The coverage of each registered project graph, by id.
fn by_id() -> &'static Mutex<HashMap<String, Coverage>> {
    // Static, like the pipeline registry it describes.
    static COVERAGE: OnceLock<Mutex<HashMap<String, Coverage>>> = OnceLock::new();
    COVERAGE.get_or_init(Default::default)
}

/// Replaces the coverage of the registered graphs.
pub(super) fn set(all: HashMap<String, Coverage>) {
    *by_id().lock().unwrap_or_else(PoisonError::into_inner) = all;
}

fn of(id: &str) -> Coverage {
    let all = by_id().lock().unwrap_or_else(PoisonError::into_inner);
    all.get(id).cloned().unwrap_or_default()
}

/// The steps that need a G-buffer which the registered pipeline `id` goes
/// without, by name: what they draw is not in its picture. Empty for a
/// pipeline with a G-buffer.
pub fn left_out_of(id: &str) -> Vec<String> {
    of(id).left_out
}

/// What the forward-lit pipeline `id` draws through a G-buffer, by name: a
/// level with any of it is slower to draw than one without. Empty for a
/// pipeline that draws everything that way.
pub fn through_gbuffer_of(id: &str) -> Vec<String> {
    of(id).through_gbuffer
}

/// What `asset` does with the steps of the G-buffer phase, as short names in
/// alphabetical order. Nothing for a graph that lights from a G-buffer, and
/// for one that draws no lit surfaces at all (a 2D canvas).
pub(super) fn coverage(asset: &GraphAsset, nodes: &NodeRegistry) -> Coverage {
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
    if !forward {
        return Coverage::default();
    }
    // The forward phase draws what the G-buffer's opener would have.
    let replaced: Vec<&str> = openers.iter().map(|node| name_of(&node.title)).collect();
    let (held, missing): (Vec<_>, Vec<_>) = drawers
        .iter()
        .partition(|node| used.contains(node.kind.as_str()));
    if held.is_empty() && !has_any(&openers) {
        return Coverage {
            left_out: short_names(missing, &replaced),
            ..Default::default()
        };
    }
    // One that only works on what others drew costs nothing of its own, and one
    // a forward node stands in for goes there only with others.
    let nodes = nodes.list();
    let stood_in_for: BTreeSet<&str> = nodes
        .iter()
        .filter(|node| used.contains(node.kind.as_str()))
        .flat_map(|node| node.stood_in_for())
        .map(String::as_str)
        .collect();
    let drawing = held
        .into_iter()
        .filter(|node| !node.is_without_kind() && !stood_in_for.contains(node.kind.as_str()));
    Coverage {
        through_gbuffer: short_names(drawing, &replaced),
        ..Default::default()
    }
}

/// The names of `nodes`, each kind once, without what `replaced` names.
fn short_names<'a>(
    nodes: impl IntoIterator<Item = &'a Arc<NodeDescriptor>>,
    replaced: &[&str],
) -> Vec<String> {
    let names: BTreeSet<&str> = nodes
        .into_iter()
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
        let filter = node("filter", "Geometry: Filter").drawer(Phase::GBuffer, 2);
        nodes.register(filter.over_the_gbuffer());
        nodes.register(node("paint", "Geometry: Paint").drawer(Phase::GBuffer, 3));
        nodes.register(
            node("paint_tiles", "Geometry: Paint Tiles")
                .stands_in_for("helio.pass.paint")
                .before_phase(Phase::Forward, 0),
        );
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
            coverage(&graph(&["lit"]), &registry()).left_out,
            ["Cards", "Filter", "Foliage", "Paint"]
        );
    }

    #[test]
    fn a_forward_graph_with_a_gbuffer_part_draws_those_kinds_through_it() {
        let found = coverage(
            &graph(&[
                "lit",
                "base",
                "base_more",
                "grass",
                "grass_far",
                "cards",
                "filter",
            ]),
            &registry(),
        );
        assert!(found.left_out.is_empty());
        assert_eq!(found.through_gbuffer, ["Cards", "Foliage"]);
    }

    #[test]
    fn a_kind_with_a_forward_version_does_not_go_through_the_gbuffer() {
        let of = |names: &[&str]| coverage(&graph(names), &registry()).through_gbuffer;
        assert!(of(&["lit", "base", "paint", "paint_tiles"]).is_empty());
        assert_eq!(of(&["lit", "base", "paint"]), ["Paint"]);
    }

    #[test]
    fn a_graph_lit_from_a_gbuffer_or_without_surfaces_has_nothing_to_say() {
        let nodes = registry();
        for held in [&["base", "grass"][..], &[]] {
            assert_eq!(coverage(&graph(held), &nodes), Coverage::default());
        }
    }
}
