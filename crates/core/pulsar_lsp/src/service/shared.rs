//! One [`LanguageServers`] per project, however many windows show it.
//!
//! Every window asks for the service of its project root
//! ([`LanguageServers::shared`]). The registry holds it weakly: the windows
//! own it, so its servers end with the last of them.

use std::collections::HashMap;
use std::path::Path;

use gpui::{App, AppContext as _, Entity, Global, WeakEntity};

use super::LanguageServers;
use crate::path_utils::path_key;

#[cfg(test)]
mod tests;

/// The live services by the [`path_key`] of their project root.
#[derive(Default)]
struct SharedServices(HashMap<String, WeakEntity<LanguageServers>>);

impl Global for SharedServices {}

impl LanguageServers {
    /// The service of the project at `root`: the one another window already
    /// runs, or a new one with the project opened in it. Without a project
    /// there is nothing to share, so the caller gets a service of its own.
    ///
    /// Keyed by root because a service has one project: opening another in it
    /// ([`LanguageServers::set_project`]) stops the first one's servers.
    pub fn shared(root: Option<&Path>, cx: &mut App) -> Entity<Self> {
        let Some(root) = root else {
            return cx.new(Self::new);
        };
        let key = path_key(root);
        let services = &mut cx.default_global::<SharedServices>().0;
        services.retain(|_, service| service.upgrade().is_some());
        if let Some(service) = services.get(&key).and_then(WeakEntity::upgrade) {
            return service;
        }
        let service = cx.new(Self::new);
        service.update(cx, |service, cx| {
            service.set_project(root.to_path_buf(), cx)
        });
        cx.default_global::<SharedServices>()
            .0
            .insert(key, service.downgrade());
        service
    }
}
