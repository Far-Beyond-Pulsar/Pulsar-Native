//! The Project Settings "Game" page: the default level, the levels a build
//! includes, the game instance class, the loading screen and what ships of the
//! project's packages.
//!
//! These live in the project's `Pulsar/project.json`, the file a
//! packaged game reads, not in the settings database: the window edits the
//! keys there and keeps every other key as written
//! (`pulsar_content::edit_project_file`). Edits are staged until Save, as
//! every other setting's are.
//!
//! `startup_level` has three states: absent (the default: the level the game
//! would pick on its own), the empty string (explicitly none: no level until
//! a script loads one) and a level path. `game_instance` is absent (none) or
//! a class folder.
//!
//! Nothing here touches GPUI.

use std::path::{Path, PathBuf};

use engine_state::{ConfigValue, FieldType, SettingInfo};
use serde_json::{Map, Value};

/// The namespace the page's rows use: not the settings database, so the
/// window reads, writes, resets and saves them through [`GameSettings`].
pub const NAMESPACE: &str = "project_file";
/// The owner of the page's rows.
pub const OWNER: &str = "game";
pub const STARTUP_LEVEL: &str = "startup_level";
pub const GAME_INSTANCE: &str = "game_instance";
/// The levels a packaged game ships besides the default level (a JSON array of
/// content-relative paths); the packager cooks only these.
pub const LEVELS: &str = "levels";
/// Whether a packaged game leaves out the package files it does not use.
pub const ONLY_USED_PACKAGE_FILES: &str = "only_used_package_files";
/// The files a packaged game ships although nothing names them (a JSON array
/// of project paths and patterns).
pub const ALWAYS_INCLUDE: &str = "always_include";
/// Whether levels load behind a loading screen; absent means they do.
pub const LOADING_SCREEN: &str = "loading_screen";
/// The keys of the page.
const KEYS: [&str; 6] = [
    STARTUP_LEVEL,
    GAME_INSTANCE,
    LOADING_SCREEN,
    LEVELS,
    ONLY_USED_PACKAGE_FILES,
    ALWAYS_INCLUDE,
];

/// What the default level row shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DefaultLevel {
    /// The project names none: the level the game would load on its own, if
    /// the project has one.
    Automatic(Option<String>),
    /// No level: nothing loads until a script asks.
    None,
    Level(String),
}

/// The page's keys, as saved and as edited.
#[derive(Clone, Debug)]
pub struct GameSettings {
    root: PathBuf,
    saved: Map<String, Value>,
    edited: Map<String, Value>,
    /// Which of the levels the game could load on its own are files
    /// ([`Self::probe`]): kept, so that showing the row reads nothing.
    found: Vec<String>,
}

impl GameSettings {
    /// Read the project at `root`. A file that cannot be read shows no keys
    /// (saving it then fails and leaves it as it is). Reads the disk: not for
    /// the UI thread.
    pub fn load(root: &Path) -> Self {
        let keys = |map: Map<String, Value>| {
            map.into_iter()
                .filter(|(key, _)| KEYS.contains(&key.as_str()))
                .collect::<Map<_, _>>()
        };
        let saved = pulsar_content::read_project_file(root)
            .map(keys)
            .unwrap_or_else(|error| {
                tracing::warn!("{error}");
                Map::new()
            });
        Self {
            root: root.to_path_buf(),
            edited: saved.clone(),
            saved,
            found: Self::probe(root, default_map().as_deref()),
        }
    }

    /// The levels the game could load on its own that the project at `root`
    /// has: `default_map`, then the usual places. Reads the disk.
    pub fn probe(root: &Path, default_map: Option<&str>) -> Vec<String> {
        default_map
            .into_iter()
            .chain(pulsar_content::DEFAULT_LEVELS)
            .filter(|rel| !rel.is_empty() && engine_fs::virtual_fs::is_file(&root.join(rel)))
            .map(str::to_owned)
            .collect()
    }

