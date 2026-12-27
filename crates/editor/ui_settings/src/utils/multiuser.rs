//! The Project Settings "Multi user" page: how this participant's copy follows
//! the host, and leaving the multi-user project behind.
//!
//! Neither is a project setting everyone shares: both are kept with this copy
//! (`engine_fs::sync`), so the rows are not in the settings database. Edits are
//! staged until Save, as every other setting's are. Nothing here touches GPUI.

use std::path::{Path, PathBuf};

use engine_fs::sync::{self, SyncMode};
use engine_state::{ConfigValue, FieldType, SettingInfo};

pub const NAMESPACE: &str = "project_copy";
pub const OWNER: &str = "multiuser";
pub const SYNC_MODE: &str = "sync_mode";
/// Listed only for a participant's copy.
pub const OFFLINE: &str = "offline";

#[derive(Clone, Debug)]
pub struct MultiUserSettings {
    root: PathBuf,
    saved: Option<SyncMode>,
    edited: Option<SyncMode>,
    /// Read with the rest: the pages are rebuilt on the UI thread.
    participant: bool,
}

impl MultiUserSettings {
    pub fn load(root: &Path) -> Self {
        let saved = sync::mode(root);
        Self {
            root: root.to_path_buf(),
            saved,
            edited: saved,
            participant: sync::is_participant_copy(root),
        }
    }

    /// The mode as edited; the default before anyone chose.
    pub fn mode(&self) -> SyncMode {
        self.edited.unwrap_or_default()
    }

    pub fn set_mode(&mut self, mode: SyncMode) {
        // Picking what is already in effect is not an edit, so that the first
        // connection still asks.
        self.edited = if self.saved.is_none() && mode == SyncMode::default() {
            None
        } else {
            Some(mode)
        };
    }

    pub fn reset(&mut self) {
        self.set_mode(SyncMode::default());
    }

    pub fn is_changed(&self) -> bool {
        self.mode() != SyncMode::default()
    }

    /// Whether this copy may be edited only while connected.
    pub fn is_participant(&self) -> bool {
        self.participant
    }

    /// Make this copy an ordinary project again, at once.
    pub fn edit_without_host(&mut self) -> Result<(), String> {
        sync::forget_participation(&self.root).map_err(|e| e.to_string())?;
        self.participant = false;
        Ok(())
    }

    /// Take what `written`, a copy of this that was saved, now holds as
    /// saved. A choice made since stays edited.
    pub fn accept_saved(&mut self, written: &Self) {
        self.saved = written.saved;
    }

    pub fn save(&mut self) -> Result<(), String> {
        if self.edited != self.saved {
            if let Some(mode) = self.edited {
                sync::set_mode(&self.root, mode).map_err(|e| e.to_string())?;
                self.saved = self.edited;
            }
        }
        Ok(())
    }
}

pub fn rows(participant: bool) -> Vec<SettingInfo> {
    let row = |key: &str, label: &str, description: &str, order| SettingInfo {
        key: key.into(),
        namespace: NAMESPACE.into(),
        owner: OWNER.into(),
        label: Some(label.into()),
        page: Some("This copy".into()),
        description: description.into(),
        current_value: ConfigValue::String(String::new()),
        default_value: ConfigValue::String(String::new()),
        tags: Vec::new(),
        read_only: false,
        field_type: Some(FieldType::Checkbox),
        order,
    };
    let mut rows = vec![row(
        SYNC_MODE,
        "Sync Mode",
        "Authority is law: the host's files overwrite yours on every connection. Merge: you \
         are asked about conflicts. Replaced files are kept in .pulsar/trash. Applies from the \
         next connection.",
        0,
    )];
    if participant {
        rows.push(row(
            OFFLINE,
            "Edit Without The Host",
            "This copy is read-only while not connected to its host. Make it an ordinary project \
             to edit it alone.",
            1,
        ));
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mode_is_staged_and_an_untouched_choice_stays_unmade() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = MultiUserSettings::load(dir.path());
        assert_eq!(settings.mode(), SyncMode::AuthorityLaw);
        settings.set_mode(SyncMode::AuthorityLaw);
        settings.save().unwrap();
        assert_eq!(sync::mode(dir.path()), None);

        settings.set_mode(SyncMode::Merge);
        assert!(settings.is_changed());
        assert_eq!(sync::mode(dir.path()), None);
        settings.save().unwrap();
        assert_eq!(sync::mode(dir.path()), Some(SyncMode::Merge));

        settings.reset();
        settings.save().unwrap();
        assert_eq!(
            MultiUserSettings::load(dir.path()).mode(),
            SyncMode::AuthorityLaw
        );
    }
}
