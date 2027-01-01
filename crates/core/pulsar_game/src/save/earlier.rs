//! What a player has from when a packaged game went by its folder's name.
//!
//! The player's data folder is named after the game. A project without a name
//! in `Pulsar/project.json` used to be packaged under the name of its folder,
//! and is now packaged under the one in `Pulsar.toml`
//! (`ProjectSettings::earlier_name` keeps the old one). The first start copies
//! what the player has: the saves with what is beside them (the language, who
//! the player is to servers) and the graphics options. Nothing is moved or
//! deleted, and a save that is another game's stays behind, because games in
//! folders called the same shared the old one.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use engine_fs::virtual_fs;
use pulsar_content::ContentRoot;

use super::format::SaveData;
use super::store::{data_folder, is_save, read_file, SAVES};

/// Copy what the player has under the earlier name of the game whose content
/// is `content`, once. Before anything reads the player's data folder.
pub(crate) fn bring_over(content: &ContentRoot) {
    let settings = content.settings();
    if !content.is_packaged() || settings.earlier_name.is_empty() {
        return;
    }
    let folders = data_folder(&settings.earlier_name).zip(data_folder(&settings.name));
    let Some((from, to)) = folders else {
        return;
    };
    let mut levels = Levels {
        read: Box::new(|level| content.read(level).ok()),
        objects: HashMap::new(),
    };
    if let Err(error) = copy_player_data(&from, &to, &mut levels) {
        tracing::warn!(
            from = %from.display(),
            "What the player has under the game's earlier name was not brought over: {error:#}"
        );
    }
}

/// The levels of this game, to tell its saves from another game's.
struct Levels<'a> {
    /// The file of a level; `None` for one the game does not have.
    read: Box<dyn Fn(&str) -> Option<Vec<u8>> + 'a>,
    /// The ids of the objects in each level read so far.
    objects: HashMap<String, Option<HashSet<String>>>,
}

impl Levels<'_> {
    /// Whether `save` can be of this game: it has the level, and in it at
    /// least one of the level's objects that the save names. Not all of them,
    /// because a new version of a level may have lost some. A save that names
    /// none says nothing against it.
    fn have(&mut self, save: &SaveData) -> bool {
        let read = &self.read;
        let objects = self.objects.entry(save.level.clone()).or_insert_with(|| {
            let level: serde_json::Value = serde_json::from_slice(&read(&save.level)?).ok()?;
            let objects = level.get("objects")?.as_array()?;
            let ids = objects
                .iter()
                .filter_map(|object| object.get("id")?.as_str());
            Some(ids.map(str::to_owned).collect())
        });
        let Some(objects) = objects else {
            return false;
        };
        let spawned = |id: &str| {
            let found = parts(id).find_map(|id| save.objects.get(id)?.spawned.as_ref());
            found.is_some()
        };
        let changed = save.objects.keys().chain(&save.destroyed);
        let mut of_level = changed.filter(|id| !spawned(id)).peekable();
        of_level.peek().is_none() || of_level.any(|id| parts(id).any(|id| objects.contains(id)))
    }
}

/// `id`, and the ids of what it may be a part of: a class generates its parts
/// as `<object>#<slot>`, a copy has them as `<copy>:<part>`, and a level shown
/// inside another has its objects as `<display>/<object>`.
fn parts(id: &str) -> impl Iterator<Item = &str> {
    let ends = id.match_indices(['#', ':', '/']).map(|(end, _)| end);
    ends.chain([id.len()]).map(move |end| &id[..end])
}

/// Copy the player's data in `from` to `to`, unless `to` has a folder of saves
/// already: it is swapped in whole and last, so an interrupted copy starts
/// over.
fn copy_player_data(from: &Path, to: &Path, levels: &mut Levels) -> anyhow::Result<()> {
    let saves = to.join(SAVES);
    if virtual_fs::is_dir(&saves) {
        return Ok(());
    }
    let partial = to.join(format!("{SAVES}.{}", std::process::id()));
    virtual_fs::create_dir_all(&partial)?;
    let copied = copy_files(from, to, &partial, levels)
        // The folder is there from the first start on, even when empty, so
        // this looks for old saves only once.
        .and_then(|()| virtual_fs::rename(&partial, &saves));
    if copied.is_err() {
        let _ = virtual_fs::delete_path(&partial);
    }
    copied
}

/// Where the input plugin keeps the keys a player chose.
const KEYS_FILE: &str = "player_keys.json";

