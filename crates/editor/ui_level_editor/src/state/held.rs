//! A level that has to stay as it is for a while: it is being converted, or parts
//! of it are on their way into the world.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use engine_backend::scene::{Transform, TransformValue};
use pulsar_scenedb::Entity;

use super::regions::RegionsBusy;
use super::scene::SceneDomain;

/// While one of these exists the level is held: commands, undo and redo do
/// nothing and say so, saves are refused, and neither Play nor another change of
/// regions starts. A plugin's tool or a gizmo that writes to the world itself is
/// not stopped; what it does counts as unsaved.
pub(crate) type Held = Arc<()>;

/// A level that is being converted ([`SceneDomain::begin_converting`]).
#[derive(Debug)]
pub(crate) struct Converting {
    /// Until the level opens again.
    pub held: Held,
    /// While its files are written: a load waits for that
    /// (`ui::save::saves_done`).
    pub files: Arc<()>,
}

impl SceneDomain {
    /// Hold the level that is open. Another one that opens meanwhile is not held.
    pub(super) fn hold(&self) -> Held {
        Arc::clone(&self.held)
    }

    /// Whether the level has to stay as it is ([`Held`]).
    #[cfg(test)]
    pub(crate) fn is_held(&self) -> bool {
        self.why_held().is_some()
    }

    /// Why the level has to stay as it is; `None` when it is free.
    pub(crate) fn why_held(&self) -> Option<RegionsBusy> {
        // While it loads there is nothing for the person to do.
        if self.is_converted && !self.is_loading() {
            return Some(RegionsBusy::Converted);
        }
        let is_held = self.is_converted || Arc::strong_count(&self.held) > 1;
        is_held.then_some(RegionsBusy::Held)
    }

    /// Whether an edit has to be refused: the level is held, or one is on its way
    /// into the world, which would replace what was edited, or the copy is not
    /// synced ([`Self::is_out_of_sync`]). The person is told.
    pub(crate) fn refuses_edits(&mut self) -> bool {
        let why = self.why_no_edits();
        self.is_refused(why)
    }

    /// Why an edit has to be refused now, in the editor's language; `None` when
    /// the level may be edited. For a plugin's tool that edits the world itself,
    /// without a command: commands ask on their own.
    pub fn why_edits_are_refused(&self) -> Option<String> {
        self.why_no_edits().map(RegionsBusy::text)
    }

    fn why_no_edits(&self) -> Option<RegionsBusy> {
        let loading = self.is_loading().then_some(RegionsBusy::Held);
        let out_of_sync = self.is_out_of_sync().then(|| self.why_read_only());
        loading.or(self.why_held()).or(out_of_sync)
    }

    /// Whether this is a participant's copy of a multi-user project that may not
    /// be edited: it is not synced (its connection dropped, or it joins), or the
    /// host lets this person only look. An edit made now would reach nobody and
    /// be replaced at the next sync. A game that plays may change its world.
    pub(crate) fn is_out_of_sync(&self) -> bool {
        !self.sync.may_edit() && self.is_edit_mode()
    }

    /// Which of the two keeps [`Self::is_out_of_sync`] true.
    fn why_read_only(&self) -> RegionsBusy {
        if self.sync.is_synced() && self.sync.is_view_only() {
            RegionsBusy::ViewOnly
        } else {
            RegionsBusy::NotSynced
        }
    }

    /// Put back what a gizmo drag `moved` when the copy may not be edited; whether it
    /// did. The renderer moves the objects itself, so this comes after the drag.
    /// The person is told.
    pub(crate) fn takes_back_drag(&mut self, moved: &[(Entity, TransformValue)]) -> bool {
        if !self.is_out_of_sync() {
            return false;
        }
        {
            let mut world = self.world_mut();
            for &(entity, before) in moved {
                if let Some(mut transform) = world.get_mut::<Transform>(entity) {
                    transform.set(before);
                }
            }
        }
        self.bump_revision(false);
        let why = self.why_read_only();
        self.is_refused(Some(why))
    }

    /// Whether Play has to be refused because the level is held. It may begin while
    /// a level loads. The person is told.
    pub(crate) fn refuses_play(&mut self) -> bool {
        let why = self.why_held();
        self.is_refused(why)
    }

    fn is_refused(&mut self, why: Option<RegionsBusy>) -> bool {
        if let Some(why) = why {
            self.pending_notice = Some(why.text());
        }
        why.is_some()
    }

    /// Hold the level `path` while its files are written in the other form and
    /// until it is opened again. An error when it is not the open level any more,
    /// or has changes that are not in its files.
    pub(crate) fn begin_converting(&self, path: &Path) -> Result<Converting, RegionsBusy> {
        if let Some(busy) = self.regions_busy() {
            return Err(busy);
        }
        if self.current_scene.as_deref() != Some(path) {
            return Err(RegionsBusy::InUse);
        }
        if self.has_unsaved_changes {
            return Err(RegionsBusy::Unsaved);
        }
        Ok(Converting {
            held: self.hold(),
            files: Arc::clone(&self.converting),
        })
    }

    /// The files of a level are being written in the other form.
    pub(crate) fn is_converting(&self) -> bool {
        Arc::strong_count(&self.converting) > 1
    }

    /// The files of the open level have the other form. The world still knows the
    /// old ones, and a save would write what nobody reads: the level is held until
    /// it, or another one, has opened.
    pub(crate) fn have_converted(&mut self) {
        self.is_converted = true;
    }

    /// The load of `ended` is over. When it failed, and the level that stays open
    /// was converted before, this is the level to load again. If `ended` is that
    /// one it cannot be read now; the person is told instead.
    pub(crate) fn to_open_again(&mut self, ended: Option<&Path>) -> Option<PathBuf> {
        if !self.is_converted || self.is_loading() {
            return None;
        }
        if self.current_scene.as_deref() == ended {
            self.pending_notice = Some(RegionsBusy::Converted.text());
            return None;
        }
        self.current_scene.clone()
    }
}
