//! What of a build may leave this machine, and what happens when the cluster
//! cannot take it. A build configuration holds a [`BuildPolicy`]; where the
//! cluster is stays in [`ClusterConfig`](crate::ClusterConfig).
//!
//! Jobs are submitted from deep inside plugins, and one build runs at a time,
//! so the policy is the process's: whoever runs a build holds [`set_policy`].
//! Only the host's copy of this crate counts, which is also the one that runs
//! a plugin library's jobs ([`share`](crate::share)).

use parking_lot::RwLock;
use serde::{Deserialize, Serialize};

/// Where a build's work runs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    /// Everything that can leave this machine does.
    #[default]
    Cluster,
    /// Each step says for itself.
    Mixed,
    ThisPc,
}

/// Where one step runs, with [`Place::Mixed`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepPlace {
    Cluster,
    ThisPc,
}

/// What happens to work that the cluster cannot take.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fallback {
    #[default]
    RunHere,
    Fail,
}

/// Where the work of a build runs. It is saved with a project, so it never
/// holds an address, a key or a path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct BuildPolicy {
    pub place: Place,
    /// Compiling libraries. This and the next three count only with
    /// [`Place::Mixed`].
    pub compile: StepPlace,
    /// Compiling and linking programs. Only a build that compiles on the
    /// cluster can link there.
    pub link: StepPlace,
    /// Every builder whose kind does not start with `pack.`.
    pub cook: StepPlace,
    pub pack: StepPlace,
    pub fallback: Fallback,
    /// How long a job waits for a free agent.
    pub wait_minutes: u32,
    /// A compile that reads more than this stays here.
    pub max_input_mb: u32,
    /// A crate with less Rust than this is compiled here.
    pub min_source_kb: u32,
    /// How many compiles cargo starts at once; 0 lets the build choose.
    pub jobs: u32,
    /// How many times work is offered to the cluster before `fallback`.
    pub tries: u32,
    /// The only machines that may do the work; empty means any.
    pub machines: Vec<String>,
    /// Builds with a higher number go first; 0 is usual.
    pub priority: i32,
    /// Take results that the cluster kept of the same work.
    pub cache: bool,
}

impl Default for BuildPolicy {
    fn default() -> Self {
        Self::DEFAULT
    }
}

impl BuildPolicy {
    const DEFAULT: Self = Self {
        place: Place::Cluster,
        compile: StepPlace::Cluster,
        link: StepPlace::ThisPc,
        cook: StepPlace::Cluster,
        pack: StepPlace::Cluster,
        fallback: Fallback::RunHere,
        wait_minutes: 10,
        max_input_mb: 16_384,
        min_source_kb: 0,
        jobs: 0,
        tries: 3,
        machines: Vec::new(),
        priority: 0,
        cache: true,
    };

    fn away(&self, step: StepPlace) -> bool {
        match self.place {
            Place::Cluster => true,
            Place::Mixed => step == StepPlace::Cluster,
            Place::ThisPc => false,
        }
    }

    pub fn compiles_away(&self) -> bool {
        self.away(self.compile)
    }

    pub fn links_away(&self) -> bool {
        self.compiles_away() && self.away(self.link)
    }

    pub fn cooks_away(&self) -> bool {
        self.away(self.cook)
    }

    pub fn packs_away(&self) -> bool {
        self.away(self.pack)
    }

    /// Whether jobs of the builder `kind` are sent to the cluster.
    pub fn sends(&self, kind: &str) -> bool {
        if kind.starts_with("pack.") {
            self.packs_away()
        } else {
            self.cooks_away()
        }
    }

    /// What the cluster is told of a build that is submitted to it.
    #[cfg(any(feature = "cluster", test))]
    pub(crate) fn submission(&self) -> nebula_proto::wire::Policy {
        nebula_proto::wire::Policy {
            only: self.machines.clone(),
            never: Vec::new(),
            priority: self.priority,
            fresh: !self.cache,
        }
    }

    /// What `nebula-rustc` is told, for a build that compiles on the cluster.
    pub fn compile_env(&self) -> Vec<(&'static str, String)> {
        let queue_ms = u64::from(self.wait_minutes) * 60_000;
        let mut env = vec![
            ("NEBULA_RUSTC_MIN_SOURCE_KB", self.min_source_kb.to_string()),
            ("NEBULA_RUSTC_MAX_INPUT_MB", self.max_input_mb.to_string()),
            ("NEBULA_RUSTC_QUEUE_MS", queue_ms.to_string()),
            ("NEBULA_RUSTC_TRIES", self.tries.to_string()),
            ("NEBULA_PRIORITY", self.priority.to_string()),
            ("NEBULA_MACHINES", self.machines.join(",")),
        ];
        if !self.cache {
            env.push(("NEBULA_CACHE", "0".to_owned()));
        }
        if self.fallback == Fallback::Fail {
            env.push(("NEBULA_RUSTC_REQUIRE", "1".to_owned()));
        }
        if !self.links_away() {
            env.push(("NEBULA_RUSTC_LINK", "0".to_owned()));
        }
        env
    }
}

