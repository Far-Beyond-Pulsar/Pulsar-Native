//! Publishing a finished build to wherever players get it: a store or a host.
//!
//! The engine knows no store. A publisher plugin makes one [`Publisher`]
//! registration: which targets it takes, what its configuration still lacks
//! ([`Publisher::requirements`]) and how it uploads. Its configuration is the
//! plugin's ordinary project settings, so nothing here stores any of it, and a
//! publisher is offered only once its requirements are met.
//!
//! The editor keeps the checked list in [`publishers`] and, to publish, runs a
//! build configuration and hands the publisher what the platform plugins
//! packaged ([`PublishRequest`]).

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;

use engine_state::{EngineContext, ResourceHandle};

use crate::{BuildProfile, Requirement, RequirementState, TargetPlatform};

/// One platform's packaged build.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublishBuild {
    pub platform: TargetPlatform,
    /// What the platform's `package` made: usually the game's folder.
    pub artifact: PathBuf,
}

/// Finished builds to upload.
#[derive(Clone, Debug)]
pub struct PublishRequest {
    pub project_root: PathBuf,
    pub profile: BuildProfile,
    /// One per platform the publisher takes; never empty.
    pub builds: Vec<PublishBuild>,
    /// A folder of the publisher's own for what uploading needs (scripts,
    /// logs, caches). It survives between publishes.
    pub work_dir: PathBuf,
    /// Lines for the publish log, as they happen.
    pub log: smol::channel::Sender<String>,
}

/// One upload under way: what to tell the user, or why it failed.
pub type Publishing = Pin<Box<dyn Future<Output = Result<String, String>> + Send>>;

/// A publisher plugin's registration.
pub struct Publisher {
    /// The package that submitted it (`PluginBuilder::origin`). Its plugin's
    /// name titles the settings page, and its icon is the publisher's.
    pub origin: &'static str,
    /// Stable id: also the name of its project settings owner, which the
    /// editor watches to check the publisher again.
    pub id: &'static str,
    pub label: &'static str,
    /// Whether it can upload a build for `platform`.
    pub handles: fn(TargetPlatform) -> bool,
    /// What the configuration of the project at the path needs, each met or
    /// missing. Anything missing greys the publisher out. Reads settings and
    /// files: called off the UI thread.
    pub requirements: fn(&Path) -> Vec<Requirement>,
    /// Where a publish goes, shown before it starts: "app 480, branch beta".
    pub destination: fn(&Path) -> String,
    /// Upload. Dropping the future stops it.
    pub publish: fn(PublishRequest) -> Publishing,
}

impl pulsar_plugins::Contribution for Publisher {
    const CATEGORY: &'static str = "build.publisher";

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

pulsar_plugins::registration!(Publisher);

/// The publisher `id`, from the enabled plugins.
pub fn publisher(id: &str) -> Option<&'static Publisher> {
    pulsar_plugins::registered::<Publisher>().find(|publisher| publisher.id == id)
}

/// A publisher as last checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublisherState {
    pub id: &'static str,
    pub label: &'static str,
    pub origin: &'static str,
    /// What is missing, as "name: problem". Empty: configured.
    pub missing: Vec<String>,
}

impl PublisherState {
    pub fn ready(&self) -> bool {
        self.missing.is_empty()
    }
}

/// Check every enabled publisher against the project. Reads files: call off
/// the UI thread.
pub fn check_publishers(project_root: &Path) -> Vec<PublisherState> {
    pulsar_plugins::registered::<Publisher>()
        .map(|publisher| state_of(publisher, project_root))
        .collect()
}

fn state_of(publisher: &'static Publisher, project_root: &Path) -> PublisherState {
    let missing = (publisher.requirements)(project_root)
        .into_iter()
        .filter_map(missing)
        .collect();
    PublisherState {
        id: publisher.id,
        label: publisher.label,
        origin: publisher.origin,
        missing,
    }
}

fn missing(requirement: Requirement) -> Option<String> {
    match requirement.state {
        RequirementState::Missing { problem, .. } => {
            Some(format!("{}: {problem}", requirement.name))
        }
        _ => None,
    }
}

/// The checked publishers and the chosen one. A resource in the engine's store
/// ([`publishers`]), so views observe checks and choices without polling.
#[derive(Clone, Debug, Default)]
pub struct Publishers {
    list: Vec<PublisherState>,
    chosen: Option<&'static str>,
}

impl Publishers {
    /// Every enabled publisher, configured or not.
    pub fn list(&self) -> &[PublisherState] {
        &self.list
    }

    /// What the Publish button uses: the chosen publisher while it is
    /// configured, otherwise the first configured one. `None` when none is.
    pub fn selected(&self) -> Option<&PublisherState> {
        let ready = || self.list.iter().filter(|state| state.ready());
        ready()
            .find(|state| Some(state.id) == self.chosen)
            .or_else(|| ready().next())
    }

    /// Choose a configured publisher; returns whether `id` is one.
    pub fn choose(&mut self, id: &str) -> bool {
        let found = self.list.iter().find(|s| s.id == id && s.ready());
        if let Some(state) = found {
            self.chosen = Some(state.id);
        }
        found.is_some()
    }

    /// Take the result of a check. The choice is kept, so a publisher that is
    /// configured again is selected again.
    pub fn checked(&mut self, list: Vec<PublisherState>) {
        self.list = list;
    }
}

/// The editor's publishers.
pub fn publishers() -> ResourceHandle<Publishers> {
    EngineContext::global()
        .expect("the engine context is set up before the editor's views")
        .store
        .get_or_init::<Publishers>()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(id: &'static str, missing: &[&str]) -> PublisherState {
        PublisherState {
            id,
            label: id,
            origin: "test",
            missing: missing.iter().map(|m| (*m).to_owned()).collect(),
        }
    }

    #[test]
    fn a_publisher_that_is_not_configured_cannot_be_selected() {
        let mut publishers = Publishers::default();
        publishers.checked(vec![state("one", &["App: not set"])]);
        assert!(publishers.selected().is_none());
        assert!(!publishers.choose("one"));
        assert!(!publishers.choose("unknown"));
    }

    #[test]
    fn the_choice_survives_being_unconfigured_for_a_while() {
        let mut publishers = Publishers::default();
        publishers.checked(vec![state("one", &[]), state("two", &[])]);
        assert_eq!(publishers.selected().unwrap().id, "one");
        assert!(publishers.choose("two"));
        publishers.checked(vec![state("one", &[]), state("two", &["App: not set"])]);
        assert_eq!(publishers.selected().unwrap().id, "one");
        publishers.checked(vec![state("one", &[]), state("two", &[])]);
        assert_eq!(publishers.selected().unwrap().id, "two");
    }

    #[test]
    fn only_what_is_missing_greys_a_publisher() {
        assert_eq!(missing(Requirement::met("Tool", "here")), None);
        assert_eq!(missing(Requirement::unknown("Login", "not checked")), None);
        assert_eq!(
            missing(Requirement::missing("App", "not set", "set it")),
            Some("App: not set".to_owned())
        );
    }
}
