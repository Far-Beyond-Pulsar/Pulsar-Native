//! Asking a cluster what it is doing, for a view of it. Nothing here changes
//! the cluster. Every call blocks, and must not be made from inside an
//! asynchronous runtime or on the thread that draws.

use std::time::Duration;

use futures_util::future::join_all;
use nebula_client::Client;
use nebula_proto::wire::{
    BuildStatus, CheckAnswer, ClusterStatus, CompileNote, LaneRun, Requirements,
};
use nebula_proto::{BuildId, BuilderRef, Event, SetInfo};

/// How long [`Monitor::events`] waits for the next event before it gives what
/// it has.
const WAIT: Duration = Duration::from_millis(250);

/// The most events one call of [`Monitor::events`] gives.
const EVENTS: usize = 10_000;

/// A connection that asks a cluster about itself.
pub struct Monitor {
    runtime: tokio::runtime::Runtime,
    client: Client,
    config: crate::ClusterConfig,
}

impl Monitor {
    /// Fails when no coordinator leads within the configuration's patience.
    pub fn connect(config: crate::ClusterConfig) -> Result<Self, String> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| e.to_string())?;
        let keys = super::keys(&config)?;
        let client = runtime
            .block_on(Client::connect_with(
                config.coordinators.clone(),
                &keys,
                config.patience,
            ))
            .map_err(|e| e.to_string())?;
        Ok(Self {
            runtime,
            client,
            config,
        })
    }

    /// A connection to one cell of the same cluster, with the same key.
    pub fn cell(&self, coordinators: Vec<String>) -> Result<Self, String> {
        Self::connect(crate::ClusterConfig {
            coordinators,
            ..self.config.clone()
        })
    }

    /// The coordinators, agents, builds and cells.
    pub fn status(&self) -> Result<ClusterStatus, String> {
        self.runtime
            .block_on(self.client.cluster())
            .map_err(|e| e.to_string())
    }

    /// What ran on the lanes since `after`, which the last call gave, or all
    /// that the cluster keeps for 0; and what to ask after next time. A run is
    /// told again when it ends.
    pub fn history(&self, after: u64) -> Result<(Vec<LaneRun>, u64), String> {
        self.runtime
            .block_on(self.client.history(after))
            .map_err(|e| e.to_string())
    }

    /// The compiles that ran on no agent, or failed on one, as `nebula-rustc`
    /// told the cluster of them since `after`; and what to ask after next time.
    pub fn notes(&self, after: u64) -> Result<(Vec<CompileNote>, u64), String> {
        self.runtime
            .block_on(self.client.notes(after))
            .map_err(|e| e.to_string())
    }

    /// The jobs of each of `builds`, asked for at once.
    pub fn builds(&self, builds: &[BuildId]) -> Vec<Result<BuildStatus, String>> {
        self.runtime
            .block_on(join_all(builds.iter().map(|b| self.client.status(*b))))
            .into_iter()
            .map(|told| told.map_err(|e| e.to_string()))
            .collect()
    }

    /// The events of each of `builds` from its beginning, asked for at once, as
    /// far as they are told without waiting long.
    pub fn told(&self, builds: &[BuildId]) -> Vec<Result<Vec<Event>, String>> {
        let each = builds.iter().map(|b| self.next_events(*b, 0));
        self.runtime
            .block_on(join_all(each))
            .into_iter()
            .map(|told| told.map(|(events, _)| events))
            .collect()
    }

    /// The jobs of one build.
    pub fn build(&self, build: BuildId) -> Result<BuildStatus, String> {
        self.runtime
            .block_on(self.client.status(build))
            .map_err(|e| e.to_string())
    }

    /// The current plugin set and the cluster's settings.
    pub fn plugins(&self) -> Result<SetInfo, String> {
        self.runtime
            .block_on(self.client.plugins())
            .map_err(|e| e.to_string())
    }

    /// Whether the cluster would run a build that needs these builders.
    pub fn check_build(&self, builders: Vec<BuilderRef>) -> Result<CheckAnswer, String> {
        let requirements = vec![Requirements::default(); builders.len()];
        self.runtime
            .block_on(self.client.check_build(builders, requirements))
            .map_err(|e| e.to_string())
    }

    /// The events of `build` numbered after `after`, as far as they are told
    /// without waiting long, and the number to ask after next time.
    pub fn events(&self, build: BuildId, after: u64) -> Result<(Vec<Event>, u64), String> {
        self.runtime.block_on(self.next_events(build, after))
    }

    async fn next_events(&self, build: BuildId, after: u64) -> Result<(Vec<Event>, u64), String> {
        let mut follow = self.client.follow_after(build, after);
        let mut events = Vec::new();
        while events.len() < EVENTS {
            match tokio::time::timeout(WAIT, follow.next()).await {
                Ok(Ok(Some(event))) => events.push(event),
                Ok(Ok(None)) | Err(_) => break,
                Ok(Err(e)) if events.is_empty() => return Err(e.to_string()),
                Ok(Err(_)) => break,
            }
        }
        Ok((events, follow.cursor()))
    }
}
