//! The language a world is shown in.
//!
//! It belongs to the world and not to the process, so a game played inside the
//! editor leaves the editor's own worlds alone. The host installs the project's
//! files when it takes a world up; until then, and in a world nobody hosts,
//! every text is shown as it is.

use std::collections::HashMap;
use std::sync::{Arc, PoisonError, RwLock};

use pulsar_scenedb::World;

use crate::{Files, Font, Language, code};

#[derive(Clone, Debug, Default)]
struct State {
    files: Arc<Files>,
    source: String,
    language: Arc<Language>,
    /// What each language calls itself, read when first asked for.
    names: HashMap<String, String>,
}

/// The languages of a game and the one being shown, kept beside its world
/// ([`of`]).
#[derive(Debug, Default)]
pub struct Localization(RwLock<State>);

/// The [`Localization`] of `world`.
pub fn of(world: &World) -> Arc<Localization> {
    world.extension::<Localization>()
}

impl Localization {
    fn read<R>(&self, read: impl FnOnce(&State) -> R) -> R {
        read(&self.0.read().unwrap_or_else(PoisonError::into_inner))
    }

    fn write<R>(&self, write: impl FnOnce(&mut State) -> R) -> R {
        write(&mut self.0.write().unwrap_or_else(PoisonError::into_inner))
    }

    /// Take the game's languages: its translation `files`, and `source`, the
    /// language its texts are written in. The first of `wanted` that the game
    /// has is shown, else the source language.
    pub fn install<'a>(
        &self,
        files: Files,
        source: &str,
        wanted: impl IntoIterator<Item = &'a str>,
    ) {
        let codes = with_source(&files, source);
        let chosen = wanted
            .into_iter()
            .find_map(|wanted| code::best(wanted, codes.iter().map(String::as_str)))
            .unwrap_or(source);
        self.write(|state| {
            let revision = state.language.revision() + 1;
            *state = State {
                language: Arc::new(Language::load(&files, chosen, source, revision)),
                files: Arc::new(files),
                source: source.to_owned(),
                names: HashMap::new(),
            };
        });
    }

    /// Go on with the languages of `other`, for a world that replaces another.
    pub fn continue_from(&self, other: &Self) {
        let theirs = other.read(State::clone);
        self.write(|state| *state = theirs);
    }

    /// Whether [`install`](Self::install) or
    /// [`continue_from`](Self::continue_from) was called.
    pub fn is_installed(&self) -> bool {
        self.revision() != 0
    }

    /// Show the language of the game that suits `wanted` best and return its
    /// code. The error says why nothing changed.
    pub fn set(&self, wanted: &str) -> Result<String, String> {
        let (files, source) = self.read(|state| (state.files.clone(), state.source.clone()));
        let codes = with_source(&files, &source);
        let Some(chosen) = code::best(wanted, codes.iter().map(String::as_str)) else {
            return Err(format!(
                "the game has no `{wanted}`; it has {}",
                codes.join(", ")
            ));
        };
        if self.read(|state| state.language.code() == chosen) {
            return Ok(chosen.to_owned());
        }
        // Read outside the lock: the renderer asks for the language meanwhile.
        let mut language = Language::load(&files, chosen, &source, 0);
        self.write(|state| {
            language.revise(state.language.revision() + 1);
            state.language = Arc::new(language);
        });
        Ok(chosen.to_owned())
    }

    /// The language being shown.
    pub fn language(&self) -> Arc<Language> {
        self.read(|state| state.language.clone())
    }

    /// [`Language::revision`] of the language being shown.
    pub fn revision(&self) -> u64 {
        self.read(|state| state.language.revision())
    }

    /// The fonts for the game's languages ([`Files::fonts`]). Lists a folder:
    /// ask when the language changes.
    pub fn fonts(&self) -> Vec<Font> {
        let (files, source) = self.read(|state| (state.files.clone(), state.source.clone()));
        files.fonts(&source)
    }

    /// The codes of the languages the game has, the source language included.
    pub fn available(&self) -> Vec<String> {
        self.read(|state| with_source(&state.files, &state.source))
    }

    /// What the language `code` calls itself: the `$name` of its file, else
    /// the code.
    pub fn name_of(&self, code: &str) -> String {
        if let Some(name) = self.read(|state| state.names.get(code).cloned()) {
            return name;
        }
        let files = self.read(|state| state.files.clone());
        let name = files
            .codes()
            .iter()
            .find(|have| code::same(have, code))
            .and_then(|file| files.read(file).ok()?.name().map(str::to_owned))
            .unwrap_or_else(|| code.to_owned());
        // Only the game's own codes are kept, so a script that makes codes up
        // does not fill the memory.
        if self.available().iter().any(|have| have == code) {
            self.write(|state| state.names.insert(code.to_owned(), name.clone()));
        }
        name
    }
}