fn copy_files(from: &Path, to: &Path, partial: &Path, levels: &mut Levels) -> anyhow::Result<()> {
    // The player's settings beside the saves: graphics and keys.
    for name in [crate::player_graphics::FILE, KEYS_FILE] {
        let (settings, kept) = (from.join(name), to.join(name));
        if virtual_fs::is_file(&settings) && !virtual_fs::is_file(&kept) {
            virtual_fs::copy(&settings, &kept)?;
        }
    }
    let old = from.join(SAVES);
    if !virtual_fs::is_dir(&old) {
        return Ok(());
    }
    for entry in virtual_fs::list_dir(&old)? {
        // A lock belongs to a game that runs now.
        if entry.is_dir || entry.name.ends_with(".lock") {
            continue;
        }
        let file = old.join(&entry.name);
        if is_save(&entry.name) {
            match read_file(&file) {
                Ok((_, save)) if levels.have(&save) => {}
                Ok(_) => {
                    tracing::info!(file = %entry.name, "Left behind: a save of another game");
                    continue;
                }
                Err(error) => {
                    tracing::warn!(file = %entry.name, "Left behind: {error}");
                    continue;
                }
            }
        }
        virtual_fs::copy(&file, &partial.join(&entry.name))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::save::format::{ObjectState, Spawned};
    use crate::save::{SaveStore, SlotInfo};

    const LEVEL: &str = "scene/default.level";

    /// The level both games have, with the objects of this one.
    fn levels() -> Levels<'static> {
        Levels {
            read: Box::new(|level| {
                (level == LEVEL).then(|| br#"{"objects":[{"id":"lamp"},{"id":"door"}]}"#.to_vec())
            }),
            objects: HashMap::new(),
        }
    }

    fn save(store: &SaveStore, slot: &str, level: &str, destroyed: &[&str]) {
        let info = SlotInfo {
            slot: slot.into(),
            level: level.into(),
            saved_at: 1,
            play_seconds: 2.0,
            newer: false,
        };
        let data = SaveData {
            level: level.into(),
            destroyed: destroyed.iter().map(|id| (*id).to_owned()).collect(),
            ..SaveData::default()
        };
        store.write(&info, &data).unwrap();
    }

    fn slots(store: &SaveStore) -> Vec<String> {
        store.slots().into_iter().map(|info| info.slot).collect()
    }

    #[test]
    fn a_renamed_game_finds_its_saves_and_leaves_the_others() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("project"), dir.path().join("Star Fall"));
        let old = SaveStore::at(from.join(SAVES));
        let new = SaveStore::at(to.join(SAVES));
        save(&old, "mine", LEVEL, &["lamp"]);
        save(&old, "mine", LEVEL, &["lamp", "gone since"]);
        save(&old, "other level", "scene/other.level", &["lamp"]);
        save(&old, "other game", LEVEL, &["crate"]);
        // The slot was the other game's before it was this one's.
        save(&old, "both", LEVEL, &["crate"]);
        save(&old, "both", LEVEL, &["door#handle"]);
        std::fs::write(old.dir().join("damaged.save"), "x").unwrap();
        std::fs::write(old.dir().join("language.txt"), "hi").unwrap();
        std::fs::write(old.dir().join("player.lock"), "").unwrap();
        std::fs::write(from.join(crate::player_graphics::FILE), "{}").unwrap();
        std::fs::write(from.join(KEYS_FILE), "{}").unwrap();
        let before = virtual_fs::list_dir(old.dir()).unwrap().len();

        copy_player_data(&from, &to, &mut levels()).unwrap();
        assert_eq!(slots(&new), ["both", "mine"]);
        assert!(to.join(KEYS_FILE).is_file());
        assert!(new.dir().join("mine.save.old").is_file());
        assert!(!new.dir().join("both.save.old").exists());
        assert!(new.dir().join("language.txt").is_file());
        assert!(!new.dir().join("player.lock").exists());
        assert!(to.join(crate::player_graphics::FILE).is_file());
        assert_eq!(virtual_fs::list_dir(old.dir()).unwrap().len(), before);

        // Only once: what the player deletes stays deleted.
        new.delete("mine").unwrap();
        copy_player_data(&from, &to, &mut levels()).unwrap();
        assert_eq!(slots(&new), ["both"]);
    }

    #[test]
    fn a_save_is_judged_by_the_objects_of_its_level() {
        let state = |spawned: bool| ObjectState {
            spawned: spawned.then(Spawned::default),
            visible: Some(true),
            ..ObjectState::default()
        };
        let have = |objects: &[(&str, bool)]| {
            let objects = objects.iter().map(|(id, new)| ((*id).into(), state(*new)));
            levels().have(&SaveData {
                level: LEVEL.into(),
                objects: objects.collect(),
                ..SaveData::default()
            })
        };
        assert!(have(&[]), "nothing against it");
        assert!(have(&[("lamp", false)]));
        assert!(have(&[("door/handle#slot", false), ("crate", false)]));
        assert!(!have(&[("crate", false), ("crate#slot", false)]));
        assert!(have(&[("bullet", true), ("bullet#slot", false)]));
        assert!(!have(&[("bullet", true), ("crate", false)]));
    }

    #[test]
    fn a_first_start_without_old_saves_does_not_look_again() {
        let dir = tempfile::tempdir().unwrap();
        let (from, to) = (dir.path().join("project"), dir.path().join("Star Fall"));
        copy_player_data(&from, &to, &mut levels()).unwrap();
        save(&SaveStore::at(from.join(SAVES)), "later", LEVEL, &["lamp"]);
        copy_player_data(&from, &to, &mut levels()).unwrap();
        assert!(slots(&SaveStore::at(to.join(SAVES))).is_empty());
        assert_eq!(virtual_fs::list_dir(&to).unwrap().len(), 1);
    }
}
