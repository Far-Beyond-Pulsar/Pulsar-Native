//! Keeping something derived from components up to date through SceneDB's
//! change journals.
//!
//! What is derived (an object's children, the entity of an id, a class's live
//! instances) catches up when it is next needed. A [`JournalFollower`] holds
//! its cursors and says what to look at again: the entities written since the
//! last time, or everything, when it has nothing to continue from or a
//! journal lost entries (more changes in between than it holds).

use pulsar_scenedb::change_journal::{ChangeCursor, ChangeRead, ComponentChange};
use pulsar_scenedb::{Entity, World};

/// The cursors of one derived thing; see the module doc.
#[derive(Default)]
pub struct JournalFollower {
    cursors: Vec<ChangeCursor>,
    changes: Vec<ComponentChange>,
}

/// What must be looked at again.
pub enum Behind<'a> {
    /// Forget everything and scan the world.
    Everything,
    /// Compare each of these with the world as it is now. An entity appears
    /// once per write, so it can repeat.
    Entities(&'a mut dyn Iterator<Item = Entity>),
}

impl JournalFollower {
    /// Hand `update` what changed since the last call. `open` opens a cursor
    /// for each component read; it runs once. Returns whether there was
    /// anything to hand over.
    pub fn catch_up(
        &mut self,
        world: &World,
        open: impl FnOnce(&World) -> Vec<ChangeCursor>,
        update: impl FnOnce(Behind<'_>),
    ) -> bool {
        if self.cursors.is_empty() {
            self.cursors = open(world);
            update(Behind::Everything);
            return true;
        }
        self.changes.clear();
        let mut complete = true;
        for cursor in &mut self.cursors {
            // Read every cursor, even after a loss, so none lags behind.
            complete &= world.read_changes(cursor, &mut self.changes) == ChangeRead::Complete;
        }
        if complete {
            update(Behind::Entities(
                &mut self.changes.iter().map(|change| change.entity),
            ));
        } else {
            update(Behind::Everything);
        }
        !(complete && self.changes.is_empty())
    }
}