/// The codes of `files`, with `source` when it needs no file of its own.
fn with_source(files: &Files, source: &str) -> Vec<String> {
    let mut codes = files.codes().to_vec();
    if !source.is_empty() && !codes.iter().any(|have| code::same(have, source)) {
        codes.push(source.to_owned());
        codes.sort_unstable();
    }
    codes
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(files: &[(&str, &str)]) -> tempfile::TempDir {
        let project = tempfile::tempdir().unwrap();
        let folder = project.path().join(crate::FOLDER);
        for (name, text) in files {
            engine_fs::virtual_fs::create_dir_all(&folder).unwrap();
            engine_fs::virtual_fs::write_file(&folder.join(name), text.as_bytes()).unwrap();
        }
        project
    }

    fn installed(files: &[(&str, &str)], wanted: &[&str]) -> Localization {
        let project = project(files);
        let localization = Localization::default();
        localization.install(Files::of(project.path()), "en", wanted.iter().copied());
        localization
    }

    const DE: (&str, &str) = (
        "de.json",
        r#"{"$name": "Deutsch", "Play": "Spielen",
            "%{count} coins": {"one": "%{count} Münze", "other": "%{count} Münzen"}}"#,
    );

    #[test]
    fn a_world_nobody_hosts_shows_texts_as_they_are() {
        let localization = Localization::default();
        let language = localization.language();
        assert!(!localization.is_installed() && language.is_empty());
        assert_eq!(language.translate("Play"), "Play");
        assert_eq!(language.translate_count("%{count} coins", 3), "3 coins");
        assert!(localization.available().is_empty());
    }

    #[test]
    fn the_first_wanted_language_the_game_has_is_shown() {
        let texts = installed(&[DE], &["fr-FR", "de-AT", "en"]);
        let language = texts.language();
        assert_eq!(language.code(), "de");
        assert_eq!(language.translate("Play"), "Spielen");
        assert_eq!(language.translate("Quit"), "Quit", "not translated");
        assert_eq!(language.translate_count("%{count} coins", 1), "1 Münze");
        assert_eq!(language.translate_count("%{count} coins", 7), "7 Münzen");
        assert_eq!(texts.available(), ["de", "en"]);
        assert_eq!(installed(&[DE], &["fr"]).language().code(), "en");
    }

    #[test]
    fn what_a_language_lacks_comes_from_the_ones_after_it() {
        let files = [
            (
                "en.json",
                r#"{"menu.quit": "Quit", "menu.play": "Play", "x": "X"}"#,
            ),
            ("pt.json", r#"{"menu.quit": "Sair", "menu.play": "Jogar"}"#),
            ("pt-BR.json", r#"{"menu.quit": "Fechar"}"#),
        ];
        let language = installed(&files, &["pt-BR"]).language();
        assert_eq!(language.translate("menu.quit"), "Fechar");
        assert_eq!(language.translate("menu.play"), "Jogar");
        assert_eq!(language.translate("x"), "X");
        assert_eq!(language.translate("y"), "y");
    }

    #[test]
    fn changing_the_language_moves_the_revision_once() {
        let project = project(&[DE, ("ja.json", r#"{"Play": "プレイ"}"#)]);
        let texts = Localization::default();
        texts.install(Files::of(project.path()), "en", []);
        let first = texts.revision();
        assert_eq!(texts.set("de_DE"), Ok("de".to_owned()));
        assert_eq!(texts.revision(), first + 1);
        assert_eq!(texts.set("de"), Ok("de".to_owned()));
        assert_eq!(texts.revision(), first + 1, "it was shown already");
        let error = texts.set("ko").unwrap_err();
        assert!(error.contains("de, en, ja"), "{error}");
        assert_eq!(texts.language().code(), "de");
        assert_eq!(texts.set("en"), Ok("en".to_owned()));
        assert_eq!(texts.language().translate("Play"), "Play");
        assert_eq!(texts.name_of("de"), "Deutsch");
        assert_eq!(texts.name_of("ja"), "ja", "its file says no name");

        let next = Localization::default();
        next.continue_from(&texts);
        assert_eq!(next.revision(), texts.revision());
        assert_eq!(next.set("ja"), Ok("ja".to_owned()));
        assert_eq!(texts.language().code(), "en", "each world has its own");
    }

    #[test]
    fn a_broken_file_leaves_the_source_texts() {
        let language = installed(&[("de.json", "{ nope")], &["de"]).language();
        assert_eq!(language.code(), "de");
        assert_eq!(language.translate("Play"), "Play");
    }
}
