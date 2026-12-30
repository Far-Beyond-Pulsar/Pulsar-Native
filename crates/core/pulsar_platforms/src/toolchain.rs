//! What every build on this machine needs, whatever it targets: the
//! toolchain of the game's language. The language's plugin registers it
//! ([`ToolchainCheck`]), so this crate names no tool.

use std::path::Path;

use crate::{Requirement, TargetContext, support_for};

/// A plugin's check of the tools every build runs.
pub struct ToolchainCheck {
    /// The plugin that registered it.
    pub origin: &'static str,
    pub id: &'static str,
    pub label: &'static str,
    /// What the project at this folder is built with, each found or missing.
    /// Runs tools: call off the UI thread.
    pub requirements: fn(&Path) -> Vec<Requirement>,
}

impl pulsar_plugins::Contribution for ToolchainCheck {
    const CATEGORY: &'static str = "build.toolchain";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.id.into()
    }

    fn label(&self) -> String {
        self.label.into()
    }
}

pulsar_plugins::registration!(ToolchainCheck);

/// Everything missing to build the project for `context`'s target: the
/// toolchain, then what the target's platform needs. Empty when the build can
/// start. Runs tools: call off the UI thread.
pub fn missing_requirements(context: &TargetContext<'_>) -> Vec<Requirement> {
    let mut found: Vec<Requirement> = pulsar_plugins::registered::<ToolchainCheck>()
        .flat_map(|check| (check.requirements)(context.project_root))
        .collect();
    if let Some(support) = support_for(context.platform) {
        found.extend((support.requirements)(context));
    }
    found.retain(Requirement::is_missing);
    found
}

/// `missing` as the text of a build's error.
pub fn missing_text(missing: &[Requirement]) -> String {
    missing
        .iter()
        .filter_map(|requirement| match &requirement.state {
            crate::RequirementState::Missing { problem, remedy } => {
                Some(format!("{}: {problem}\n    {remedy}", requirement.name))
            }
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn something_missing_is_said_with_how_to_get_it() {
        let text = missing_text(&[
            Requirement::met("SDK", "here"),
            Requirement::missing("NDK", "not found", "install it"),
            Requirement::unknown("Target", "not checked"),
        ]);
        assert_eq!(text, "NDK: not found\n    install it");
    }
}
