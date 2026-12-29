//! A built graph's passes and frame inputs, as these tests read them.

// What is unused depends on the test that has this module, so this is not `expect`.
#![allow(dead_code)]

use helio_core::graph::ports::{Direction, Source};
use helio_core::graph::{RenderGraph, RunState};

pub struct BuiltPass {
    pub name: &'static str,
    pub type_name: &'static str,
    /// Its input pins' columns.
    pub reads: Vec<&'static str>,
    /// Its output and modify pins' columns.
    pub writes: Vec<&'static str>,
}

/// Every pass in build order, with whether it is a member of the frame.
pub fn passes(graph: &RenderGraph) -> Vec<(BuiltPass, bool)> {
    let identities = graph.pass_identities();
    let states = graph.pass_states();
    let nodes = graph.nodes();
    identities
        .into_iter()
        .zip(states)
        .zip(nodes)
        .map(|((identity, state), (_, ports))| {
            let columns = |input: bool| {
                ports
                    .iter()
                    .filter(|port| (port.direction == Direction::Input) == input)
                    .map(|port| port.column)
                    .collect()
            };
            (
                BuiltPass {
                    name: identity.name,
                    type_name: identity.type_name,
                    reads: columns(true),
                    writes: columns(false),
                },
                state.state != RunState::NotMember,
            )
        })
        .collect()
}

/// The columns no pass produces (the host's, a publisher's, the scene's).
/// The graph is locked.
pub fn inputs(graph: &RenderGraph) -> Vec<String> {
    graph
        .columns()
        .iter()
        .filter(|column| column.source != Source::Passes)
        .map(|column| column.name.clone())
        .collect()
}