static POLICY: RwLock<BuildPolicy> = RwLock::new(BuildPolicy::DEFAULT);

/// The policy of the build that is running, or the default one.
pub fn policy() -> BuildPolicy {
    POLICY.read().clone()
}

/// Run what follows under `policy`, until the guard is dropped.
#[must_use = "the policy lasts as long as the guard"]
pub fn set_policy(policy: BuildPolicy) -> PolicyGuard {
    // A build that starts asks the cluster again, whatever the last one found.
    #[cfg(feature = "cluster")]
    crate::cluster::forget_failure();
    PolicyGuard {
        before: std::mem::replace(&mut *POLICY.write(), policy),
    }
}

/// Puts the policy back that [`set_policy`] replaced.
pub struct PolicyGuard {
    before: BuildPolicy,
}

impl Drop for PolicyGuard {
    fn drop(&mut self) {
        *POLICY.write() = std::mem::take(&mut self.before);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn away(policy: &BuildPolicy) -> [bool; 4] {
        [
            policy.compiles_away(),
            policy.links_away(),
            policy.cooks_away(),
            policy.packs_away(),
        ]
    }

    #[test]
    fn steps_choose_for_themselves_only_when_mixed() {
        let mut policy = BuildPolicy::default();
        policy.cook = StepPlace::ThisPc;
        assert_eq!(away(&policy), [true; 4]);
        policy.place = Place::ThisPc;
        assert_eq!(away(&policy), [false; 4]);
        policy.place = Place::Mixed;
        assert_eq!(away(&policy), [true, false, false, true]);
        assert!(policy.sends("pack.compress") && !policy.sends("cook.texture"));
        policy.link = StepPlace::Cluster;
        assert!(policy.links_away());
        policy.compile = StepPlace::ThisPc;
        assert!(!policy.links_away(), "nothing is there to send the link");
    }

    #[test]
    fn the_wrapper_is_told_the_limits_and_when_links_stay() {
        let mut policy = BuildPolicy {
            wait_minutes: 2,
            max_input_mb: 100,
            min_source_kb: 8,
            tries: 4,
            priority: -1,
            machines: vec!["a".to_owned(), "b".to_owned()],
            ..BuildPolicy::default()
        };
        let limits = [
            ("NEBULA_RUSTC_MIN_SOURCE_KB", "8".to_owned()),
            ("NEBULA_RUSTC_MAX_INPUT_MB", "100".to_owned()),
            ("NEBULA_RUSTC_QUEUE_MS", "120000".to_owned()),
            ("NEBULA_RUSTC_TRIES", "4".to_owned()),
            ("NEBULA_PRIORITY", "-1".to_owned()),
            ("NEBULA_MACHINES", "a,b".to_owned()),
        ];
        assert_eq!(policy.compile_env(), limits);
        policy.place = Place::Mixed;
        let env = policy.compile_env();
        assert_eq!(env[..6], limits);
        assert_eq!(env[6..], [("NEBULA_RUSTC_LINK", "0".to_owned())]);
        policy.place = Place::Cluster;
        policy.cache = false;
        policy.fallback = Fallback::Fail;
        let more = ["NEBULA_CACHE", "NEBULA_RUSTC_REQUIRE"];
        let names: Vec<_> = policy.compile_env().iter().map(|(name, _)| *name).collect();
        assert_eq!(names[6..], more);
        assert!(policy.submission().fresh && policy.submission().allows("b"));
    }

    #[test]
    fn a_guard_puts_the_policy_before_it_back() {
        let here = BuildPolicy {
            place: Place::ThisPc,
            ..BuildPolicy::default()
        };
        let outer = set_policy(here.clone());
        {
            let _inner = set_policy(BuildPolicy {
                jobs: 3,
                ..BuildPolicy::default()
            });
            assert_eq!(policy().jobs, 3);
        }
        assert_eq!(policy(), here);
        drop(outer);
        assert_eq!(policy(), BuildPolicy::default());
    }
}
