//! How the editor asks before it runs a language server's managed install:
//! the footer's menu and the plugin's page share the same question, offer and
//! call into `LanguageServers::install`.

use gpui::{App, Entity};
use pulsar_lsp::{LanguageServer, LanguageServers, ServerId};
use rust_i18n::t;
use ui::confirm::Confirmation;

/// A managed install on offer, as the footer and the plugin page show it.
#[derive(Clone, Debug, PartialEq)]
pub struct InstallOffer {
    pub label: &'static str,
    /// What it will download and where it goes, shown before the person
    /// chooses it.
    pub description: String,
}

impl InstallOffer {
    /// The offer of `server`, when its spec has a managed install.
    pub fn of(server: &LanguageServer) -> Option<Self> {
        server.installer().map(|installer| Self {
            label: installer.label,
            description: (installer.describe)(),
        })
    }

    /// The approval question's heading.
    pub fn title(&self) -> String {
        t!("LanguageServer.Install.Title").into_owned()
    }

    /// The approval question's confirm label.
    pub fn confirm(&self) -> String {
        t!("LanguageServer.Install.Confirm").into_owned()
    }

    /// The approval question's cancel label.
    pub fn cancel(&self) -> String {
        t!("LanguageServer.Install.Cancel").into_owned()
    }

    /// The question as a confirmation modal for a window.
    pub fn confirmation(&self) -> Confirmation {
        Confirmation::new(self.title())
            .message(self.description.clone())
            .ok_text(self.confirm())
            .cancel_text(self.cancel())
    }
}

/// The confirmation for `id`'s install, built when it is asked for so the
/// installer's description is not called on every draw.
pub fn confirmation(
    servers: &Entity<LanguageServers>,
    id: &ServerId,
    cx: &App,
) -> Option<Confirmation> {
    let service = servers.read(cx);
    let server = service.server(id, cx)?;
    let server = server.read(cx);
    InstallOffer::of(server).map(|offer| offer.confirmation())
}

/// Run the install the person approved. The one call both the footer and the
/// plugin's page use.
pub fn run_install(servers: &Entity<LanguageServers>, id: &ServerId, cx: &mut App) {
    servers.update(cx, |servers, cx| servers.install(id, cx));
}
