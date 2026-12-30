//! A game's texts in several languages.
//!
//! A project has one translation file for each language in its
//! [`FOLDER`] (`localization/de.json`). A key is the text as the game has it,
//! or a name the game made up. The design:
//! `docs/public/docs/engine-dev/gameplay/localization.md`.
//!
//! | Module | What |
//! |---|---|
//! | [`code`] | language codes: which of the languages there are fits a wanted one |
//! | [`table`] | a translation file, and the plural forms |
//! | [`files`] | the translation files of a project |
//! | [`fonts`] | the fonts of the scripts its languages are written in |
//! | [`language`] | the language being shown, with those it falls back to |
//! | [`world`] | the language a world is shown in ([`of`]) |
//!
//! Whoever shows text asks [`of`] the world for its [`Language`] and looks the
//! text up. [`Language::revision`] says whether anything has to be looked up
//! again. A world nobody chose a language for shows every text as it is.

pub mod code;
pub mod files;
pub mod fonts;
pub mod language;
pub mod table;
pub mod world;

pub use files::{FOLDER, Files};
pub use fonts::{FONT_FOLDER, Font, LanguageFont};
pub use language::{Language, fill};
pub use table::Table;
pub use world::{Localization, of};
