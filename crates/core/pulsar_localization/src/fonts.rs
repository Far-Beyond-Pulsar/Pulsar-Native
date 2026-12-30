//! The fonts of the scripts a game's languages are written in.
//!
//! The text renderer has Latin, Greek and Cyrillic letters built in. The fonts
//! of the other scripts are large, so a game has only those of its languages:
//! each is a file in the project's `localization/fonts`, named by the code of
//! the language it is for (`ja.ttf`, `ar.bold.ttf`). A project can put its own
//! there. For a language it has none for, the one a plugin registers
//! ([`LanguageFont`]) is used while playing in the editor and is copied to the
//! same place in a packaged game.

use std::borrow::Cow;
use std::path::PathBuf;

use engine_fs::virtual_fs;

use crate::{FOLDER, Files, code};

/// The folder of the fonts in [`FOLDER`].
pub const FONT_FOLDER: &str = "fonts";

/// A font an editor plugin brings for some languages. A game does not link it:
/// packaging copies it.
#[derive(Debug)]
pub struct LanguageFont {
    /// The package that submitted it (`pulsar_plugins::origin!()`).
    pub origin: &'static str,
    /// The file it is in a game, named by the code of the language it is for
    /// (`ja.ttf`, `ja.bold.ttf`).
    pub file: &'static str,
    /// Every language it has the letters of.
    pub languages: &'static [&'static str],
    pub bytes: &'static [u8],
}

impl pulsar_plugins::Contribution for LanguageFont {
    const CATEGORY: &'static str = "localization.font";

    fn origin(&self) -> &'static str {
        self.origin
    }

    fn id(&self) -> String {
        self.file.into()
    }
}

pulsar_plugins::registration!(LanguageFont);

#[derive(Clone, Debug, PartialEq, Eq)]
enum Data {
    File(PathBuf),
    Registered(&'static [u8]),
}

/// One font of a game.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Font {
    name: String,
    data: Data,
}

/// The code a font file is named by.
fn code_of(name: &str) -> &str {
    name.split('.').next().unwrap_or_default()
}

fn is_font(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, extension)| {
        ["ttf", "otf", "ttc"]
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
    })
}

impl Font {
    /// The name of its file.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// Whether it is the font to ask first for the letters of `language`.
    pub fn is_for(&self, language: &str) -> bool {
        code::reads(language, code_of(&self.name))
    }

    /// What tells it from every other font: the same for the same file.
    pub fn id(&self) -> String {
        match &self.data {
            Data::File(path) => path.to_string_lossy().into_owned(),
            Data::Registered(_) => format!("registered:{}", self.name),
        }
    }

    pub fn read(&self) -> Result<Cow<'static, [u8]>, String> {
        match &self.data {
            Data::File(path) => virtual_fs::read_file(path)
                .map(Cow::Owned)
                .map_err(|error| format!("{FOLDER}/{FONT_FOLDER}/{}: {error:#}", self.name)),
            Data::Registered(bytes) => Ok(Cow::Borrowed(bytes)),
        }
    }
}

impl Files {
    /// The fonts for a game with these languages, written in `source`: those
    /// in its folder, and a registered one for each language the folder has
    /// none for. Sorted by name.
    pub fn fonts(&self, source: &str) -> Vec<Font> {
        self.fonts_among(source, pulsar_plugins::registered::<LanguageFont>())
    }

    fn fonts_among(
        &self,
        source: &str,
        registered: impl Iterator<Item = &'static LanguageFont>,
    ) -> Vec<Font> {
        let folder = self.folder().join(FONT_FOLDER);
        // `Files::default()` is of no project.
        let in_project = !self.folder().as_os_str().is_empty();
        let mut fonts: Vec<Font> = if in_project && virtual_fs::is_dir(&folder) {
            virtual_fs::list_dir(&folder)
                .inspect_err(|error| {
                    tracing::error!(
                        "the fonts in {FOLDER}/{FONT_FOLDER}/ cannot be listed: {error:#}"
                    );
                })
                .unwrap_or_default()
                .into_iter()
                .filter(|entry| !entry.is_dir && is_font(&entry.name))
                .map(|entry| Font {
                    data: Data::File(folder.join(&entry.name)),
                    name: entry.name,
                })
                .collect()
        } else {
            Vec::new()
        };
        let lacking: Vec<&str> = self
            .codes()
            .iter()
            .map(String::as_str)
            .chain([source])
            .filter(|language| !fonts.iter().any(|font| font.is_for(language)))
            .collect();
        let has = |font: &LanguageFont, language: &str| {
            font.languages
                .iter()
                .any(|code| code::reads(language, code))
        };
        for font in registered {
            // A shipped copy is there already for `fa`, named by `ar`.
            if fonts.iter().any(|have| have.name == font.file)
                || !lacking.iter().any(|language| has(font, language))
            {
                continue;
            }
            fonts.push(Font {
                name: font.file.to_owned(),
                data: Data::Registered(font.bytes),
            });
        }
        fonts.sort_by(|a, b| a.name.cmp(&b.name));
        fonts
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    static FONTS: [LanguageFont; 4] = [
        font("ja.ttf", &["ja"]),
        font("ar.ttf", &["ar", "fa"]),
        font("ar.bold.ttf", &["ar", "fa"]),
        font("zh-Hant.ttf", &["zh-Hant"]),
    ];

    const fn font(file: &'static str, languages: &'static [&'static str]) -> LanguageFont {
        LanguageFont {
            origin: "test",
            file,
            languages,
            bytes: b"registered",
        }
    }

    fn names(files: &Files, source: &str) -> Vec<String> {
        let fonts = files.fonts_among(source, FONTS.iter());
        fonts.iter().map(|font| font.name.clone()).collect()
    }

    #[test]
    fn a_game_has_the_fonts_of_its_languages_and_its_own_come_first() {
        let project = tempfile::tempdir().unwrap();
        let folder = project.path().join(FOLDER);
        let write = |name: &str| {
            let path = folder.join(name);
            virtual_fs::create_dir_all(path.parent().unwrap()).unwrap();
            virtual_fs::write_file(&path, b"{}").unwrap();
        };
        let files = || Files::of(project.path());
        assert!(names(&files(), "en").is_empty(), "no language needs one");
        assert_eq!(names(&files(), "ja"), ["ja.ttf"], "written in it");
        write("de.json");
        write("fa.json");
        write("zh-TW.json");
        assert_eq!(
            names(&files(), "en"),
            ["ar.bold.ttf", "ar.ttf", "zh-Hant.ttf"]
        );
        write("fonts/zh-Hant.otf");
        write("fonts/OFL.txt");
        write("fonts/ar.ttf");
        assert_eq!(
            names(&files(), "en"),
            ["ar.bold.ttf", "ar.ttf", "zh-Hant.otf"]
        );
        let fonts = files().fonts_among("en", FONTS.iter());
        assert_eq!(fonts[1].read().unwrap().as_ref(), b"{}", "the project's");
        assert!(fonts[2].is_for("zh-TW") && !fonts[2].is_for("zh-CN"));
    }
}
