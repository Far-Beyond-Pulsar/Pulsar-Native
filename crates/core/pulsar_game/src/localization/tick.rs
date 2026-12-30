//! The tick loop's part: it installs the project's languages in the world
//! before scripts run, and after them notices that one was chosen.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use engine_backend::scene::lock::SceneLockExt;
use engine_fs::virtual_fs;
use pulsar_events::builtin::LanguageChanged;
use pulsar_events::gamma::Channel;
use pulsar_localization::{Files, Localization};
use pulsar_settings::project::localization::Languages;

use crate::net::NetRole;
use crate::tick::TickLoop;

/// The player's choice, in the folder of the saved games.
const CHOICE_FILE: &str = "language.txt";
/// More than any language code needs; a longer file is not one of ours.
const MAX_CHOICE: usize = 64;

/// What the tick loop knows of the game's language.
#[derive(Default)]
pub(crate) struct LanguageFlow {
    /// Of the world as last seen: a world that replaces it goes on from here.
    current: Option<Arc<Localization>>,
    /// The revision whose choice was kept and announced.
    seen: u64,
}

fn read_choice(file: &Path) -> Option<String> {
    let bytes = virtual_fs::is_file(file)
        .then(|| virtual_fs::read_file_prefix(file, MAX_CHOICE).ok())
        .flatten()?;
    let code = String::from_utf8(bytes).ok()?.trim().to_owned();
    (!code.is_empty()).then_some(code)
}

fn keep_choice(file: &Path, code: &str) -> anyhow::Result<()> {
    if let Some(folder) = file.parent() {
        virtual_fs::create_dir_all(folder)?;
    }
    virtual_fs::write_file_atomically(file, code.as_bytes())
}

impl TickLoop {
    /// Where the player's choice is kept; `None` where there is no player.
    fn language_choice_file(&self) -> Option<PathBuf> {
        if self.net_role() == NetRole::DedicatedServer {
            return None;
        }
        Some(self.save_store()?.dir().join(CHOICE_FILE))
    }

    /// Give the world the game's languages, before scripts run. One lookup and
    /// a compare once it has them.
    pub(crate) fn install_languages(&mut self) {
        let texts = {
            let store = self.scene_store.read_traced();
            pulsar_localization::of(&store.world)
        };
        if texts.is_installed() {
            return;
        }
        if let Some(current) = &self.language.current {
            // Another world took the place of the one before.
            texts.continue_from(current);
            self.language.current = Some(texts);
            return;
        }
        // No content yet: the next tick asks again.
        let Some(content) = self.content_for_levels() else {
            return;
        };
        let settings = Languages::from_config(engine_state::settings::global_config());
        let chosen = self.language_choice_file().as_deref().and_then(read_choice);
        let follow = settings.follow_system && self.net_role() != NetRole::DedicatedServer;
        let system = follow.then(system_language).flatten();
        texts.install(
            Files::of(content.root()),
            &settings.source,
            chosen.as_deref().into_iter().chain(system.as_deref()),
        );
        tracing::info!(
            language = texts.language().code(),
            available = ?texts.available(),
            "Language"
        );
        self.language.seen = texts.revision();
        self.language.current = Some(texts);
    }

    /// After scripts ran: a language one of them chose is kept for the next
    /// start, and `LanguageChanged` announces it.
    pub(crate) fn follow_language(&mut self) {
        let Some(texts) = &self.language.current else {
            return;
        };
        let revision = texts.revision();
        if revision == self.language.seen {
            return;
        }
        self.language.seen = revision;
        let language = texts.language().code().to_owned();
        tracing::info!(%language, "Language set");
        if let Some(file) = self.language_choice_file() {
            if let Err(error) = keep_choice(&file, &language) {
                tracing::warn!("the chosen language cannot be kept: {error:#}");
            }
        }
        self.events
            .publish(Channel::Global, LanguageChanged { language });
    }
}

/// The language the player's system is set to.
fn system_language() -> Option<String> {
    sys_locale::get_locale()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_choice_is_read_back_and_nonsense_is_none() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("saves").join(CHOICE_FILE);
        assert_eq!(read_choice(&file), None);
        keep_choice(&file, "pt-BR").unwrap();
        assert_eq!(read_choice(&file).as_deref(), Some("pt-BR"));
        keep_choice(&file, "de").unwrap();
        assert_eq!(read_choice(&file).as_deref(), Some("de"));
        virtual_fs::write_file(&file, &[0xff, 0xfe]).unwrap();
        assert_eq!(read_choice(&file), None);
    }
}