    /// Take a newer [`Self::probe`]. What was edited stays.
    pub fn set_found(&mut self, found: Vec<String>) {
        self.found = found;
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn text(&self, key: &str) -> Option<&str> {
        self.edited.get(key).and_then(Value::as_str)
    }

    /// The default level, as edited. `default_map` is the editor's
    /// `project.default_map` setting, which the game also consults when the
    /// project names no level.
    pub fn default_level(&self, default_map: Option<&str>) -> DefaultLevel {
        match self.text(STARTUP_LEVEL).map(str::trim) {
            None => DefaultLevel::Automatic(pulsar_content::default_level(default_map, |rel| {
                self.found.iter().any(|found| found == rel)
            })),
            Some("") => DefaultLevel::None,
            Some(level) => DefaultLevel::Level(level.to_owned()),
        }
    }

    /// The game instance class folder, as edited.
    pub fn game_instance(&self) -> Option<&str> {
        self.text(GAME_INSTANCE).filter(|class| !class.is_empty())
    }

    /// The levels the game ships besides the default level, as edited.
    pub fn levels(&self) -> Vec<String> {
        self.list(LEVELS)
    }

    /// The files and patterns the game always ships, as edited.
    pub fn always_include(&self) -> Vec<String> {
        self.list(ALWAYS_INCLUDE)
    }

    /// Always ship what `entry` names; `false` when it is empty or there.
    pub fn add_always_include(&mut self, entry: &str) -> bool {
        let entry = entry.trim().replace('\\', "/");
        let mut entries = self.always_include();
        if entry.is_empty() || entries.contains(&entry) {
            return false;
        }
        entries.push(entry);
        self.set_list(ALWAYS_INCLUDE, entries);
        true
    }

    /// Take `entry` off the files that always ship.
    pub fn remove_always_include(&mut self, entry: &str) {
        let mut entries = self.always_include();
        entries.retain(|held| held != entry);
        self.set_list(ALWAYS_INCLUDE, entries);
    }

    fn list(&self, key: &str) -> Vec<String> {
        self.edited
            .get(key)
            .and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Add `level` to the shipped levels (once).
    pub fn add_level(&mut self, level: &str) {
        let level = level.replace('\\', "/");
        let mut levels = self.levels();
        if !levels.contains(&level) {
            levels.push(level);
            self.set_list(LEVELS, levels);
        }
    }

    /// Take `level` off the shipped levels.
    pub fn remove_level(&mut self, level: &str) {
        let mut levels = self.levels();
        levels.retain(|held| held != level);
        self.set_list(LEVELS, levels);
    }

    fn set_list(&mut self, key: &str, entries: Vec<String>) {
        if entries.is_empty() {
            self.edited.shift_remove(key);
        } else {
            self.edited.insert(
                key.into(),
                Value::Array(entries.into_iter().map(Value::String).collect()),
            );
        }
    }

    /// Pick `level` as the default level.
    pub fn set_level(&mut self, level: &str) {
        self.edited.insert(
            STARTUP_LEVEL.into(),
            Value::String(level.replace('\\', "/")),
        );
    }

    /// No default level.
    pub fn set_no_level(&mut self) {
        self.edited
            .insert(STARTUP_LEVEL.into(), Value::String(String::new()));
    }

    /// Pick `class` (a class folder) as the game instance.
    pub fn set_game_instance(&mut self, class: &str) {
        self.edited.insert(
            GAME_INSTANCE.into(),
            Value::String(class.replace('\\', "/")),
        );
    }

    /// Whether a packaged game leaves out the package files it does not use.
    pub fn only_used_package_files(&self) -> bool {
        self.edited
            .get(ONLY_USED_PACKAGE_FILES)
            .and_then(Value::as_bool)
            .unwrap_or_default()
    }

    pub fn set_only_used_package_files(&mut self, only_used: bool) {
        if only_used {
            self.edited
                .insert(ONLY_USED_PACKAGE_FILES.into(), Value::Bool(true));
        } else {
            self.edited.shift_remove(ONLY_USED_PACKAGE_FILES);
        }
    }

    /// Whether levels load behind a loading screen.
    pub fn loading_screen(&self) -> bool {
        self.edited
            .get(LOADING_SCREEN)
            .and_then(Value::as_bool)
            .unwrap_or(true)
    }

    pub fn set_loading_screen(&mut self, shown: bool) {
        if shown {
            self.edited.shift_remove(LOADING_SCREEN);
        } else {
            self.edited
                .insert(LOADING_SCREEN.into(), Value::Bool(false));
        }
    }

    /// Put the key back to its default: absent.
    pub fn reset(&mut self, key: &str) {
        self.edited.shift_remove(key);
    }

    /// Whether the key differs from its default (is set at all).
    pub fn is_changed(&self, key: &str) -> bool {
        self.edited.contains_key(key)
    }

    /// Take what `written`, a copy of this that was saved, now holds as
    /// saved. Keys edited since stay edited.
    pub fn accept_saved(&mut self, written: &Self) {
        self.saved = written.saved.clone();
    }

    /// Whether there is anything to save.
    pub fn is_dirty(&self) -> bool {
        self.edited != self.saved
    }

    /// Write the keys edited since the last save into the project file,
    /// leaving every other key (and a key not edited here) as the file has it.
    pub fn save(&mut self) -> Result<(), String> {
        if !self.is_dirty() {
            return Ok(());
        }
        let (edited, saved) = (&self.edited, &self.saved);
        pulsar_content::edit_project_file(&self.root, |file| {
            for key in KEYS {
                if edited.get(key) == saved.get(key) {
                    continue;
                }
                match edited.get(key) {
                    Some(value) => {
                        file.insert(key.into(), value.clone());
                    }
                    None => {
                        file.shift_remove(key);
                    }
                }
            }
        })?;
        self.saved = self.edited.clone();
        Ok(())
    }
}

/// The editor's `project.default_map` setting, which the game consults when
/// the project names no default level.
pub fn default_map() -> Option<String> {
    engine_state::global_config()
        .get(engine_state::NS_PROJECT, "project", "default_map")
        .ok()?
        .as_str()
        .ok()
        .map(str::to_owned)
}

static LEVEL_EXTENSIONS: std::sync::OnceLock<fn() -> Vec<String>> = std::sync::OnceLock::new();

/// Tells the settings which file extensions are levels beyond `.level` (the
/// kinds plugins bring). The settings crate cannot see the level editor, so the
/// editor shell hands the list over once at start-up.
pub fn set_level_extensions(extensions: fn() -> Vec<String>) {
    let _ = LEVEL_EXTENSIONS.set(extensions);
}

/// The extra level extensions ([`set_level_extensions`]); none before it is set.
pub fn level_extensions() -> Vec<String> {
    LEVEL_EXTENSIONS.get().map_or_else(Vec::new, |list| list())
}

/// The class folders of the project that implement the Game Instance trait
/// (what the game instance picker offers).
pub fn game_instance_classes(root: &Path) -> Vec<String> {
    let index = pulsar_traits::TraitIndex::load(root).or_else(|_| {
        // A project never indexed yet.
        pulsar_traits::TraitIndex::rebuild(root)
    });
    let index = match index {
        Ok(index) => index,
        Err(error) => {
            tracing::warn!("The project's traits could not be read: {error:#}");
            return Vec::new();
        }
    };
    let mut classes: Vec<String> = index
        .implementers_of(pulsar_traits::builtin::GAME_INSTANCE_TRAIT_ID)
        .iter()
        .filter_map(|implementer| match &implementer.binding {
            Some(pulsar_traits::Binding::ScriptClass { dir }) => {
                Some(dir.trim_matches('/').to_owned())
            }
            _ => None,
        })
        .collect();
    classes.sort();
    classes.dedup();
    classes
}

/// The rows, as the window's model lists settings.
pub fn rows() -> Vec<SettingInfo> {
    let row = |key: &str, label: &str, description: &str, order| SettingInfo {
        key: key.into(),
        namespace: NAMESPACE.into(),
        owner: OWNER.into(),
        label: Some(label.into()),
        page: Some("Startup".into()),
        description: description.into(),
        current_value: ConfigValue::String(String::new()),
        default_value: ConfigValue::String(String::new()),
        tags: Vec::new(),
        read_only: false,
        field_type: Some(FieldType::TextInput {
            placeholder: None,
            multiline: false,
        }),
        order,
    };
    vec![
        row(
            STARTUP_LEVEL,
            "Default Level",
            "The level the game starts in, after the game instance. None: no level loads until \
             a script's Load Level; widgets the game instance shows are drawn meanwhile. \
             Play-in-Editor plays the level open in the editor instead.",
            0,
        ),
        row(
            LEVELS,
            "Included Levels",
            "The levels the game ships besides the default level, which is always included. \
             Only these levels are packaged, and only the assets they use ship with them: add \
             every level a script loads.",
            1,
        ),
        row(
            GAME_INSTANCE,
            "Game Instance",
            "A Blueprint class implementing the Game Instance trait. It is spawned when the \
             game starts, before any level, and stays across level loads: main menus and \
             state that outlives a level belong to it.",
            2,
        ),
        row(
            LOADING_SCREEN,
            "Loading Screen",
            "Cover the picture with a progress bar while a level loads, and start the level once \
             its meshes and textures are there. Widgets of the game instance draw over it, for a \
             loading screen of your own. Off: the level appears piece by piece.",
            3,
        ),
        row(
            ONLY_USED_PACKAGE_FILES,
            "Ship Only Used Package Files",
            "Leave out the files of the project's packages that the game's levels, classes and \
             assets do not use. The game gets smaller. A package file that only a script names \
             is then missing from it. Off: every file of every package ships.",
            4,
        ),
        row(
            ALWAYS_INCLUDE,
            "Always Include",
            "Files the game ships even if no level, class or asset names them: add those that a \
             script finds by a name it puts together, and those that Rust code names. An entry is \
             the project path of a file or folder, or a pattern such as assets/doors/door_*.png \
             or assets/ui/**.",
            5,
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_level_list_is_added_to_removed_from_and_saved() {
        let dir = project(r#"{ "startup_level": "a.level" }"#);
        let mut game = GameSettings::load(dir.path());
        assert!(game.levels().is_empty());
        game.add_level("scene\\b.level2d");
        game.add_level("scene/b.level2d");
        game.add_level("c.level");
        assert_eq!(game.levels(), ["scene/b.level2d", "c.level"]);
        assert!(game.is_changed(LEVELS) && game.is_dirty());
        game.save().unwrap();
        let file = pulsar_content::read_project_file(dir.path()).unwrap();
        assert_eq!(
            file["levels"],
            serde_json::json!(["scene/b.level2d", "c.level"])
        );
        assert_eq!(file["startup_level"], serde_json::json!("a.level"));
        game.remove_level("scene/b.level2d");
        game.remove_level("c.level");
        game.save().unwrap();
        assert!(!pulsar_content::read_project_file(dir.path())
            .unwrap()
            .contains_key("levels"));
    }

    #[test]
    fn the_always_include_list_is_what_the_packager_reads() {
        let dir = project("{}");
        let mut game = GameSettings::load(dir.path());
        assert!(game.add_always_include(" assets\\ui/** "));
        assert!(!game.add_always_include("assets/ui/**") && !game.add_always_include(" "));
        assert!(game.add_always_include("data/items.csv"));
        game.save().unwrap();
        let read = || {
            let bytes = std::fs::read(dir.path().join("Pulsar/project.json")).unwrap();
            pulsar_content::ProjectSettings::from_json(&bytes).unwrap()
        };
        assert_eq!(read().always_include, ["assets/ui/**", "data/items.csv"]);
        game.remove_always_include("assets/ui/**");
        game.remove_always_include("data/items.csv");
        game.save().unwrap();
        assert!(file(&dir).get(ALWAYS_INCLUDE).is_none());
    }

    fn project(json: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("Pulsar")).unwrap();
        std::fs::write(dir.path().join("Pulsar/project.json"), json).unwrap();
        std::fs::create_dir_all(dir.path().join("scene")).unwrap();
        std::fs::write(dir.path().join("scene/default.level"), "{}").unwrap();
        dir
    }

    fn file(dir: &tempfile::TempDir) -> Value {
        serde_json::from_str(
            &std::fs::read_to_string(dir.path().join("Pulsar/project.json")).unwrap(),
        )
        .unwrap()
    }

    #[test]
    fn the_default_level_is_automatic_none_or_a_level() {
        let dir = project(r#"{ "name": "G" }"#);
        let mut game = GameSettings::load(dir.path());
        assert_eq!(
            game.default_level(None),
            DefaultLevel::Automatic(Some("scene/default.level".into()))
        );
        assert!(!game.is_changed(STARTUP_LEVEL) && !game.is_dirty());
        game.set_no_level();
        assert_eq!(game.default_level(None), DefaultLevel::None);
        assert!(game.is_changed(STARTUP_LEVEL) && game.is_dirty());
        game.save().unwrap();
        assert_eq!(file(&dir)["startup_level"], serde_json::json!(""));
        game.set_level("scene\\a.level");
        game.save().unwrap();
        assert_eq!(
            file(&dir)["startup_level"],
            serde_json::json!("scene/a.level")
        );
        game.reset(STARTUP_LEVEL);
        game.save().unwrap();
        assert!(file(&dir).get("startup_level").is_none());
        assert_eq!(file(&dir)["name"], serde_json::json!("G"));
    }

    #[test]
    fn showing_the_default_level_reads_nothing_from_disk() {
        let dir = project(r#"{ "name": "G" }"#);
        let mut game = GameSettings::load(dir.path());
        std::fs::remove_file(dir.path().join("scene/default.level")).unwrap();
        assert_eq!(
            game.default_level(None),
            DefaultLevel::Automatic(Some("scene/default.level".into())),
            "what was found when it was read"
        );
        game.set_found(GameSettings::probe(dir.path(), None));
        assert_eq!(game.default_level(None), DefaultLevel::Automatic(None));
    }

    #[test]
    fn saving_keeps_other_keys_and_edits_made_elsewhere() {
        let dir = project(r#"{ "window": { "width": 800 }, "startup_level": "a.level" }"#);
        let mut game = GameSettings::load(dir.path());
        // Another tool changes the file after the window opened.
        std::fs::write(
            dir.path().join("Pulsar/project.json"),
            r#"{ "window": { "width": 900 }, "startup_level": "b.level", "extra": 1 }"#,
        )
        .unwrap();
        game.set_game_instance("classes/Main.class");
        game.save().unwrap();
        let saved = file(&dir);
        assert_eq!(saved["window"]["width"], serde_json::json!(900));
        assert_eq!(saved["extra"], serde_json::json!(1));
        assert_eq!(
            saved["startup_level"],
            serde_json::json!("b.level"),
            "not edited here"
        );
        assert_eq!(
            saved["game_instance"],
            serde_json::json!("classes/Main.class")
        );
        assert_eq!(game.game_instance(), Some("classes/Main.class"));
    }

    #[test]
    fn shipping_only_used_package_files_is_written_only_when_on() {
        let dir = project(r#"{ "name": "G" }"#);
        let mut game = GameSettings::load(dir.path());
        assert!(!game.only_used_package_files());
        game.set_only_used_package_files(true);
        assert!(game.is_changed(ONLY_USED_PACKAGE_FILES));
        game.save().unwrap();
        let read = || {
            let bytes = std::fs::read(dir.path().join("Pulsar/project.json")).unwrap();
            pulsar_content::ProjectSettings::from_json(&bytes).unwrap()
        };
        assert!(read().only_used_package_files, "the key the packager reads");
        assert!(GameSettings::load(dir.path()).only_used_package_files());
        game.set_only_used_package_files(false);
        game.save().unwrap();
        assert!(!read().only_used_package_files);
        assert_eq!(file(&dir), serde_json::json!({ "name": "G" }));
    }

    #[test]
    fn the_loading_screen_is_written_only_when_off() {
        let dir = project(r#"{ "name": "G" }"#);
        let mut game = GameSettings::load(dir.path());
        assert!(game.loading_screen() && !game.is_changed(LOADING_SCREEN));
        game.set_loading_screen(false);
        game.save().unwrap();
        let bytes = std::fs::read(dir.path().join("Pulsar/project.json")).unwrap();
        let read = pulsar_content::ProjectSettings::from_json(&bytes).unwrap();
        assert!(!read.shows_loading_screen(), "the key the game reads");
        assert!(!GameSettings::load(dir.path()).loading_screen());
        game.set_loading_screen(true);
        game.save().unwrap();
        assert_eq!(file(&dir), serde_json::json!({ "name": "G" }));
    }

    #[test]
    fn a_file_that_is_not_an_object_is_left_alone() {
        let dir = project("[1]");
        let mut game = GameSettings::load(dir.path());
        game.set_no_level();
        assert!(game.save().is_err());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("Pulsar/project.json")).unwrap(),
            "[1]"
        );
    }
}
