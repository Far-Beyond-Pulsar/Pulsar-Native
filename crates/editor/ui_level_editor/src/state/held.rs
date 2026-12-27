//! A level that has to stay as it is for a while: it is being converted, or parts
//! of it are on their way into the world.

use std::path::Path;
use std::sync::Arc;

use super::regions::RegionsBusy;
use super::scene::SceneDomain;

/// While one of these exists the level is held: commands, undo and redo do
/// nothing and say so, saves are refused, and neither Play nor another change of
/// regions starts. A plugin's tool or a gizmo that writes to the world itself is
/// not stopped; what it does counts as unsaved.
pub(crate) type Held = Arc<()>;

impl SceneDomain {
    /// Hold the level that is open. Another one that opens meanwhile is not held.
    pub(super) fn hold(&self) -> Held {
        Arc::clone(&self.held)
    }

    pub(crate) fn is_held(&self) -> bool {
        Arc::strong_count(&self.held) > 1
    }

    /// Whether an edit has to be refused because the level is held. The person is
    /// told.
    pub(crate) fn refuses_edits(&mut self) -> bool {
        let is_held = self.is_held();
        if is_held {
            self.pending_notice = Some(RegionsBusy::Held.text());
        }
        is_held
    }

    /// Hold the level `path` while its files are written in the other form and
    /// until it is opened again. An error when it is not the open level any more,
    /// or has changes that are not in its files.
    pub(crate) fn begin_converting(&self, path: &Path) -> Result<Held, RegionsBusy> {
        if let Some(busy) = self.regions_busy() {
            return Err(busy);
        }
        if self.current_scene.as_deref() != Some(path) {
            return Err(RegionsBusy::InUse);
        }
        if self.has_unsaved_changes {
            return Err(RegionsBusy::Unsaved);
        }
        Ok(self.hold())
    }
}
