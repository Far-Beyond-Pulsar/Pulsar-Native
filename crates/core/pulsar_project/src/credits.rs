//! Whom the editor credits: the enabled plugins' [`pulsar_plugins::Credit`]s,
//! the project's own plugins included. Those are read from their folders, so
//! the loading screen credits what the project's game is built with before,
//! and even if, the editor loads their libraries.

use std::path::Path;

use engine_fs::virtual_fs;
use pulsar_plugins::{credit_logo, Credit, IconFormat, PluginDescriptor, ProjectPlugins};

use crate::external::HOST;
use crate::local_plugins::{self, TrustStore};
use crate::paths;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shown {
    pub name: String,
    pub text: String,
    /// The encoded image.
    pub logo: Option<(IconFormat, Vec<u8>)>,
}

/// The largest logo read.
const MAX_LOGO: u64 = 4 << 20;

/// The credits of the plugins this program has and the open project uses, and
/// of the project's own that are built into its game. Reads files.
pub fn shown(project: Option<&Path>, listed: &ProjectPlugins, trust: &TrustStore) -> Vec<Shown> {
    let installed = pulsar_plugins::installed();
    let mut shown = Vec::new();
    for plugin in installed {
        if pulsar_plugins::origin_enabled(&plugin.root) {
            shown.extend(plugin.credits.iter().map(|credit| {
                show(credit, |logo| {
                    credit_logo(&plugin.id, logo).map(<[u8]>::to_vec)
                })
            }));
        }
    }
    if let Some(project) = project {
        shown.extend(of_project(project, listed, trust, installed));
    }
    shown
}

fn of_project(
    project: &Path,
    listed: &ProjectPlugins,
    trust: &TrustStore,
    installed: &[PluginDescriptor],
) -> Vec<Shown> {
    if !trust.allows(project) {
        return Vec::new();
    }
    let external = trust.external();
    let mut shown = Vec::new();
    for plugin in local_plugins::discover(project).plugins {
        let descriptor = &plugin.descriptor;
        let enabled = listed
            .listed
            .get(&descriptor.id)
            .copied()
            .unwrap_or(descriptor.enabled_by_default);
        // One whose library is loaded is among the installed.
        if !enabled
            || installed.iter().any(|other| other.id == descriptor.id)
            || external.lacking(descriptor, HOST).is_some()
        {
            continue;
        }
        let folder = paths::join(project, &plugin.dir);
        shown.extend(
            descriptor
                .credits
                .iter()
                .map(|credit| show(credit, |logo| read(&folder.join(logo)))),
        );
    }
    shown
}

fn show(credit: &Credit, bytes: impl Fn(&str) -> Option<Vec<u8>>) -> Shown {
    Shown {
        name: credit.name.clone(),
        text: credit.text.clone(),
        logo: credit
            .logo
            .as_deref()
            .and_then(|logo| Some((credit.format()?, bytes(logo)?))),
    }
}

fn read(path: &Path) -> Option<Vec<u8>> {
    if virtual_fs::metadata(path).ok()?.size > MAX_LOGO {
        return None;
    }
    virtual_fs::read_file(path).ok()
}
