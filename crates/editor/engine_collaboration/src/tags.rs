//! Which paths replicate, and how. The default is *shared*: every field of a
//! scene object replicates. A tag narrows that for a path prefix.

use collab::{Mode, Policy, Rate, Role};

#[derive(Clone, Debug)]
pub struct Tags {
    rules: Vec<(String, Policy)>,
    default: Policy,
}

impl Default for Tags {
    /// What the level editor replicates by default: everything shared, a
    /// transform streams (merged while unsent) and the editor's own keys stay
    /// on the machine.
    fn default() -> Self {
        Tags {
            rules: Vec::new(),
            default: Policy::SHARED,
        }
        .rule("transform", Policy::SHARED.rate(Rate::Coalesce(16)))
        .local("props/__editor")
        .local("scene_path")
    }
}

impl Tags {
    /// A table where everything is shared and nothing else is said.
    pub fn all_shared() -> Self {
        Tags {
            rules: Vec::new(),
            default: Policy::SHARED,
        }
    }

    pub fn rule(mut self, prefix: &str, policy: Policy) -> Self {
        self.rules.push((prefix.to_string(), policy));
        self
    }

    /// Never leaves this machine.
    pub fn local(self, prefix: &str) -> Self {
        self.rule(prefix, Policy::LOCAL)
    }

    /// Only an Admin may edit.
    pub fn admin_only(self, prefix: &str) -> Self {
        self.rule(prefix, Policy::SHARED.role(Role::Admin))
    }

    /// Only the host may edit (a setting the session owner controls).
    pub fn host_only(self, prefix: &str) -> Self {
        self.rule(prefix, Policy::SHARED.mode(Mode::HostOnly))
    }

    /// The policy of `path`: the longest rule whose prefix matches on a
    /// segment boundary, else the default.
    pub fn policy(&self, path: &str) -> Policy {
        let mut best: Option<(usize, Policy)> = None;
        for (prefix, policy) in &self.rules {
            let hit = path == prefix
                || (path.len() > prefix.len()
                    && path.starts_with(prefix.as_str())
                    && path.as_bytes()[prefix.len()] == b'/');
            if hit && best.is_none_or(|(n, _)| prefix.len() >= n) {
                best = Some((prefix.len(), *policy));
            }
        }
        best.map_or(self.default, |(_, p)| p)
    }

    /// True when the path is replicated at all.
    pub fn replicates(&self, path: &str) -> bool {
        !matches!(self.policy(path).mode, Mode::Local | Mode::PresenceOnly)
    }
}
